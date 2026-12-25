//! The loaded recording: samples, pitch track and note detection. Never changes after loading.
use crate::dsp::world::{self, FRAME};
use crate::dsp::{interp, lerp, median};
use crate::song::Note;
use crate::tape::Piece;
use rayon::prelude::*;
use std::path::Path;

/// Samples per (min, max) pair of the waveform overview.
pub const PEAK_BLOCK: usize = 64;

pub struct Source {
    pub sr: u32,
    /// Mono samples.
    pub x: Vec<f32>,
    /// Pitch as a fractional MIDI note every FRAME seconds, interpolated across unvoiced frames.
    pub midi: Vec<f64>,
    pub voiced: Vec<bool>,
    /// Voiced with a waveform that repeats at that pitch: what the notes are made from. The engines use `voiced`.
    pub melodic: Vec<bool>,
    pub sibilant: Vec<bool>,
    /// Level in dBFS per frame.
    pub level: Vec<f64>,
    pub peaks: Vec<(f32, f32)>,
    /// Spans (source s) that render on their own; cut in silence, they tile the whole file.
    pub phrases: Vec<(f64, f64)>,
    pub notes: Vec<Note>,
}

pub fn hz(midi: f64) -> f64 {
    440.0 * 2f64.powf((midi - 69.0) / 12.0)
}

pub fn midi(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

/// The samples interleaved, the number of channels and the rate.
pub fn decode(path: &Path) -> Result<(Vec<f32>, usize, u32), String> {
    use symphonia::core::errors::Error;
    use symphonia::core::formats::{TrackType, probe::Hint};
    use symphonia::core::io::MediaSourceStream;
    let file = std::fs::File::open(path).map_err(|e| format!("Cannot open the file: {e}"))?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())
        .map_err(|_| "This is not an audio format FreqEnforcer can read.".to_string())?;
    let track = format.default_track(TrackType::Audio).ok_or("The file has no audio track.")?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("The file has no audio track.")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &Default::default())
        .map_err(|_| "This audio codec is not supported.".to_string())?;
    let (mut x, mut sr, mut block, mut channels) = (vec![], 0, vec![], 1);
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(_) if !x.is_empty() => break, // a truncated file still yields what came before the damage
            Err(e) => return Err(format!("The file is damaged: {e}")),
        };
        if packet.track_id != id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                channels = buf.spec().channels().count().max(1);
                sr = buf.spec().rate();
                block.resize(buf.samples_interleaved(), 0f32);
                buf.copy_to_slice_interleaved(&mut block);
                x.extend_from_slice(&block);
            }
            Err(Error::DecodeError(_)) => {}
            Err(e) => return Err(format!("The file is damaged: {e}")),
        }
    }
    Ok((x, channels, sr))
}

impl Source {
    pub fn load(path: &Path) -> Result<Source, String> {
        let (x, channels, sr) = decode(path)?;
        let x = if channels == 1 { x } else { x.chunks(channels).map(|c| c.iter().sum::<f32>() / channels as f32).collect() };
        Source::new(x, sr)
    }

    pub fn new(mut x: Vec<f32>, sr: u32) -> Result<Source, String> {
        if sr < 8000 || sr > 192_000 {
            return Err(format!("Sample rate {sr} Hz is not supported (8 to 192 kHz)."));
        }
        if x.len() < sr as usize / 10 {
            return Err("The recording is shorter than 0.1 s.".into());
        }
        x.iter_mut().filter(|v| !v.is_finite()).for_each(|v| *v = 0.0);
        let frames = (x.len() as f64 / sr as f64 / FRAME) as usize + 1;
        let at = |i: usize| ((i as f64 * FRAME * sr as f64) as usize).min(x.len());
        let (level, crossings): (Vec<f64>, Vec<f64>) = (0..frames)
            .map(|i| {
                let s = &x[at(i.saturating_sub(2))..at(i + 2)];
                let n = s.len().max(1) as f64;
                let power = s.iter().map(|v| (v * v) as f64).sum::<f64>() / n;
                let flips = s.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
                (10.0 * power.max(1e-12).log10(), flips as f64 / n * sr as f64)
            })
            .unzip();
        let top = level.iter().copied().fold(-120.0, f64::max);
        let quiet = (top - 45.0).max(-75.0);

        let raw = track(&x, sr, frames);
        // the tracker finds a pitch in hiss and room noise too, but there the waveform does not repeat at that pitch
        let repeat: Vec<f64> = (0..frames).into_par_iter().map(|i| repeats(&x, sr, i, raw[i])).collect();
        let near = |i: usize| i.saturating_sub(2)..(i + 3).min(frames);
        let clear: Vec<bool> = (0..frames).map(|i| repeat[near(i)].iter().sum::<f64>() > 0.5 * near(i).len() as f64).collect();
        // two frames wider, because at the edge of a vowel the check still hears the silence beside it
        let sung: Vec<bool> = (0..frames).map(|i| clear[near(i)].contains(&true)).collect();
        // a bright vowel crosses zero as often as an s does
        let sibilant: Vec<bool> = (0..frames).map(|i| level[i] > quiet && crossings[i] > 5000.0 && !clear[i]).collect();
        let mut voiced: Vec<bool> = (0..frames).map(|i| raw[i] > 0.0 && level[i] > quiet && !sibilant[i]).collect();
        flip_short_runs(&mut voiced, false, 3);
        flip_short_runs(&mut voiced, true, 6);
        let mut melodic: Vec<bool> = voiced.iter().zip(&sung).map(|(v, s)| *v && *s).collect();
        flip_short_runs(&mut melodic, false, 3);
        flip_short_runs(&mut melodic, true, 6);
        // a closed gap may hold frames without a pitch, so the known points come from the tracker
        let known: Vec<(f64, f64)> = (0..frames).filter(|&i| voiced[i] && raw[i] > 0.0).map(|i| (i as f64, midi(raw[i]))).collect();
        let curve = if known.is_empty() { vec![57.0; frames] } else { (0..frames).map(|i| interp(&known, i as f64)).collect() };

        let peaks = peaks(&x);
        let mut s = Source { sr, x, midi: curve, voiced, melodic, sibilant, level, peaks, phrases: vec![], notes: vec![] };
        s.notes = s.detect(quiet);
        s.phrases = s.cut_phrases();
        Ok(s)
    }

    /// The vocal track an edit plays from: pieces of this recording and silence, end to end, with a 3 ms fade at
    /// every cut so it does not click. The analysis comes along, so nothing is tracked again.
    pub fn assemble(&self, tape: &[Piece], notes: &[Note]) -> Source {
        if tape.is_empty() {
            return self.with(self.x.clone(), self.midi.clone(), self.voiced.clone(), self.melodic.clone(), self.sibilant.clone(), self.level.clone(), notes);
        }
        let sr = self.sr as f64;
        let ramp = (sr * 0.003) as usize;
        let mut x = Vec::new();
        let mut starts = vec![];
        let mut t = 0.0;
        for (k, p) in tape.iter().enumerate() {
            starts.push(t);
            t += p.len;
            let first = x.len();
            let n = ((t * sr).round() as usize).saturating_sub(first);
            let Some(from) = p.from else {
                x.resize(first + n, 0.0);
                continue;
            };
            let from = (from * sr).round() as usize;
            x.extend((0..n).map(|i| {
                let fade_in = if k > 0 { ((i + 1) as f32 / ramp as f32).min(1.0) } else { 1.0 };
                let fade_out = if k + 1 < tape.len() { ((n - i) as f32 / ramp as f32).min(1.0) } else { 1.0 };
                self.x.get(from + i).copied().unwrap_or(0.0) * fade_in * fade_out
            }));
        }
        let frames = (x.len() as f64 / sr / FRAME) as usize + 1;
        let mut k = 0;
        // for each frame of the track, the frame of the recording it comes from
        let at: Vec<Option<usize>> = (0..frames)
            .map(|i| {
                let t = i as f64 * FRAME;
                while k + 1 < tape.len() && t >= starts[k + 1] {
                    k += 1;
                }
                tape[k].from.map(|f| (((f + t - starts[k]) / FRAME).round().max(0.0) as usize).min(self.midi.len() - 1))
            })
            .collect();
        let mut last = self.midi[0];
        let midi = at.iter().map(|j| {
            last = j.map_or(last, |j| self.midi[j]);
            last
        });
        let midi = midi.collect();
        let flags = |v: &[bool]| at.iter().map(|j| j.is_some_and(|j| v[j])).collect();
        let level = at.iter().map(|j| j.map_or(-120.0, |j| self.level[j])).collect();
        self.with(x, midi, flags(&self.voiced), flags(&self.melodic), flags(&self.sibilant), level, notes)
    }

    #[allow(clippy::too_many_arguments)]
    fn with(&self, x: Vec<f32>, midi: Vec<f64>, voiced: Vec<bool>, melodic: Vec<bool>, sibilant: Vec<bool>, level: Vec<f64>, notes: &[Note]) -> Source {
        let peaks = peaks(&x);
        let mut s = Source { sr: self.sr, x, midi, voiced, melodic, sibilant, level, peaks, phrases: vec![], notes: notes.to_vec() };
        s.phrases = s.cut_phrases();
        s
    }

    pub fn duration(&self) -> f64 {
        self.x.len() as f64 / self.sr as f64
    }

    pub fn midi_at(&self, t: f64) -> f64 {
        lerp(&self.midi, t / FRAME)
    }

    pub fn voiced_at(&self, t: f64) -> bool {
        self.voiced[((t / FRAME).round().max(0.0) as usize).min(self.voiced.len() - 1)]
    }

    /// Whether the pitch at `t` is clear enough to be part of the melody.
    pub fn melodic_at(&self, t: f64) -> bool {
        self.melodic[((t / FRAME).round().max(0.0) as usize).min(self.melodic.len() - 1)]
    }

    /// Frames with a clear pitch inside a source span.
    fn melodic_in(&self, span: (f64, f64)) -> impl Iterator<Item = usize> + '_ {
        let end = ((span.1 / FRAME).round() as usize).min(self.melodic.len());
        ((span.0 / FRAME).round() as usize..end).filter(|&i| self.melodic[i])
    }

    /// The pitch a listener hears in a span: the median of the voiced frames, weighted by loudness.
    pub fn centre(&self, span: (f64, f64)) -> Option<f64> {
        let mut v: Vec<(f64, f64)> = self.melodic_in(span).map(|i| (self.midi[i], 10f64.powf(self.level[i] / 20.0))).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let half = v.iter().map(|p| p.1).sum::<f64>() / 2.0;
        let mut acc = 0.0;
        v.iter().find(|p| {
            acc += p.1;
            acc >= half
        }).map(|p| p.0)
    }

    /// Where the vowel starts, the moment that is heard as "on the beat".
    pub fn onset(&self, span: (f64, f64)) -> f64 {
        self.melodic_in(span).next().map_or(span.0, |i| i as f64 * FRAME)
    }

    fn detect(&self, quiet: f64) -> Vec<Note> {
        // pitched cores, in frames
        let mut cores: Vec<(usize, usize, bool)> = vec![];
        for (a, b) in runs(&self.melodic) {
            let cuts = segment(&steady(&self.midi[a..b]), &self.level[a..b]);
            cores.extend(cuts.windows(2).map(|w| (a + w[0], a + w[1], true)));
        }
        // consonants and breaths around them
        let sounding: Vec<bool> = self.level.iter().map(|&l| l > quiet).collect();
        let n = cores.len();
        let mut spare = vec![];
        for g in 0..=n {
            let a = if g == 0 { 0 } else { cores[g - 1].1 };
            let b = if g == n { sounding.len() } else { cores[g].0 };
            for (p, q) in runs(&sounding[a..b]) {
                let (p, q) = (a + p, a + q);
                let (left, right) = (g > 0 && p == a, g < n && q == b);
                match (left, right, q - p) {
                    (true, true, ..=50) => {
                        let m = (p..q).min_by(|&i, &j| self.level[i].total_cmp(&self.level[j])).unwrap();
                        cores[g - 1].1 = m;
                        cores[g].0 = m;
                    }
                    (true, false, ..=30) => cores[g - 1].1 = q,
                    (false, true, ..=50) => cores[g].0 = p,
                    (_, _, 8..) => spare.push((p, q, false)),
                    _ => {}
                }
            }
        }
        cores.extend(spare);
        cores.sort();
        let end = self.duration();
        let spans: Vec<(f64, f64)> = cores.iter().map(|c| (c.0 as f64 * FRAME, (c.1 as f64 * FRAME).min(end))).collect();
        let mut last = cores.iter().zip(&spans).find(|c| c.0.2).and_then(|c| self.centre(*c.1)).unwrap_or(57.0);
        cores
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if c.2 {
                    last = self.centre(spans[i]).unwrap_or(last);
                }
                let joined = cores.get(i + 1).is_some_and(|next| next.0 == c.1);
                Note::new(spans[i], self.onset(spans[i]), last, c.2, joined)
            })
            .collect()
    }

    fn cut_phrases(&self) -> Vec<(f64, f64)> {
        let mut cuts = vec![0.0];
        for w in self.notes.windows(2) {
            if w[1].src.0 - w[0].src.1 >= 0.06 {
                cuts.push((w[0].src.1 + w[1].src.0) / 2.0);
            }
        }
        cuts.push(self.duration());
        // shortcut: 20 s without a pause is cut at its quietest frame (a 20 ms crossfade), carry phase over if audible
        let mut i = 1;
        while i < cuts.len() {
            if cuts[i] - cuts[i - 1] > 20.0 {
                let (a, b) = (((cuts[i - 1] + 8.0) / FRAME) as usize, ((cuts[i - 1] + 18.0) / FRAME) as usize);
                let m = (a..b).min_by(|&i, &j| self.level[i].total_cmp(&self.level[j])).unwrap();
                cuts.insert(i, m as f64 * FRAME);
            }
            i += 1;
        }
        cuts.windows(2).map(|w| (w[0], w[1])).collect()
    }
}

/// (min, max) of every PEAK_BLOCK samples.
fn peaks(x: &[f32]) -> Vec<(f32, f32)> {
    x.chunks(PEAK_BLOCK).map(|c| c.iter().fold((0f32, 0f32), |(a, b), v| (a.min(*v), b.max(*v)))).collect()
}

/// F0 of a long file: 8 s pieces with half a second of context, tracked in parallel.
fn track(x: &[f32], sr: u32, frames: usize) -> Vec<f64> {
    const PIECE: usize = 8; // whole seconds, so pieces start on a sample and on a frame
    let (sr_, per_s) = (sr as usize, (1.0 / FRAME).round() as usize);
    let pieces: Vec<Vec<f64>> = (0..x.len().div_ceil(PIECE * sr_))
        .into_par_iter()
        .map(|p| {
            let start = (p * PIECE).saturating_sub(1);
            let end = ((p + 1) * PIECE + 1) * sr_;
            let seg: Vec<f64> = x[start * sr_..end.min(x.len())].iter().map(|&v| v as f64).collect();
            let f = world::track_f0(&seg, sr);
            f.into_iter().skip((p * PIECE - start) * per_s).take(PIECE * per_s).collect()
        })
        .collect();
    let mut f = pieces.concat();
    f.resize(frames, 0.0);
    f
}

/// How alike two neighbouring periods of `f0` are around frame `i`: near 1 in a voice, near 0 in noise.
fn repeats(x: &[f32], sr: u32, i: usize, f0: f64) -> f64 {
    if f0 <= 0.0 {
        return 0.0;
    }
    let period = (sr as f64 / f0).round() as usize;
    let len = period.max(sr as usize / 200); // 5 ms, so a high pitch is not judged on a few samples
    let Some(last) = x.len().checked_sub(len + period + 2) else { return 0.0 };
    let start = ((i as f64 * FRAME * sr as f64) as usize).saturating_sub((len + period) / 2).min(last);
    let a = &x[start..start + len];
    // the period is only known to a sample or two
    (period.saturating_sub(2)..=period + 2)
        .map(|lag| {
            let (mut ab, mut aa, mut bb) = (0.0, 1e-12, 1e-12);
            for (&p, &q) in a.iter().zip(&x[start + lag..]) {
                let (p, q) = (p as f64, q as f64);
                (ab, aa, bb) = (ab + p * q, aa + p * p, bb + q * q);
            }
            ab / (aa * bb).sqrt()
        })
        .fold(0.0, f64::max)
}

/// Spans of `true`.
fn runs(v: &[bool]) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut i = 0;
    for c in v.chunk_by(|a, b| a == b) {
        if c[0] {
            out.push((i, i + c.len()));
        }
        i += c.len();
    }
    out
}

/// Inverts runs of `value` shorter than `min`, except at the ends.
fn flip_short_runs(v: &mut [bool], value: bool, min: usize) {
    let flipped: Vec<bool> = v.iter().map(|&b| b == value).collect();
    for (a, b) in runs(&flipped) {
        if b - a < min && (value || (a > 0 && b < v.len())) {
            v[a..b].fill(!value);
        }
    }
}

/// Running median over 155 ms, about one vibrato cycle: flattens vibrato but keeps the steps between notes sharp.
fn steady(pitch: &[f64]) -> Vec<f64> {
    (0..pitch.len()).map(|i| median(&mut pitch[i.saturating_sub(15)..(i + 16).min(pitch.len())].to_vec())).collect()
}

/// Cuts one voiced run into notes. Finds the piecewise-constant pitch with the least squared error, where every extra
/// note costs a penalty; a clear dip in level lowers it, so repeated notes on one pitch are still told apart. Glides
/// cost nothing, or a falling word would become a staircase of short notes.
fn segment(pitch: &[f64], level: &[f64]) -> Vec<usize> {
    const MIN: usize = 12; // frames
    const GLIDE: f64 = 0.1; // semitones per frame
    const PENALTY: f64 = 8.0; // semitones^2 * frames: one semitone held for 80 ms either side pays for a cut
    let n = pitch.len();
    let (mut w, mut s, mut s2) = (vec![0.0; n + 1], vec![0.0; n + 1], vec![0.0; n + 1]);
    let mean = pitch.iter().sum::<f64>() / n as f64;
    for i in 0..n {
        let (a, b) = (i.saturating_sub(3), (i + 3).min(n - 1));
        let still = if (pitch[b] - pitch[a]).abs() > GLIDE * (b - a) as f64 { 0.0 } else { 1.0 };
        w[i + 1] = w[i] + still;
        s[i + 1] = s[i] + still * (pitch[i] - mean);
        s2[i + 1] = s2[i] + still * (pitch[i] - mean).powi(2);
    }
    let cost = |a: usize, b: usize| s2[b] - s2[a] - (s[b] - s[a]).powi(2) / (w[b] - w[a]).max(1.0);
    let penalty = |i: usize| {
        let max = |r: &[f64]| r.iter().copied().fold(f64::MIN, f64::max);
        let (l, r) = (&level[i.saturating_sub(20)..i], &level[i..(i + 20).min(n)]);
        let is_low = level[i.saturating_sub(5)..(i + 6).min(n)].iter().all(|&v| v >= level[i]);
        let dip = if is_low { max(l).min(max(r)) - level[i] } else { 0.0 };
        PENALTY * (1.0 - ((dip - 4.0) / 6.0).clamp(0.0, 1.001))
    };
    let (mut best, mut from) = (vec![f64::INFINITY; n + 1], vec![0; n + 1]);
    best[0] = 0.0;
    for b in 1..=n {
        if b >= MIN {
            for a in (MIN..=b - MIN.min(b)).chain([0]) {
                let c = best[a] + cost(a, b) + if a > 0 { penalty(a) } else { 0.0 };
                if c < best[b] {
                    (best[b], from[b]) = (c, a);
                }
            }
        }
    }
    let mut cuts = vec![n];
    while cuts[cuts.len() - 1] > 0 {
        cuts.push(from[cuts[cuts.len() - 1]]);
    }
    cuts.reverse();
    cuts
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Sings (midi, seconds, gap after it) with a 5.5 Hz, 40 cent vibrato.
    pub fn sing(tune: &[(f64, f64, f64)]) -> Source {
        let sr = 44100;
        let (mut x, mut p) = (vec![0f32; sr / 5], 0.0);
        for &(m, dur, gap) in tune {
            let n = (dur * sr as f64) as usize;
            for i in 0..n {
                let t = i as f64 / sr as f64;
                p += hz(m + 0.4 * (TAU * 5.5 * t).sin()) / sr as f64;
                let env = (t / 0.02).min((dur - t) / 0.02).min(1.0);
                let v: f64 = (1..25).map(|h| (TAU * h as f64 * p + h as f64).cos() / h as f64).sum();
                x.push((0.2 * env * v) as f32);
            }
            x.resize(x.len() + (gap * sr as f64) as usize, 0.0);
        }
        Source::new(x, sr as u32).unwrap()
    }

    #[test]
    fn finds_the_notes() {
        let s = sing(&[(57.0, 0.5, 0.3), (60.0, 0.4, 0.0), (62.0, 0.4, 0.0), (62.0, 0.6, 0.2)]);
        let got: Vec<i64> = s.notes.iter().filter(|n| n.pitched).map(|n| n.orig.round() as i64).collect();
        assert_eq!(got, [57, 60, 62, 62], "{:?}", s.notes.iter().map(|n| (n.src, n.orig)).collect::<Vec<_>>());
        assert!((s.notes[0].src.0 - 0.2).abs() < 0.03 && (s.notes[0].src.1 - 0.7).abs() < 0.03);
        assert!((s.notes[1].src.0 - 1.0).abs() < 0.03 && s.notes[1].joined && !s.notes[0].joined);
        assert_eq!(s.phrases.len(), 2);
        assert!(s.notes.iter().all(|n| (n.orig - n.orig.round()).abs() < 0.15));
    }

    #[test]
    fn keeps_slides_and_bright_vowels() {
        let sr = 44100;
        let voice = |fall: f64, loud: fn(i32) -> f64| {
            let mut p = 0.0;
            let x = (0..sr * 6 / 10).map(|i| {
                let t = i as f64 / sr as f64;
                p += hz(66.0 - fall * (t - 0.2).clamp(0.0, 0.2) / 0.2) / sr as f64;
                (0.02 * (1..40).map(|h| (TAU * h as f64 * p).sin() * loud(h)).sum::<f64>()) as f32
            });
            Source::new(x.collect(), sr as u32).unwrap()
        };
        let share = |v: &[bool]| v[10..110].iter().filter(|b| **b).count();
        // speech falls an octave in 0.2 s; that is one or two notes, not a staircase
        let s = voice(12.0, |h| 1.0 / h as f64);
        assert_eq!(share(&s.melodic), 100);
        assert!(s.notes.len() <= 2 && s.notes.iter().all(|n| n.pitched), "{}", s.notes.len());
        // a bright vowel crosses zero as often as an s
        let s = voice(1.0, |h| if h > 20 { 1.0 } else { 0.1 });
        assert_eq!((share(&s.melodic), share(&s.sibilant)), (100, 0));
    }

    #[test]
    fn tracks_the_same_on_any_thread() {
        let run = || {
            let s = sing(&[(57.0, 0.5, 0.3), (60.0, 0.4, 0.0), (64.0, 0.5, 0.3), (55.0, 0.4, 0.2)]);
            (s.midi, s.voiced)
        };
        let want = run();
        let threads: Vec<_> = (0..24).map(|_| std::thread::spawn(run)).collect();
        let differ = threads.into_iter().map(|t| t.join().unwrap()).filter(|got| *got != want).count();
        assert_eq!(differ, 0, "of 24 runs");
    }

    #[test]
    fn copes_with_silence_and_noise() {
        assert!(Source::new(vec![0.0; 44100], 44100).unwrap().notes.is_empty());
        let mut r = 1u32;
        let noise = (0..44100)
            .map(|_| {
                r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                (r >> 16) as f32 / 65536.0 - 0.5
            })
            .collect();
        assert!(Source::new(noise, 44100).unwrap().notes.iter().all(|n| !n.pitched));
    }
}
