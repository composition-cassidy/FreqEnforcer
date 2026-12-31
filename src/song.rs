//! The edit: notes with all their settings, the tempo grid and the scale, plus every operation on them.
use crate::dsp::effects::HARMONICS;
use crate::dsp::world::FRAME;
use crate::dsp::{interp, lerp, smooth};
use crate::source::Source;
use crate::tape::Piece;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::f64::consts::TAU;

/// Shortest note in seconds.
pub const MIN_LEN: f64 = 0.02;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Vibrato {
    /// Cents either side; 0 = off.
    pub depth: f64,
    /// Hz.
    pub rate: f64,
    /// The stretch of the note it covers, as fractions of its length.
    pub from: f64,
    pub to: f64,
}

impl Default for Vibrato {
    fn default() -> Self {
        Vibrato { depth: 0.0, rate: 5.5, from: 0.3, to: 1.0 }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Note {
    /// Where the note is in the recording, in seconds.
    pub src: (f64, f64),
    /// Where it plays, in seconds.
    pub out: (f64, f64),
    /// Start of the vowel in the recording, in seconds.
    pub onset: f64,
    /// False for breaths and loose consonants.
    pub pitched: bool,
    /// No cut to the next note: their shared edge moves as one.
    pub joined: bool,
    /// Detected pitch centre (MIDI).
    pub orig: f64,
    /// Edited pitch centre (MIDI).
    pub pitch: f64,
    /// Scale of the fast pitch movement (1 = as sung, 0 = none).
    pub modulation: f64,
    /// Scale of the slow pitch movement.
    pub drift: f64,
    pub vibrato: Vibrato,
    /// Length of the glide into the next note in ms.
    pub transition: f64,
    /// Semitones.
    pub formant: f64,
    pub gain_db: f64,
    /// ms.
    pub fade_in: f64,
    pub fade_out: f64,
    pub sibilant_db: f64,
    pub mute: bool,
    /// -1 slower .. 1 faster.
    pub attack: f64,
    /// Time handles: (fraction of the source span, fraction of the played span), rising.
    pub handles: Vec<(f64, f64)>,
    /// Percent.
    pub breath: f64,
    pub clean: f64,
    pub low_cut: f64,
    pub rollback: f64,
    /// Harmonic limiter: dB below each harmonic's own peak, 0 = off.
    pub ceilings: [f64; HARMONICS],
    /// `src.0 + home` is when it was sung (or pasted); `src` itself moves as the track is cut up.
    #[serde(default)]
    pub home: f64,
}

/// A backing track under the vocal.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Bgm {
    pub path: std::path::PathBuf,
    /// When the start of the file plays, in seconds; before 0 its beginning is left out.
    pub start: f64,
    /// The part of the file that plays, in seconds.
    pub trim: (f64, f64),
    pub gain_db: f64,
    pub mute: bool,
}

impl Bgm {
    /// When the last of it has played.
    pub fn end(&self) -> f64 {
        self.start + self.trim.1
    }
}

impl Note {
    pub fn new(src: (f64, f64), onset: f64, pitch: f64, pitched: bool, joined: bool) -> Note {
        Note {
            src,
            out: src,
            onset,
            pitched,
            joined,
            orig: pitch,
            pitch,
            modulation: 1.0,
            drift: 1.0,
            vibrato: Vibrato::default(),
            transition: 50.0,
            formant: 0.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            sibilant_db: 0.0,
            mute: false,
            attack: 0.0,
            handles: vec![],
            breath: 0.0,
            clean: 0.0,
            low_cut: 0.0,
            rollback: 0.0,
            ceilings: [0.0; HARMONICS],
            home: 0.0,
        }
    }

    pub fn len(&self) -> f64 {
        self.out.1 - self.out.0
    }

    /// Back to how it was sung, where it was sung.
    pub fn reset(&mut self) {
        *self = self.sung();
    }

    fn sung(&self) -> Note {
        Note { home: self.home, ..Note::new(self.src, self.onset, self.orig, self.pitched, self.joined) }
    }

    /// Whether anything about it differs from how it was sung.
    pub fn edited(&self) -> bool {
        *self != self.sung()
    }

    /// Time handles including the one the attack setting stands for.
    pub(crate) fn warp(&self) -> Vec<(f64, f64)> {
        let mut w = self.handles.clone();
        let head = (0.08 / (self.src.1 - self.src.0)).min(0.3);
        let moved = (head * 2f64.powf(-self.attack)).min(0.7);
        if self.attack != 0.0 && w.first().is_none_or(|h| h.0 > head && h.1 > moved) {
            w.insert(0, (head, moved));
        }
        w
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum PitchEngine {
    Lockstep,
    Turnstile,
    World,
    Psola,
    Ratchet,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub enum StretchEngine {
    Lockstep,
    Turnstile,
    MonoPlus,
    SpeechPlus,
    Rubberband,
}

/// Scales as semitones above the root.
pub const SCALES: [(&str, &[i64]); 9] = [
    ("Chromatic", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
    ("Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("Minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("Phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("Major pentatonic", &[0, 2, 4, 7, 9]),
    ("Minor pentatonic", &[0, 3, 5, 7, 10]),
];
pub const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn note_name(midi: f64) -> String {
    let m = midi.round() as i64;
    format!("{}{}", NAMES[m.rem_euclid(12) as usize], m.div_euclid(12) - 1)
}

/// Reads "C4", "f#3", "Bb2", "C4 +20", "A4-15" (cents) or a MIDI number.
pub fn parse_note(s: &str) -> Option<f64> {
    let s = s.trim().replace('\u{2212}', "-");
    if let Ok(v) = s.parse::<f64>() {
        return (0.0..=127.0).contains(&v).then_some(v);
    }
    let mut c = s.chars();
    let base = [9, 11, 0, 2, 4, 5, 7][(c.next()?.to_ascii_lowercase() as usize).checked_sub('a' as usize).filter(|&i| i < 7)?];
    let rest = c.as_str();
    let (accidental, rest) = match rest.chars().next()? {
        '#' => (1, &rest[1..]),
        'b' | 'B' => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let split = rest.char_indices().skip(1).find(|(_, c)| !c.is_ascii_digit()).map_or(rest.len(), |(i, _)| i);
    let octave: i64 = rest[..split].parse().ok()?;
    let cents = rest[split..].trim().trim_end_matches("ct").replace(' ', "");
    let cents: f64 = if cents.is_empty() { 0.0 } else { cents.parse().ok()? };
    let m = (octave.checked_add(1)?.checked_mul(12)? + base + accidental) as f64 + cents / 100.0;
    (0.0..=127.0).contains(&m).then_some(m)
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Song {
    pub notes: Vec<Note>,
    pub bpm: f64,
    pub beats_per_bar: u32,
    /// Where bar 1 starts, in seconds.
    pub grid_start: f64,
    /// Grid step in beats.
    pub grid: f64,
    pub root: usize,
    pub scale: usize,
    pub pitch_engine: PitchEngine,
    pub stretch_engine: StretchEngine,
    /// How fast Ratchet pulls to the edited pitch: 100 at once, 0 over about 100 ms.
    #[serde(default = "hardest")]
    pub hardness: f64,
    /// The vocal track after cutting and pasting; empty is the recording as it is.
    #[serde(default)]
    pub tape: Vec<Piece>,
    #[serde(default)]
    pub bgm: Option<Bgm>,
}

fn hardest() -> f64 {
    100.0
}

impl Song {
    pub fn new(notes: Vec<Note>) -> Song {
        Song {
            notes,
            bpm: 120.0,
            beats_per_bar: 4,
            grid_start: 0.0,
            grid: 0.25,
            root: 0,
            scale: 0,
            pitch_engine: PitchEngine::Lockstep,
            stretch_engine: StretchEngine::Lockstep,
            hardness: hardest(),
            tape: vec![],
            bgm: None,
        }
    }

    /// Checks a song read from disk against its recording.
    pub fn fits(&self, src: &Source) -> bool {
        let ordered = |v: &[(f64, f64)]| v.iter().all(|s| s.0.is_finite() && s.1 > s.0 && s.0 >= 0.0) && v.windows(2).all(|w| w[0].1 <= w[1].0 + 1e-6);
        let spans = |f: fn(&Note) -> (f64, f64)| self.notes.iter().map(f).collect::<Vec<_>>();
        let dur = src.duration();
        let tape = self.tape_len(dur);
        let piece = |p: &Piece| p.len > 0.0 && p.from.is_none_or(|f| f >= -0.01 && f + p.len <= dur + 0.01);
        let bgm = |b: &Bgm| b.start.abs() < 3600.0 && b.gain_db.is_finite() && b.trim.0 >= 0.0 && b.trim.1 > b.trim.0 && b.trim.1 < 3600.0;
        ordered(&spans(|n| n.src))
            && tape < 3600.0
            && self.tape.iter().all(piece)
            && self.bgm.as_ref().is_none_or(bgm)
            && self.notes.iter().all(|n| n.home.is_finite())
            && ordered(&spans(|n| n.out))
            && self.notes.last().is_none_or(|n| n.src.1 <= tape + 0.01 && n.out.1 < 3600.0)
            && self.notes.iter().all(|n| (0.0..=127.0).contains(&n.pitch))
            && (20.0..=400.0).contains(&self.bpm)
            && self.beats_per_bar > 0
            && self.grid > 0.0
            && self.scale < SCALES.len()
            && (0.0..=100.0).contains(&self.hardness)
            && self.root < 12
    }

    pub fn beat(&self) -> f64 {
        60.0 / self.bpm
    }

    /// Nearest grid line in seconds.
    pub fn snap_time(&self, t: f64) -> f64 {
        let step = self.beat() * self.grid;
        self.grid_start + ((t - self.grid_start) / step).round() * step
    }

    pub fn in_scale(&self, midi: i64) -> bool {
        SCALES[self.scale].1.contains(&(midi - self.root as i64).rem_euclid(12))
    }

    /// Nearest note of the scale.
    pub fn snap_pitch(&self, midi: f64) -> f64 {
        let near = midi.round() as i64;
        let hit = (near - 6..=near + 6).filter(|&m| self.in_scale(m));
        hit.map(|m| m as f64).min_by(|a, b| (a - midi).abs().total_cmp(&(b - midi).abs())).unwrap_or(midi)
    }

    /// Breaths and tails take on the pitch shift of the note they are joined to, so an edited note does not end in its
    /// old pitch.
    pub fn carry_tails(&mut self) {
        for i in 1..self.notes.len() {
            if !self.notes[i].pitched && self.notes[i - 1].joined {
                let shift = self.notes[i - 1].pitch - self.notes[i - 1].orig;
                self.notes[i].pitch = (self.notes[i].orig + shift).clamp(0.0, 127.0);
            }
        }
    }

    /// Moves notes in time as a block. Joined neighbours stretch to follow, others stop the move.
    pub fn move_time(&mut self, sel: &[usize], dt: f64) {
        let has = |i: usize| sel.contains(&i);
        let (mut lo, mut hi) = (f64::MIN, f64::MAX);
        for &i in sel {
            lo = lo.max(self.room(i, has).0 - self.notes[i].out.0);
            hi = hi.min(self.room(i, has).1 - self.notes[i].out.1);
        }
        let dt = dt.clamp(lo.min(0.0), hi.max(0.0));
        for &i in sel {
            let n = &mut self.notes[i];
            n.out = (n.out.0 + dt, n.out.1 + dt);
        }
        self.follow(sel);
    }

    /// Moves one edge of a note.
    pub fn move_edge(&mut self, i: usize, right: bool, dt: f64) {
        let (lo, hi) = self.room(i, |j| j == i);
        let n = &mut self.notes[i];
        if right {
            n.out.1 = (n.out.1 + dt).clamp(n.out.0 + MIN_LEN, hi.max(n.out.0 + MIN_LEN));
        } else {
            n.out.0 = (n.out.0 + dt).clamp(lo.min(n.out.1 - MIN_LEN), n.out.1 - MIN_LEN);
        }
        self.follow(&[i]);
    }

    /// Earliest start and latest end note `i` may take, given which notes move along with it.
    fn room(&self, i: usize, moves: impl Fn(usize) -> bool) -> (f64, f64) {
        let lo = match i.checked_sub(1) {
            None => 0.0,
            Some(p) if moves(p) => f64::MIN,
            Some(p) if self.notes[p].joined => self.notes[p].out.0 + MIN_LEN,
            Some(p) => self.notes[p].out.1,
        };
        let hi = match self.notes.get(i + 1) {
            None => f64::MAX,
            Some(_) if moves(i + 1) => f64::MAX,
            Some(n) if self.notes[i].joined => n.out.1 - MIN_LEN,
            Some(n) => n.out.0,
        };
        (lo, hi)
    }

    /// Pulls the edges of joined neighbours along after `moved` notes changed.
    fn follow(&mut self, moved: &[usize]) {
        for &i in moved {
            let (a, b) = self.notes[i].out;
            if i > 0 && self.notes[i - 1].joined && !moved.contains(&(i - 1)) {
                self.notes[i - 1].out.1 = a;
            }
            if self.notes[i].joined && !moved.contains(&(i + 1)) {
                self.notes[i + 1].out.0 = b;
            }
        }
    }

    /// Cuts a note at played time `t`. The sound does not change. Returns whether there was room for the cut.
    pub fn split(&mut self, src: &Source, i: usize, t: f64) -> bool {
        let n = self.notes[i].clone();
        let s = TimeMap::new(&self.notes, src.duration()).src(t);
        if t - n.out.0 < MIN_LEN || n.out.1 - t < MIN_LEN || s - n.src.0 < MIN_LEN || n.src.1 - s < MIN_LEN {
            return false;
        }
        let (fs, fo) = ((s - n.src.0) / (n.src.1 - n.src.0), (t - n.out.0) / n.len());
        let handles = n.warp();
        let (mut a, mut b) = (n.clone(), n.clone());
        a.src.1 = s;
        a.out.1 = t;
        a.joined = true;
        a.fade_out = 0.0;
        a.handles = handles.iter().filter(|h| h.0 < fs && h.1 < fo).map(|h| (h.0 / fs, h.1 / fo)).collect();
        b.src.0 = s;
        b.out.0 = t;
        b.fade_in = 0.0;
        b.handles = handles.iter().filter(|h| h.0 > fs && h.1 > fo).map(|h| ((h.0 - fs) / (1.0 - fs), (h.1 - fo) / (1.0 - fo))).collect();
        (a.attack, b.attack) = (0.0, 0.0); // already part of the handles
        a.vibrato.from = (n.vibrato.from / fo).min(1.0);
        a.vibrato.to = (n.vibrato.to / fo).min(1.0);
        b.vibrato.from = ((n.vibrato.from - fo) / (1.0 - fo)).max(0.0);
        b.vibrato.to = ((n.vibrato.to - fo) / (1.0 - fo)).max(0.0);
        for part in [&mut a, &mut b] {
            let centre = if n.pitched { src.centre(part.src) } else { None };
            part.orig = centre.unwrap_or(n.orig);
            // with the sung movement scaled, the new centre has to move by as much as that movement still contributes
            part.pitch = (n.pitch + (part.orig - n.orig) * n.drift).clamp(0.0, 127.0);
            part.onset = src.onset(part.src);
            if part.vibrato.to <= part.vibrato.from {
                part.vibrato = Vibrato::default();
            }
        }
        self.notes.splice(i..=i, [a, b]);
        true
    }

    /// Joins note `i` with the one after it, if they touch in the recording.
    pub fn merge(&mut self, src: &Source, i: usize) -> bool {
        let Some(b) = self.notes.get(i + 1).cloned() else { return false };
        let a = &mut self.notes[i];
        if b.src.0 - a.src.1 > 1e-6 || b.out.0 - a.out.1 > 1e-6 {
            return false;
        }
        let (src_len, out_len) = (b.src.1 - a.src.0, b.out.1 - a.out.0);
        let place = |n: &Note, first: (f64, f64)| -> Vec<(f64, f64)> {
            let (ls, lo) = (n.src.1 - n.src.0, n.len());
            n.warp().iter().map(|h| ((first.0 + h.0 * ls) / src_len, (first.1 + h.1 * lo) / out_len)).collect()
        };
        let seam = (a.src.1 - a.src.0, a.len());
        let mut handles = place(a, (0.0, 0.0));
        if (seam.0 / src_len - seam.1 / out_len).abs() > 1e-6 {
            handles.push((seam.0 / src_len, seam.1 / out_len)); // the halves ran at different speeds
        }
        handles.extend(place(&b, seam));
        let shift = if a.pitched { a.pitch - a.orig } else { b.pitch - b.orig };
        a.attack = 0.0;
        a.handles = handles;
        a.src.1 = b.src.1;
        a.out.1 = b.out.1;
        a.joined = b.joined;
        a.fade_out = b.fade_out;
        a.transition = b.transition;
        a.pitched |= b.pitched;
        a.orig = src.centre(a.src).unwrap_or(a.orig);
        a.pitch = a.orig + shift;
        a.onset = src.onset(a.src);
        self.notes.remove(i + 1);
        true
    }

    /// Pulls pitch centres to the scale by `centre` (0..1).
    pub fn correct_pitch(&mut self, sel: &[usize], centre: f64) {
        for &i in sel {
            if self.notes[i].pitched {
                let p = self.notes[i].pitch;
                self.notes[i].pitch = p + (self.snap_pitch(p) - p) * centre;
            }
        }
    }

    /// The major or minor key that fits the notes best: how long each pitch class is sung, correlated with the
    /// Krumhansl-Kessler key profiles. None without pitched notes.
    pub fn find_key(&self) -> Option<(usize, usize)> {
        const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
        const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
        let mut sung = [0.0; 12];
        for n in self.notes.iter().filter(|n| n.pitched && !n.mute) {
            sung[(n.pitch.round() as i64).rem_euclid(12) as usize] += n.len();
        }
        if sung.iter().all(|v| *v == 0.0) {
            return None;
        }
        let centred = |v: &[f64; 12]| v.map(|x| x - v.iter().sum::<f64>() / 12.0);
        let fit = |root: usize, profile: &[f64; 12]| {
            let (a, b) = (centred(&sung), centred(profile));
            let dot = (0..12).map(|i| a[(i + root) % 12] * b[i]).sum::<f64>();
            dot / b.iter().map(|v| v * v).sum::<f64>().sqrt()
        };
        let keys = (0..12).flat_map(|root| [(fit(root, &MAJOR), (root, 1)), (fit(root, &MINOR), (root, 2))]);
        keys.max_by(|a, b| a.0.total_cmp(&b.0)).map(|k| k.1)
    }

    /// Moves notes so their vowels start on the grid, by `strength` (0..1). Notes keep their order and length;
    /// joined notes stretch to stay together.
    pub fn quantise(&mut self, sel: &[usize], strength: f64, duration: f64) {
        let map = TimeMap::new(&self.notes, duration);
        let mut start: Vec<f64> = self.notes.iter().map(|n| n.out.0).collect();
        for &i in sel {
            let beat = map.out(self.notes[i].onset);
            start[i] = (start[i] + (self.snap_time(beat) - beat) * strength).max(0.0);
        }
        for i in 1..start.len() {
            start[i] = start[i].max(start[i - 1] + MIN_LEN);
        }
        for i in 0..start.len() {
            let len = self.notes[i].len();
            let next = start.get(i + 1).copied().unwrap_or(f64::MAX);
            let end = if self.notes[i].joined { next } else { (start[i] + len).min(next) };
            self.notes[i].out = (start[i], end);
        }
    }
}

/// Rising, piecewise linear link between played time and recording time, in seconds.
pub struct TimeMap {
    /// (played, recorded)
    pub points: Vec<(f64, f64)>,
    swapped: Vec<(f64, f64)>,
}

impl TimeMap {
    pub fn new(notes: &[Note], duration: f64) -> TimeMap {
        let mut points = vec![(0.0, 0.0)];
        let mut add = |o: f64, s: f64| {
            let last = points[points.len() - 1];
            if o > last.0 + 1e-7 || s > last.1 + 1e-7 {
                points.push((o.max(last.0 + 1e-9), s.max(last.1 + 1e-9)));
            }
        };
        for n in notes {
            add(n.out.0, n.src.0);
            for h in n.warp() {
                add(n.out.0 + h.1 * n.len(), n.src.0 + h.0 * (n.src.1 - n.src.0));
            }
            add(n.out.1, n.src.1);
        }
        let last = notes.last().map_or((0.0, 0.0), |n| (n.out.1, n.src.1));
        add(last.0 + (duration - last.1).max(0.0), duration);
        TimeMap { swapped: points.iter().map(|p| (p.1, p.0)).collect(), points }
    }

    pub fn src(&self, out: f64) -> f64 {
        interp(&self.points, out)
    }

    pub fn out(&self, src: f64) -> f64 {
        interp(&self.swapped, src)
    }

    pub fn end(&self) -> f64 {
        self.points[self.points.len() - 1].0
    }
}

/// The edited pitch over time.
pub struct Contour<'a> {
    /// Sung pitch per frame.
    sung: Cow<'a, [f64]>,
    notes: &'a [Note],
    /// Slow pitch movement of each note around its centre, per frame from the note's start.
    slow: Vec<Vec<f64>>,
}

impl<'a> Contour<'a> {
    pub fn new(src: &'a Source, notes: &'a [Note]) -> Contour<'a> {
        Contour::over(Cow::Borrowed(&src.midi), notes)
    }

    /// The edit measured against another reading of the sung pitch.
    pub fn over(sung: Cow<'a, [f64]>, notes: &'a [Note]) -> Contour<'a> {
        let slow = notes
            .iter()
            .map(|n| {
                if !n.pitched {
                    return vec![0.0];
                }
                let last = sung.len() - 1;
                let (a, b) = (((n.src.0 / FRAME) as usize).min(last), ((n.src.1 / FRAME).ceil() as usize).min(last));
                // two 180 ms averages, one vibrato cycle each, leave only what is slower than vibrato
                let v: Vec<f64> = sung[a..=b].iter().map(|m| m - n.orig).collect();
                smooth(&smooth(&v, 37), 37)
            })
            .collect();
        Contour { sung, notes, slow }
    }

    fn sung(&self, s: f64) -> f64 {
        lerp(&self.sung, s / FRAME)
    }

    /// Semitones from the sung pitch to the edited one.
    pub fn shift(&self, t: f64, s: f64) -> f64 {
        self.midi(t, s) - self.sung(s)
    }

    /// Pitch note `i` asks for at played time `t`, where the recording is at `s`.
    fn target(&self, i: usize, t: f64, s: f64) -> f64 {
        let (n, sung) = (&self.notes[i], self.sung(s));
        if !n.pitched {
            return sung + n.pitch - n.orig;
        }
        let slow = lerp(&self.slow[i], s / FRAME - (n.src.0 / FRAME).floor());
        let v = &n.vibrato;
        let (a, b) = (n.out.0 + v.from * n.len(), n.out.0 + v.to * n.len());
        let wave = if v.depth != 0.0 && t > a && t < b {
            let fade = (0.12f64).min(0.25 * (b - a));
            v.depth / 100.0 * (TAU * v.rate * (t - a)).sin() * ((t - a) / fade).min((b - t) / fade).min(1.0)
        } else {
            0.0
        };
        n.pitch + slow * n.drift + (sung - n.orig - slow) * n.modulation + wave
    }

    /// Edited pitch (MIDI) at played time `t`, where the recording is at `s`.
    pub fn midi(&self, t: f64, s: f64) -> f64 {
        if self.notes.is_empty() {
            return self.sung(s);
        }
        let i = self.notes.partition_point(|n| n.out.0 <= t).saturating_sub(1);
        let blend = |a: usize| {
            let (l, r) = (&self.notes[a], self.notes.get(a + 1)?);
            let mid = (l.out.1 + r.out.0) / 2.0;
            let glide = if r.out.0 - l.out.1 < 1e-6 { l.transition } else { 0.0 }; // nothing to glide through in a pause
            let half = (glide / 2000.0).min(l.len() / 2.0).min(r.len() / 2.0).max(1e-4);
            let w = ((t - mid + half) / (2.0 * half)).clamp(0.0, 1.0);
            let w = w * w * (3.0 - 2.0 * w);
            Some((w, a))
        };
        // inside note i, or in the gap behind it: the edge before it or the one after it may be near
        let (w, a) = match (i > 0).then(|| blend(i - 1)).flatten() {
            Some((w, a)) if w < 1.0 => (w, a),
            _ => blend(i).unwrap_or((0.0, i)),
        };
        match w {
            w if w <= 0.0 => self.target(a, t, s),
            w if w >= 1.0 => self.target(a + 1, t, s),
            w => self.target(a, t, s) * (1.0 - w) + self.target(a + 1, t, s) * w,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::tests::sing;

    fn song() -> (Source, Song) {
        let s = sing(&[(57.0, 0.5, 0.3), (60.0, 0.4, 0.0), (64.0, 0.5, 0.3), (55.0, 0.4, 0.2)]);
        let song = Song::new(s.notes.clone());
        assert_eq!(song.notes.len(), 4);
        (s, song)
    }
    fn curve(s: &Source, song: &Song) -> Vec<f64> {
        let (c, m) = (Contour::new(s, &song.notes), TimeMap::new(&song.notes, s.duration()));
        (0..(m.end() / FRAME) as usize).map(|i| c.midi(i as f64 * FRAME, m.src(i as f64 * FRAME))).collect()
    }

    #[test]
    fn unedited_contour_is_the_sung_one() {
        let (s, song) = song();
        assert!(curve(&s, &song).iter().zip(&s.midi).all(|(a, b)| (a - b).abs() < 1e-3));
    }

    #[test]
    fn pitch_tools_do_what_they_say() {
        let (s, mut song) = song();
        let n = &mut song.notes[2];
        (n.pitch, n.modulation, n.drift) = (66.0, 0.0, 0.0);
        let mid = ((n.out.0 + n.out.1) / 2.0 / FRAME) as usize;
        let flat = curve(&s, &song);
        assert!((mid - 30..mid + 30).all(|i| (flat[i] - 66.0).abs() < 1e-6));
        song.notes[2].vibrato = Vibrato { depth: 100.0, rate: 5.0, from: 0.0, to: 1.0 };
        let v = curve(&s, &song);
        let top = v[mid - 30..mid + 30].iter().copied().fold(0.0, f64::max);
        assert!((top - 67.0).abs() < 0.05, "{top}");
        // the glide from 60 to 66 takes several frames
        assert!(flat[(s.notes[1].src.0 / FRAME) as usize + 5..mid].windows(2).all(|w| (w[1] - w[0]).abs() < 2.5));
    }

    #[test]
    fn joined_neighbours_stretch_and_others_block() {
        let (s, mut song) = song();
        let before = song.notes.clone();
        song.move_time(&[1], 0.1);
        assert!((song.notes[1].out.0 - before[1].out.0 - 0.1).abs() < 1e-9);
        assert_eq!(song.notes[1].out.1, song.notes[2].out.0);
        assert_eq!(song.notes[2].out.1, before[2].out.1);
        song.move_time(&[1], -5.0);
        assert_eq!(song.notes[1].out.0, song.notes[0].out.1);
        song.move_edge(3, false, -9.0);
        assert_eq!(song.notes[3].out.0, song.notes[2].out.1);
        assert!(song.fits(&s));
    }

    #[test]
    fn quantise_puts_vowels_on_the_beat() {
        let (s, mut song) = song();
        song.bpm = 137.0;
        song.grid = 0.5;
        song.quantise(&[0, 1, 2, 3], 1.0, s.duration());
        let map = TimeMap::new(&song.notes, s.duration());
        for n in &song.notes {
            let t = map.out(n.onset);
            assert!((t - song.snap_time(t)).abs() < 1e-6, "{t}");
        }
        assert!(song.fits(&s));
    }

    #[test]
    fn split_and_merge_keep_the_sound() {
        let (s, mut song) = song();
        song.notes[2].attack = 0.5;
        song.move_edge(2, true, 0.2);
        let (before, map) = (curve(&s, &song), TimeMap::new(&song.notes, s.duration()));
        let t = song.notes[2].out.0 + 0.3;
        assert!(song.split(&s, 2, t) && song.notes.len() == 5);
        let same = |song: &Song| {
            let m = TimeMap::new(&song.notes, s.duration());
            (0..200).all(|i| (m.src(i as f64 * 0.013) - map.src(i as f64 * 0.013)).abs() < 1e-6)
                && curve(&s, song).iter().zip(&before).all(|(a, b)| (a - b).abs() < 0.02)
        };
        assert!(same(&song));
        assert!(song.merge(&s, 2) && song.notes.len() == 4 && same(&song));
    }

    #[test]
    fn finds_the_key() {
        let key = |tune: &[(f64, f64)]| {
            let mut t = 0.0;
            let notes = tune.iter().map(|&(m, len)| {
                t += len;
                Note::new((t - len, t), t - len, m, true, false)
            });
            Song::new(notes.collect()).find_key()
        };
        let major = [(62.1, 1.0), (64.0, 0.5), (66.0, 0.7), (67.0, 0.4), (69.0, 0.8), (71.0, 0.3), (73.0, 0.3), (74.0, 1.0)];
        assert_eq!(key(&major), Some((2, 1)));
        let minor = [(57.0, 1.0), (59.0, 0.3), (60.0, 0.8), (62.0, 0.4), (64.0, 0.8), (65.0, 0.4), (67.0, 0.3), (69.0, 1.0)];
        assert_eq!(key(&minor), Some((9, 2)));
        assert_eq!(key(&[]), None);
    }

    #[test]
    fn tails_follow_their_note() {
        let (_, mut song) = song();
        song.notes[2].pitched = false;
        song.notes[1].pitch += 3.0;
        song.carry_tails();
        assert_eq!(song.notes[2].pitch, song.notes[2].orig + 3.0);
        assert_eq!(song.notes[3].pitch, song.notes[3].orig);
    }

    #[test]
    fn scale_and_names() {
        let (_, mut song) = song();
        (song.root, song.scale) = (2, 1); // D major
        assert_eq!(song.snap_pitch(60.2), 61.0);
        assert_eq!(song.snap_pitch(59.6), 59.0);
        assert_eq!(note_name(61.2), "C#4");
        assert_eq!(parse_note("c#4"), Some(61.0));
        assert_eq!(parse_note("Bb3 -20"), Some(57.8));
        assert_eq!(parse_note("A-1"), Some(9.0));
        assert_eq!(parse_note("H2"), None);
        assert_eq!(parse_note("C99999999999999999999"), None);
    }
}
