//! Turns a recording and its edit into audio. Each phrase (cut in silence) renders on its own, in parallel, and is kept
//! until something in it changes, so an edit costs one phrase and an untouched phrase is a plain copy.
use crate::dsp::effects::{self, LimiterSpan};
use crate::dsp::world::FRAME;
use crate::dsp::{interp, lerp, lockstep, psola, ratchet, rubberband, smooth, splice, turnstile, world};
use crate::song::{Contour, Note, PitchEngine, Song, StretchEngine, TimeMap};
use crate::source::{Source, hz};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

/// Samples a phrase reaches past each end, to cross-fade with its neighbour.
fn pad(sr: u32) -> usize {
    sr as usize / 100
}

/// One rendered phrase, `pad` samples longer at both ends.
pub struct Phrase {
    audio: Vec<f32>,
    /// The audio before the harmonic limiter, if that ran.
    unlimited: Option<Vec<f32>>,
    /// F0 of the audio every FRAME, 0 = unvoiced.
    f0: Vec<f64>,
}

pub struct Rendered {
    /// The vocal over the backing track, when there is one to hear.
    pub mix: Option<crate::audio::Mix>,
    pub audio: Vec<f32>,
    pub peak: f32,
    /// (first output sample including the pad, phrase)
    phrases: Vec<(isize, Arc<Phrase>)>,
    sr: u32,
}

impl Rendered {
    /// What the harmonic limiter sees of a note: its harmonics before limiting.
    pub fn levels(&self, note: &Note) -> effects::Levels {
        let sr = self.sr as f64;
        let mid = ((note.out.0 + note.out.1) / 2.0 * sr) as isize;
        let Some((start, p)) = self.phrases.iter().rev().find(|p| p.0 <= mid) else { return Default::default() };
        // only the note with some context, cut on an F0 frame
        let t0 = ((note.out.0 - *start as f64 / sr - 0.2).max(0.0) * 10.0).floor() / 10.0;
        let x = p.unlimited.as_ref().unwrap_or(&p.audio);
        let a = ((t0 * sr) as usize).min(x.len());
        let b = (((note.out.1 - *start as f64 / sr + 0.2) * sr) as usize).clamp(a, x.len());
        let f0 = &p.f0[((t0 / FRAME).round() as usize).min(p.f0.len())..];
        let local = |t: f64| t - *start as f64 / sr - t0;
        let x: Vec<f64> = x[a..b].iter().map(|&v| v as f64).collect();
        effects::levels(&x, self.sr, f0, (local(note.out.0), local(note.out.1)))
    }
}

#[derive(Default)]
pub struct Renderer {
    /// Phrase by everything that shapes it; the count is how many renders ago it was last used.
    cache: HashMap<String, (Arc<Phrase>, u32)>,
}

impl Renderer {
    pub fn render(&mut self, src: &Source, song: &Song) -> Rendered {
        let (sr, p) = (src.sr as f64, pad(src.sr));
        let map = TimeMap::new(&song.notes, src.duration());
        // Ratchet hears the pitch averaged over 25 ms, so quicker wobble survives even a flat note
        let hears = song.pitch_engine == PitchEngine::Ratchet;
        let sung = if hears { Cow::Owned(smooth(&src.midi, 5)) } else { Cow::Borrowed(&src.midi[..]) };
        let contour = Contour::over(sung, &song.notes);
        let jobs: Vec<(isize, usize, String, Local)> = src
            .phrases
            .iter()
            .map(|&span| {
                let local = Local::new(src, &map, span);
                // with the neighbours on either side, which a transition may reach into
                let a = song.notes.partition_point(|n| n.src.1 <= span.0).saturating_sub(1);
                let b = (song.notes.partition_point(|n| n.src.0 < span.1) + 1).min(song.notes.len());
                let mine: Vec<Note> = song.notes[a.min(b)..b]
                    .iter()
                    .map(|n| Note { out: (n.out.0 - local.t0, n.out.1 - local.t0), ..n.clone() })
                    .collect();
                let key = serde_json::to_string(&(local.s0, &local.map, song.pitch_engine, song.stretch_engine, song.hardness, &mine)).unwrap();
                ((local.t0 * sr).round() as isize, local.len, key, local)
            })
            .collect();
        let fresh: Vec<(String, Arc<Phrase>)> = jobs
            .par_iter()
            .filter(|j| !self.cache.contains_key(&j.2))
            .map(|j| (j.2.clone(), Arc::new(j.3.render(src, song, &contour))))
            .collect();
        self.cache.values_mut().for_each(|v| v.1 += 1);
        self.cache.extend(fresh.into_iter().map(|(k, v)| (k, (v, 0))));

        let mut audio = vec![0f32; (map.end() * sr).round() as usize];
        let mut phrases = vec![];
        for (n, (start, len, key, _)) in jobs.iter().enumerate() {
            let entry = self.cache.get_mut(key).unwrap();
            entry.1 = 0;
            let phrase = entry.0.clone();
            for i in 0..*len {
                let Some(y) = usize::try_from(start + i as isize).ok().and_then(|k| audio.get_mut(k)) else { continue };
                let fade = |edge: usize| ((edge as f32 + 0.5) / (2 * p) as f32).min(1.0);
                let a = if n == 0 { 1.0 } else { fade(i) };
                let b = if n + 1 == jobs.len() { 1.0 } else { fade(len - 1 - i) };
                *y += phrase.audio[i] * a.min(b);
            }
            phrases.push((*start, phrase));
        }
        self.cache.retain(|_, v| v.1 < 10); // keeps the last few states, so undo is instant
        let peak = audio.iter().fold(0f32, |m, v| m.max(v.abs()));
        Rendered { mix: None, audio, peak, phrases, sr: src.sr }
    }
}

/// A phrase's own time frame: everything starts `pad` before the phrase.
struct Local {
    /// Start in the recording and in the output, in seconds, on whole samples.
    s0: f64,
    t0: f64,
    /// Output length in samples.
    len: usize,
    /// Source length in samples.
    src_len: usize,
    /// (played, recorded) in samples from the start.
    map: Vec<(f64, f64)>,
}

impl Local {
    fn new(src: &Source, map: &TimeMap, (a, b): (f64, f64)) -> Local {
        let (sr, p) = (src.sr as f64, pad(src.sr) as f64);
        let (a1, b1, o0, o1) = ((a * sr).round(), (b * sr).round(), (map.out(a) * sr).round(), (map.out(b) * sr).round());
        let len = (o1 - o0 + 2.0 * p) as usize;
        let src_len = (b1 - a1 + 2.0 * p) as usize;
        let mut points = vec![(0.0, 0.0), (p, p)];
        let mut add = |o: f64, s: f64| {
            let last = points[points.len() - 1];
            if o > last.0 + 1e-3 && s > last.1 + 1e-3 {
                points.push((o, s));
            }
        };
        for &(o, s) in map.points.iter().filter(|q| q.1 > a && q.1 < b) {
            let (o, s) = (o * sr - o0 + p, s * sr - a1 + p);
            if o < len as f64 - p - 1e-3 && s < src_len as f64 - p - 1e-3 {
                // rounding keeps the cache key stable when the whole phrase moves
                add((o * 8.0).round() / 8.0, (s * 8.0).round() / 8.0);
            }
        }
        add(len as f64 - p, src_len as f64 - p);
        add(len as f64, src_len as f64);
        if points.iter().all(|q| (q.0 - q.1).abs() < 0.51) {
            points = vec![(0.0, 0.0), (len as f64, src_len as f64)];
        }
        Local { s0: (a1 - p) / sr, t0: (o0 - p) / sr, len, src_len, map: points }
    }

    fn render(&self, src: &Source, song: &Song, contour: &Contour) -> Phrase {
        let sr = src.sr as f64;
        let first = (self.s0 * sr).round() as isize;
        let at = |i: usize| usize::try_from(first + i as isize).ok().and_then(|i| src.x.get(i)).map_or(0.0, |&v| v as f64);
        let x: Vec<f64> = (0..self.src_len).map(at).collect();
        let stretched = self.map.len() > 2 || self.len != self.src_len;
        let back: Vec<(f64, f64)> = self.map.iter().map(|p| (p.1, p.0)).collect();
        let (src_at, out_at) = (|o: f64| interp(&self.map, o), |s: f64| interp(&back, s));

        // The edit over output time t (s from the start) as (recorded time, F0 ratio, formant)
        let notes = &song.notes;
        // the pad around a phrase overlaps the next one; it keeps this phrase's own settings
        let p = pad(src.sr) as f64 / sr + 1e-3;
        let end = (self.len as f64 / sr - p).max(p);
        let played = |t: f64| t.clamp(p, end) + self.t0;
        let nearest = |t: f64| -> Option<&Note> {
            let t = played(t);
            let i = notes.partition_point(|n| (n.out.1) < t);
            match (i.checked_sub(1).map(|i| &notes[i]), notes.get(i)) {
                (Some(a), Some(b)) => Some(if t - a.out.1 < b.out.0 - t { a } else { b }),
                (a, b) => a.or(b),
            }
        };
        let frames = |n: usize| (n as f64 / sr / FRAME).ceil() as usize + 1;
        let per_frame = |g: &(dyn Fn(f64) -> f64 + Sync)| (0..frames(self.len)).map(|i| g(i as f64 * FRAME)).collect::<Vec<f64>>();
        let recorded = |t: f64| src_at(t * sr) / sr + self.s0;
        let semitones = |t: f64| contour.shift(played(t), recorded(t));
        let pulled = (song.pitch_engine == PitchEngine::Ratchet).then(|| ratchet::glide(&per_frame(&semitones), song.hardness));
        let edit = |t: f64| {
            let semitones = pulled.as_ref().map_or_else(|| semitones(t), |p| lerp(p, t / FRAME));
            (recorded(t), 2f64.powf(semitones / 12.0), nearest(t).map_or(0.0, |n| n.formant))
        };
        let f0_in = |s: f64| hz(src.midi_at(s + self.s0));
        let shifted = per_frame(&|t| (edit(t).1 - 1.0).abs()).iter().any(|v| *v > 1e-5);
        let formed = per_frame(&|t| edit(t).2.abs()).iter().any(|v| *v > 1e-3);
        let pitched = shifted || formed;

        let voiced = |s: f64| src.voiced_at(s + self.s0);
        let cycles = |turnstile: bool, f0: &(dyn Fn(f64) -> f64 + Sync), x: &[f64], n: usize, edit: &(dyn Fn(f64) -> (f64, f64, f64) + Sync)| {
            let e: Vec<(f64, f64, f64)> = (0..lockstep::frames(n, src.sr)).map(|i| edit(i as f64 * lockstep::HOP)).collect();
            let pick = |g: fn(&(f64, f64, f64)) -> f64| e.iter().map(g).collect::<Vec<f64>>();
            // a step in formant between notes is spread over 20 ms
            let (ratio, at, formant) = (pick(|e| e.1), pick(|e| e.0), smooth(&pick(|e| e.2), 41));
            if turnstile {
                turnstile::render(x, src.sr, f0, voiced, n, &ratio, &at, &formant)
            } else {
                lockstep::render(x, src.sr, f0, n, &ratio, &at, &formant)
            }
        };
        let one_pass = |p: PitchEngine, s: StretchEngine| {
            (pitched || stretched) && (!pitched || song.pitch_engine == p) && (!stretched || song.stretch_engine == s)
        };
        let turnstile = one_pass(PitchEngine::Turnstile, StretchEngine::Turnstile);
        let mut y = if turnstile || one_pass(PitchEngine::Lockstep, StretchEngine::Lockstep) {
            cycles(turnstile, &f0_in, &x, self.len, &|t| {
                let (s, r, f) = edit(t);
                (s - self.s0, r, f)
            })
        } else {
            // pitch first, at the recorded timing, then time
            let n = frames(x.len());
            let time = |i: usize| i as f64 * FRAME;
            let e: Vec<(f64, f64, f64)> = (0..n).map(|i| edit(out_at(time(i) * sr) / sr)).collect();
            let (ratio, formant): (Vec<f64>, Vec<f64>) = e.iter().map(|e| (e.1, e.2)).unzip();
            let formant = smooth(&formant, 5);
            let tracked = || (0..n).map(|i| if src.voiced_at(time(i) + self.s0) { f0_in(time(i)) } else { 0.0 }).collect::<Vec<f64>>();
            let y = match song.pitch_engine {
                _ if !pitched => x,
                PitchEngine::Lockstep | PitchEngine::Turnstile => cycles(song.pitch_engine == PitchEngine::Turnstile, &f0_in, &x, x.len(), &|t| (t, lerp(&ratio, t / FRAME), lerp(&formant, t / FRAME))),
                PitchEngine::World => world::shift(&x, src.sr, &tracked(), &ratio, &formant),
                PitchEngine::Psola => psola::shift(&x, src.sr, &tracked(), &ratio, &formant),
                PitchEngine::Ratchet => {
                    // its formants move with the pitch; a note's own formant setting goes on top
                    let x = if formed { cycles(true, &f0_in, &x, x.len(), &|t| (t, 1.0, lerp(&formant, t / FRAME))) } else { x };
                    ratchet::shift(&x, src.sr, f0_in, &ratio)
                }
            };
            match song.stretch_engine {
                _ if !stretched => y,
                StretchEngine::Lockstep | StretchEngine::Turnstile => {
                    cycles(song.stretch_engine == StretchEngine::Turnstile, &|s| f0_in(s) * lerp(&ratio, s / FRAME), &y, self.len, &|t| (src_at(t * sr) / sr, 1.0, 0.0))
                }
                StretchEngine::MonoPlus => splice::mono_plus(&y, src.sr, self.len, src_at, out_at),
                StretchEngine::SpeechPlus => splice::speech_plus(&y, src.sr, self.len, src_at),
                StretchEngine::Rubberband => rubberband::stretch(&y, src.sr, self.len, &self.map),
            }
        };

        // Effects run on the result and follow its pitch; each note brings its own amounts.
        let f0 = per_frame(&|t| {
            let (s, r, _) = edit(t);
            if src.voiced_at(s) { hz(src.midi_at(s)) * r } else { 0.0 }
        });
        let amount = |g: fn(&Note) -> f64| smooth(&per_frame(&|t| nearest(t).map_or(0.0, g)), 5);
        let mine: Vec<&Note> = notes.iter().filter(|n| n.out.1 > self.t0 && n.out.0 < self.t0 + self.len as f64 / sr).collect();
        let any = |g: fn(&Note) -> f64| mine.iter().any(|n| g(n) > 0.0);
        if any(|n| n.breath) {
            let a = amount(|n| n.breath);
            y = effects::breathiness(&y, src.sr, &f0, |t| lerp(&a, t / FRAME));
        }
        if any(|n| n.clean) {
            let (a, b) = (amount(|n| n.clean), amount(|n| n.rollback));
            y = effects::cleanliness(&y, src.sr, &f0, |t| lerp(&a, t / FRAME), |t| lerp(&b, t / FRAME));
        }
        if any(|n| n.low_cut) {
            let edge = |a: &Note, b: &Note| (a.out.1 + b.out.0) / 2.0 - self.t0;
            let spans: Vec<(f64, f64, f64)> = (0..mine.len())
                .map(|i| {
                    let a = if i == 0 { 0.0 } else { edge(mine[i - 1], mine[i]) };
                    let b = if i + 1 == mine.len() { self.len as f64 / sr } else { edge(mine[i], mine[i + 1]) };
                    let mut v: Vec<f64> = f0[(a / FRAME) as usize..((b / FRAME) as usize).min(f0.len())].iter().copied().filter(|f| *f > 0.0).collect();
                    v.sort_by(f64::total_cmp);
                    // the lowest sustained pitch of the note; 50 Hz where there is none
                    (a, b, effects::low_cut_hz(v.get(v.len() / 20).copied().unwrap_or(50.0), mine[i].low_cut))
                })
                .collect();
            y = effects::low_cut(&y, src.sr, &spans);
        }
        let limits: Vec<LimiterSpan> = mine
            .iter()
            .filter(|n| n.ceilings.iter().any(|c| *c < 0.0))
            .map(|n| LimiterSpan { span: (n.out.0 - self.t0, n.out.1 - self.t0), ceilings: n.ceilings })
            .collect();
        let gain = per_frame(&|t| self.gain(src, &mine, t, src_at(t * sr) / sr + self.s0));
        let finish = |mut y: Vec<f64>| -> Vec<f32> {
            if gain.iter().any(|g| *g != 1.0) {
                effects::gain(&mut y, src.sr, &gain);
            }
            y.iter().map(|&v| v as f32).collect()
        };
        let limited = (!limits.is_empty()).then(|| effects::harmonic_limiter(&y, src.sr, &f0, &limits));
        match limited {
            Some(l) => Phrase { audio: finish(l), unlimited: Some(y.iter().map(|&v| v as f32).collect()), f0 },
            None => Phrase { audio: finish(y), unlimited: None, f0 },
        }
    }

    /// Volume at time `t` from the phrase start, where the recording is at `s`.
    fn gain(&self, src: &Source, mine: &[&Note], t: f64, s: f64) -> f64 {
        let t = t + self.t0;
        let db = |v: f64| 10f64.powf(v / 20.0);
        match mine.iter().find(|n| t >= n.out.0 && t < n.out.1) {
            Some(n) if n.mute => 0.0,
            Some(n) => {
                let ramp = |at: f64, ms: f64| if ms > 0.0 { (at * 1000.0 / ms).min(1.0) } else { 1.0 };
                let hiss = if src.sibilant[((s / FRAME).max(0.0) as usize).min(src.sibilant.len() - 1)] { db(n.sibilant_db) } else { 1.0 };
                db(n.gain_db) * hiss * ramp(t - n.out.0, n.fade_in) * ramp(n.out.1 - t, n.fade_out)
            }
            None => {
                // a gap pulled open between notes that touch in the recording has nothing to play
                let i = mine.partition_point(|n| n.out.1 <= t);
                let torn = i > 0 && i < mine.len() && mine[i].src.0 - mine[i - 1].src.1 < 0.01;
                if torn { 0.0 } else { 1.0 }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::midi;
    use crate::source::tests::sing;

    fn setup() -> (Source, Song) {
        let s = sing(&[(57.0, 0.5, 0.3), (60.0, 0.5, 0.0), (64.0, 0.5, 0.3), (55.0, 0.4, 0.2)]);
        let song = Song::new(s.notes.clone());
        (s, song)
    }
    fn pitch_at(y: &[f32], sr: u32, t: f64) -> f64 {
        let x: Vec<f64> = y.iter().map(|&v| v as f64).collect();
        midi(world::track_f0(&x, sr)[(t / FRAME) as usize])
    }

    #[test]
    fn unedited_is_bit_identical_and_edits_stay_local() {
        let (s, mut song) = setup();
        let mut r = Renderer::default();
        assert!(r.render(&s, &song).audio == s.x);
        song.notes[1].pitch += 2.0;
        let y = r.render(&s, &song).audio;
        let (a, b) = ((s.phrases[0].1 * 44100.0) as usize - 500, (s.phrases[2].0 * 44100.0) as usize + 500);
        assert!(y[..a] == s.x[..a] && y[b..] == s.x[b..] && y[a..b] != s.x[a..b]);
    }

    #[test]
    fn the_cache_never_returns_an_old_edit() {
        let (s, mut song) = setup();
        let mut r = Renderer::default();
        song.notes.iter_mut().for_each(|n| n.transition = 400.0);
        for i in 0..song.notes.len() {
            song.notes[i].pitch += 3.0;
            assert!(r.render(&s, &song).audio == Renderer::default().render(&s, &song).audio, "note {i}");
        }
        song.pitch_engine = PitchEngine::Ratchet;
        song.notes[2].pitch += 2.0; // a step inside a phrase, for the pull to work on
        let hard = r.render(&s, &song).audio;
        song.hardness = 0.0;
        assert!(r.render(&s, &song).audio != hard);
    }

    #[test]
    fn every_engine_hits_pitch_and_time() {
        let (s, base) = setup();
        let stretches = [StretchEngine::Lockstep, StretchEngine::Turnstile, StretchEngine::MonoPlus, StretchEngine::SpeechPlus, StretchEngine::Rubberband];
        for pitch in [PitchEngine::Lockstep, PitchEngine::Turnstile, PitchEngine::World, PitchEngine::Psola, PitchEngine::Ratchet] {
            for stretch in stretches {
                let mut song = Song { pitch_engine: pitch, stretch_engine: stretch, ..base.clone() };
                for i in 0..4 {
                    song.notes[i].modulation = 0.0;
                    song.notes[i].drift = 0.0;
                }
                song.notes[0].pitch = 59.0;
                song.notes[2].pitch = 62.0;
                song.move_edge(3, true, 0.4);
                let y = Renderer::default().render(&s, &song);
                assert!(y.audio.iter().all(|v| v.is_finite()) && y.peak < 1.5, "{pitch:?} {stretch:?} {}", y.peak);
                assert!((y.audio.len() as f64 / 44100.0 - s.duration() - 0.4).abs() < 0.001, "{} {}", y.audio.len(), s.x.len());
                for (n, want) in song.notes.iter().zip([59.0, 60.0, 62.0, 55.0]) {
                    let got = pitch_at(&y.audio, 44100, (n.out.0 + n.out.1) / 2.0);
                    assert!((got - want).abs() < 0.25, "{pitch:?} {stretch:?}: {got:.2} instead of {want}");
                }
            }
        }
    }

    #[test]
    fn effects_are_per_note() {
        let (s, mut song) = setup();
        song.notes[1].mute = true;
        song.notes[2].gain_db = -6.0;
        song.notes[3].ceilings[1] = -15.0;
        let mut r = Renderer::default();
        let y = r.render(&s, &song);
        let rms = |x: &[f32], n: &Note| {
            let m = ((n.out.0 + n.out.1) / 2.0 * 44100.0) as usize;
            (x[m - 4000..m + 4000].iter().map(|v| (v * v) as f64).sum::<f64>() / 8000.0).sqrt()
        };
        assert!(rms(&y.audio, &song.notes[1]) == 0.0);
        let cut = rms(&y.audio, &song.notes[2]) / rms(&s.x, &song.notes[2]);
        assert!((cut - 0.501).abs() < 0.01, "{cut} {:?}", song.notes.iter().map(|n| (n.out, n.orig, n.joined)).collect::<Vec<_>>());
        let before = y.levels(&song.notes[3]);
        assert!((before.f0 - hz(55.0)).abs() < 3.0 && before.peaks.len() == effects::HARMONICS);
        assert!((before.peaks[0] - before.peaks[1] - 6.0).abs() < 1.0, "{:?}", &before.peaks[..3]);
        assert!(rms(&y.audio, &song.notes[3]) < 0.95 * rms(&s.x, &song.notes[3]));
    }

    #[test]
    fn extreme_edits_stay_finite() {
        let (s, mut song) = setup();
        for n in &mut song.notes {
            (n.pitch, n.formant, n.breath, n.clean, n.low_cut, n.rollback) = (n.pitch - 24.0, 12.0, 100.0, 100.0, 100.0, 100.0);
            (n.modulation, n.drift, n.attack, n.sibilant_db) = (3.0, -1.0, 1.0, -60.0);
            n.vibrato.depth = 200.0;
            n.ceilings = [-40.0; effects::HARMONICS];
        }
        song.move_edge(3, true, 3.0);
        song.move_edge(1, false, 0.4);
        song.notes[1].joined = false;
        song.move_edge(2, false, 0.2);
        let y = Renderer::default().render(&s, &song);
        assert!(y.audio.iter().all(|v| v.is_finite()) && y.peak < 2.0, "{}", y.peak);
    }
}
