//! The vocal track as audio: pieces of the recording and silence, end to end. Delete, trim, copy and paste change this
//! list, never the recording. A note's `src` is a place on this track.
use crate::song::{MIN_LEN, Note, Song, TimeMap};
use crate::source::Source;
use serde::{Deserialize, Serialize};

const EPS: f64 = 1e-7;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Piece {
    /// Where it starts in the recording, in seconds; None is silence.
    pub from: Option<f64>,
    pub len: f64,
}

/// Copied notes with their audio. Their `out` counts from the start of the first one.
pub type Clip = Vec<(Note, Vec<Piece>)>;

pub fn length(tape: &[Piece]) -> f64 {
    tape.iter().map(|p| p.len).sum()
}

fn silence(len: f64) -> Vec<Piece> {
    if len > EPS { vec![Piece { from: None, len }] } else { vec![] }
}

/// The part of the tape between `a` and `b`.
fn slice(tape: &[Piece], a: f64, b: f64) -> Vec<Piece> {
    let (mut at, mut out) = (0.0, vec![]);
    for p in tape {
        let (x, y) = (a.max(at), b.min(at + p.len));
        if y - x > EPS {
            out.push(Piece { from: p.from.map(|f| f + x - at), len: y - x });
        }
        at += p.len;
    }
    out
}

/// Neighbouring pieces that continue each other become one, so every border left is a real cut.
fn tidy(v: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = vec![];
    for p in v {
        match out.last_mut() {
            Some(l) if match (l.from, p.from) {
                (None, None) => true,
                (Some(a), Some(b)) => (a + l.len - b).abs() < 1e-6,
                _ => false,
            } => l.len += p.len,
            _ => out.push(p),
        }
    }
    out
}

impl Song {
    /// The track in full; an untouched one is stored as an empty list. `dur` is the length of the recording.
    fn pieces(&self, dur: f64) -> Vec<Piece> {
        if self.tape.is_empty() { vec![Piece { from: Some(0.0), len: dur }] } else { self.tape.clone() }
    }

    pub fn tape_len(&self, dur: f64) -> f64 {
        if self.tape.is_empty() { dur } else { length(&self.tape) }
    }

    /// Replaces the track between `a` and `b`. Notes from `b` on move along with their audio.
    fn splice(&mut self, dur: f64, a: f64, b: f64, with: Vec<Piece>) {
        let all = self.pieces(dur);
        let delta = length(&with) - (b - a);
        let new = tidy([slice(&all, 0.0, a), with, slice(&all, b, length(&all))].concat());
        let whole = matches!(new[..], [Piece { from: Some(f), len }] if f.abs() < 1e-6 && (len - dur).abs() < 1e-6);
        self.tape = if whole { vec![] } else { new };
        if delta.abs() > EPS {
            for n in self.notes.iter_mut().filter(|n| n.src.0 >= b - 1e-6) {
                n.src = (n.src.0 + delta, n.src.1 + delta);
                n.onset += delta;
                n.home -= delta; // where it was sung does not move
            }
        }
    }

    /// Takes notes out: their audio becomes silence and everything else stays where it is. `sel` is rising.
    pub fn delete(&mut self, dur: f64, sel: &[usize]) {
        // from the back, so the indices stay true
        for run in sel.chunk_by(|a, b| a + 1 == *b).rev() {
            let (i, j) = (run[0], run[run.len() - 1]);
            let (a, b) = (self.notes[i].src.0, self.notes[j].src.1);
            self.splice(dur, a, b, silence(b - a));
            self.notes.drain(i..=j);
            if i > 0 {
                self.notes[i - 1].joined = false;
            }
        }
    }

    /// Moves one edge of note `i` to played time `t` without changing its speed: pulled in, the audio past the edge is
    /// gone; pushed out, the recording goes on again. Neighbours do not move.
    pub fn trim(&mut self, dur: f64, i: usize, right: bool, t: f64) {
        let n = self.notes[i].clone();
        let t = if right {
            let hi = self.notes.get(i + 1).map_or(f64::MAX, |m| m.out.0);
            t.clamp(n.out.0 + MIN_LEN, hi.max(n.out.0 + MIN_LEN))
        } else {
            let lo = if i > 0 { self.notes[i - 1].out.1 } else { 0.0 };
            t.clamp(lo.min(n.out.1 - MIN_LEN), n.out.1 - MIN_LEN)
        };
        let edge = if right { n.out.1 } else { n.out.0 };
        if (t - edge).abs() < EPS {
            return;
        }
        let speed = (n.src.1 - n.src.0) / n.len();
        let (src, out);
        if (t < edge) == right {
            let s = TimeMap::new(&self.notes, self.tape_len(dur)).src(t).clamp(n.src.0 + 1e-3, n.src.1 - 1e-3);
            let (a, b) = if right { (s, n.src.1) } else { (n.src.0, s) };
            self.splice(dur, a, b, silence(b - a));
            (src, out) = if right { ((n.src.0, s), (n.out.0, t)) } else { ((s, n.src.1), (t, n.out.1)) };
        } else {
            let at = if right { n.src.1 - 1e-4 } else { n.src.0 };
            let Some(&Piece { from: Some(f), .. }) = slice(&self.pieces(dur), at, at + 1e-4).first() else { return };
            let f = if right { f + 1e-4 } else { f };
            let d = ((t - edge).abs() * speed).min(if right { dur - f } else { f });
            if d <= EPS {
                return;
            }
            if right {
                // over the gap after the note; what does not fit there pushes the rest of the track along
                let gap = self.notes.get(i + 1).map_or(self.tape_len(dur), |m| m.src.0) - n.src.1;
                self.splice(dur, n.src.1, n.src.1 + d.min(gap.max(0.0)), vec![Piece { from: Some(f), len: d }]);
                (src, out) = ((n.src.0, n.src.1 + d), (n.out.0, n.out.1 + d / speed));
            } else {
                let gap = n.src.0 - if i > 0 { self.notes[i - 1].src.1 } else { 0.0 };
                let cut = d.min(gap.max(0.0));
                self.splice(dur, n.src.0 - cut, n.src.0, vec![Piece { from: Some(f - d), len: d }]);
                (src, out) = ((n.src.0 - cut, n.src.1 + d - cut), (n.out.0 - d / speed, n.out.1));
            }
        }
        // handles and vibrato stay on the moments they were on
        let shift = self.notes[i].onset - n.onset;
        let old = (n.src.0 + shift, n.out.0);
        let warp = n.warp();
        let new_handles = warp.iter().map(|h| {
            let s = old.0 + h.0 * (n.src.1 - n.src.0);
            let o = old.1 + h.1 * n.len();
            ((s - src.0) / (src.1 - src.0), (o - out.0) / (out.1 - out.0))
        });
        let inside = |v: f64| v > 1e-3 && v < 1.0 - 1e-3;
        let handles = new_handles.filter(|h| inside(h.0) && inside(h.1)).collect();
        let part = |f: f64| ((n.out.0 + f * n.len() - out.0) / (out.1 - out.0)).clamp(0.0, 1.0);
        let m = &mut self.notes[i];
        (m.handles, m.attack) = (handles, 0.0);
        (m.vibrato.from, m.vibrato.to) = (part(n.vibrato.from), part(n.vibrato.to));
        if m.vibrato.to <= m.vibrato.from {
            m.vibrato = Default::default();
        }
        (m.src, m.out) = (src, out);
        m.onset = m.onset.clamp(src.0, src.1);
        if right {
            m.joined = false;
        } else if i > 0 {
            self.notes[i - 1].joined = false;
        }
    }

    pub fn copy(&self, dur: f64, sel: &[usize]) -> Clip {
        let Some(&first) = sel.first() else { return vec![] };
        let (all, start) = (self.pieces(dur), self.notes[first].out.0);
        sel.iter()
            .map(|&i| {
                let mut n = self.notes[i].clone();
                n.out = (n.out.0 - start, n.out.1 - start);
                n.joined &= sel.contains(&(i + 1));
                let audio = slice(&all, n.src.0, n.src.1);
                (n, audio)
            })
            .collect()
    }

    /// Puts copied notes at played time `at`, over whatever was there, and returns their indices. `src` is the track
    /// as it sounds now.
    pub fn paste(&mut self, src: &Source, dur: f64, at: f64, clip: &Clip) -> Vec<usize> {
        let Some(last) = clip.last() else { return vec![] };
        let (at, width) = (at.max(0.0), last.0.out.1);
        let end = at + width;
        // make room: a note around the whole range is cut in two, the ones reaching in are trimmed, the rest go
        if let Some(i) = self.notes.iter().position(|n| n.out.0 < at && n.out.1 > end) {
            self.split(src, i, at);
        }
        for i in 0..self.notes.len() {
            let (a, b) = self.notes[i].out;
            if a < at && b > at && at - a >= MIN_LEN {
                self.trim(dur, i, true, at);
            } else if a < end && b > end && b - end >= MIN_LEN {
                self.trim(dur, i, false, end);
            }
        }
        let under: Vec<usize> = (0..self.notes.len()).filter(|&i| self.notes[i].out.0 < end - 1e-6 && self.notes[i].out.1 > at + 1e-6).collect();
        self.delete(dur, &under);

        // the track between the neighbours is laid out as it will play: what was there, the copies, what was there
        let k = self.notes.partition_point(|n| n.out.0 < at);
        let (from, before) = k.checked_sub(1).map_or((0.0, 0.0), |p| (self.notes[p].src.1, self.notes[p].out.1));
        let tape_end = self.tape_len(dur);
        let (to, after) = self.notes.get(k).map_or((tape_end, before + tape_end - from), |n| (n.src.0, n.out.0));
        let old = slice(&self.pieces(dur), from, to);
        let have = length(&old);
        let (lead, trail) = ((at - before).max(0.0), (after - end).max(0.0));
        let mut new = [slice(&old, 0.0, lead), silence(lead - have)].concat();
        let tail = slice(&old, (have - trail).max(lead.min(have)), have);
        let mut s = from + length(&new);
        let mut played = 0.0;
        let mut notes = vec![];
        for (n, audio) in clip {
            new.extend(silence(n.out.0 - played));
            s += (n.out.0 - played).max(0.0);
            new.extend(audio.iter().copied());
            let len = length(audio);
            let mut m = n.clone();
            (m.src, m.out, m.onset) = ((s, s + len), (at + n.out.0, at + n.out.1), s + n.onset - n.src.0);
            m.home = m.out.0 - s;
            notes.push(m);
            (s, played) = (s + len, n.out.1);
        }
        new.extend(silence(trail - length(&tail)));
        new.extend(tail);
        self.splice(dur, from, to, new);
        if k > 0 {
            self.notes[k - 1].joined = false;
        }
        let ids = (k..k + notes.len()).collect();
        self.notes.splice(k..k, notes);
        ids
    }

    /// Moves the whole vocal. Silence is added or taken at the start of the track, so nothing is stretched.
    pub fn slide(&mut self, dur: f64, dt: f64) {
        let Some(first) = self.notes.first() else { return };
        let dt = dt.max(-first.out.0.min(first.src.0));
        if dt >= 0.0 {
            self.splice(dur, 0.0, 0.0, silence(dt));
        } else {
            self.splice(dur, 0.0, -dt, vec![]);
        }
        self.notes.iter_mut().for_each(|n| n.out = (n.out.0 + dt, n.out.1 + dt));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Renderer;
    use crate::source::tests::sing;

    fn setup() -> (Source, Song, f64) {
        let s = sing(&[(57.0, 0.5, 0.3), (60.0, 0.5, 0.0), (64.0, 0.5, 0.3), (55.0, 0.4, 0.2)]);
        let song = Song::new(s.notes.clone());
        let dur = s.duration();
        (s, song, dur)
    }
    /// The track and what it sounds like.
    fn play(s: &Source, song: &Song) -> (Source, Vec<f32>) {
        assert!(song.fits(s), "{:?}", song.notes.iter().map(|n| (n.src, n.out)).collect::<Vec<_>>());
        let track = s.assemble(&song.tape, &song.notes);
        let audio = Renderer::default().render(&track, song).audio;
        (track, audio)
    }
    fn rms(y: &[f32], a: f64, b: f64) -> f64 {
        let part = &y[(a * 44100.0) as usize..(b * 44100.0) as usize];
        (part.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / part.len() as f64).sqrt()
    }
    fn middle(y: &[f32], n: &Note) -> f64 {
        rms(y, n.out.0 + n.len() * 0.25, n.out.1 - n.len() * 0.25)
    }

    #[test]
    fn delete_silences_only_that_note() {
        let (s, mut song, dur) = setup();
        let gone = song.notes[1].out;
        song.delete(dur, &[1]);
        assert_eq!(song.notes.len(), 3);
        let (_, y) = play(&s, &song);
        assert_eq!(y.len(), s.x.len());
        assert_eq!(rms(&y, gone.0 + 0.01, gone.1 - 0.01), 0.0);
        let n = &song.notes[1];
        let (a, b) = ((n.out.0 * 44100.0) as usize + 500, (n.out.1 * 44100.0) as usize - 500);
        assert!(y[a..b] == s.x[a..b]);
    }

    #[test]
    fn trim_cuts_without_stretching_and_can_be_pulled_back() {
        let (s, mut song, dur) = setup();
        let full = song.notes[0].clone();
        song.trim(dur, 0, true, full.out.1 - 0.2);
        song.trim(dur, 0, false, full.out.0 + 0.1);
        let n = &song.notes[0];
        assert!((n.len() - (full.len() - 0.3)).abs() < 1e-6 && (n.src.1 - n.src.0 - n.len()).abs() < 1e-6);
        let (_, y) = play(&s, &song);
        assert_eq!(rms(&y, full.out.0, full.out.0 + 0.09), 0.0);
        assert_eq!(rms(&y, full.out.1 - 0.19, full.out.1), 0.0);
        song.trim(dur, 0, true, full.out.1);
        song.trim(dur, 0, false, full.out.0);
        assert!(song.tape.is_empty(), "{:?}", song.tape);
        assert!((song.notes[0].out.0 - full.out.0).abs() < 1e-6 && (song.notes[0].out.1 - full.out.1).abs() < 1e-6);
    }

    #[test]
    fn trim_outward_pushes_the_track_when_the_gap_is_used_up() {
        let (s, mut song, dur) = setup();
        // note 1 and 2 touch in the recording; open a pause between them, then lengthen note 1 into it
        song.notes[1].joined = false;
        song.move_time(&[2, 3], 0.4);
        let next = song.notes[2].clone();
        song.trim(dur, 1, true, song.notes[1].out.1 + 0.3);
        assert!((song.tape_len(dur) - dur - 0.3).abs() < 1e-6);
        assert_eq!(song.notes[2].out, next.out);
        assert!((song.notes[2].src.0 - next.src.0 - 0.3).abs() < 1e-6);
        let (_, y) = play(&s, &song);
        assert!(middle(&y, &song.notes[2]) > 0.05);
    }

    #[test]
    fn paste_puts_the_audio_where_asked_and_keeps_the_rest() {
        let (s, mut song, dur) = setup();
        song.notes[0].pitch += 2.0;
        let clip = song.copy(dur, &[0]);
        let others: Vec<_> = song.notes.iter().map(|n| n.out).collect();
        let at = song.notes[3].out.1 + 0.5;
        let (track, _) = play(&s, &song);
        assert_eq!(song.paste(&track, dur, at, &clip), [4]);
        let (_, y) = play(&s, &song);
        assert!((song.notes[4].out.0 - at).abs() < 1e-9);
        assert!((middle(&y, &song.notes[4]) / middle(&y, &song.notes[0]) - 1.0).abs() < 0.05);
        assert!(rms(&y, at - 0.2, at - 0.01) < 1e-6);
        assert!(others.iter().zip(&song.notes).all(|(a, n)| *a == n.out));
        // twice in a row, and the copy counts as sung where it was put
        let (track, _) = play(&s, &song);
        let end = song.notes[4].out.1;
        assert_eq!(song.paste(&track, dur, end, &clip), [5]);
        assert!((song.notes[5].src.0 + song.notes[5].home - end).abs() < 1e-9);
        play(&s, &song);
    }

    #[test]
    fn paste_over_notes_trims_or_splits_them() {
        let (s, mut song, dur) = setup();
        song.trim(dur, 3, true, song.notes[3].out.0 + 0.1);
        let clip = song.copy(dur, &[3]);
        // inside note 0: it is cut in two around the copy
        let host = song.notes[0].out;
        let at = host.0 + 0.2;
        let (track, _) = play(&s, &song);
        assert_eq!(song.paste(&track, dur, at, &clip), [1]);
        assert_eq!(song.notes.len(), 6);
        assert!((song.notes[0].out.1 - at).abs() < 1e-6 && (song.notes[2].out.0 - at - 0.1).abs() < 1e-6);
        assert!((song.notes[2].out.1 - host.1).abs() < 1e-6);
        let (_, y) = play(&s, &song);
        assert!((song.notes[1].pitch - 55.0).abs() < 0.2 && middle(&y, &song.notes[1]) > 0.05);
    }

    #[test]
    fn sliding_the_whole_vocal_adds_silence() {
        let (s, mut song, dur) = setup();
        let before = song.notes[0].clone();
        song.slide(dur, 3.0);
        assert!((song.tape_len(dur) - dur - 3.0).abs() < 1e-6);
        assert!((song.notes[0].out.0 - before.out.0 - 3.0).abs() < 1e-9);
        let (_, y) = play(&s, &song);
        assert!(y.len() == s.x.len() + 3 * 44100 && y[3 * 44100 + 100..] == s.x[100..]);
        song.slide(dur, -9.0);
        assert!(song.notes[0].out.0.abs() < 1e-9);
    }
}
