//! Playback and the backing track. The audio callback never waits: it reads the buffer through a try_lock and keeps the last one it saw.
use crate::dsp::{psola, world::FRAME};
use crate::song::{Bgm, Note, TimeMap};
use crate::source::{PEAK_BLOCK, Source, decode, hz};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rayon::prelude::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// A decoded backing track.
pub struct Backing {
    pub x: Vec<[f32; 2]>,
    pub sr: u32,
    /// Loudest sample of every PEAK_BLOCK.
    pub peaks: Vec<f32>,
    /// BPM and the time of the first beat, if a steady beat was heard.
    pub tempo: Option<(f64, f64)>,
}

impl Backing {
    pub fn load(path: &Path) -> Result<Backing, String> {
        let (x, channels, sr) = decode(path)?;
        if !(8000..=192_000).contains(&sr) || x.is_empty() {
            return Err("The backing track has no audio, or a sample rate outside 8 to 192 kHz.".into());
        }
        let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
        // mono goes to both sides; of surround only the front pair is kept
        let x: Vec<[f32; 2]> = x.chunks_exact(channels).map(|c| [clean(c[0]), clean(c[1.min(channels - 1)])]).collect();
        if x.len() as f64 / sr as f64 >= 3600.0 {
            return Err("The backing track is longer than an hour.".into());
        }
        let peaks = x.chunks(PEAK_BLOCK).map(|c| c.iter().fold(0f32, |m, v| m.max(v[0].abs()).max(v[1].abs()))).collect();
        let tempo = crate::tempo::find(&x, sr);
        Ok(Backing { x, sr, peaks, tempo })
    }

    pub fn duration(&self) -> f64 {
        self.x.len() as f64 / self.sr as f64
    }
}

/// The vocal over the backing track, as heard and exported.
pub struct Mix {
    /// Stereo, interleaved.
    pub x: Arc<Vec<f32>>,
    pub sr: u32,
    pub peak: f32,
}

/// Runs at the higher of the two rates and lasts as long as the longer of the two.
pub fn mix(vocal: &[f32], sr: u32, backing: &Backing, bgm: &Bgm) -> Mix {
    let rate = sr.max(backing.sr);
    let at = |t: f64| (t * rate as f64).round().max(0.0) as usize;
    let (first, end) = (bgm.start + bgm.trim.0, bgm.start + bgm.trim.1.min(backing.duration()));
    let frames = at(vocal.len() as f64 / sr as f64).max(at(end));
    let gain = 10f32.powf(bgm.gain_db as f32 / 20.0);
    // a trimmed edge fades over 5 ms
    let (fade_in, fade_out) = (bgm.trim.0 > 0.0, bgm.trim.1 < backing.duration());
    let mut x = vec![0f32; frames * 2];
    x.par_chunks_mut(2).enumerate().for_each(|(k, out)| {
        let t = k as f64 / rate as f64;
        out.fill(cubic(|i| vocal.get(i).copied().unwrap_or(0.0), k as f64 * sr as f64 / rate as f64));
        if t >= first && t < end {
            let ramp = |d: f64, on: bool| if on { (d / 0.005).min(1.0) as f32 } else { 1.0 };
            let g = gain * ramp(t - first, fade_in) * ramp(end - t, fade_out);
            let pos = (t - bgm.start) * backing.sr as f64;
            for (side, out) in out.iter_mut().enumerate() {
                *out += g * cubic(|i| backing.x.get(i).map_or(0.0, |v| v[side]), pos);
            }
        }
    });
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    Mix { x: Arc::new(x), sr: rate, peak }
}

/// One pulse of the held note.
struct Pulse {
    /// Place and period in samples of `Voice::x`.
    at: f64,
    period: f64,
    /// When it is due, in seconds from the start.
    time: f64,
    /// How far the melody is from the note's centre there, in semitones.
    bend: f64,
}

/// A note that sounds while the mouse holds it: it plays up to the grabbed moment and stays there, at any pitch.
pub struct Voice {
    x: Vec<f32>,
    sr: f64,
    pulses: Vec<Pulse>,
    /// Longest period: how far ahead of its centre a bell starts.
    lead: f64,
    /// Read speed inside a bell, which moves the formants.
    formant: f64,
    gain: f32,
    /// Seconds played, output samples until the next bell, and the bells that sound: (centre, half width, read position from the centre).
    age: f64,
    wait: f64,
    bells: Vec<(f64, f64, f64)>,
}

impl Voice {
    /// `grab` is the grabbed moment in played time, `bend` the melody around the note's centre.
    /// None if nothing in the note is voiced.
    pub fn new(src: &Source, map: &TimeMap, n: &Note, grab: f64, bend: impl Fn(f64) -> f64) -> Option<Voice> {
        let sr = src.sr as f64;
        let hold = map.src(grab).clamp(n.src.0, n.src.1);
        let end = ((n.src.1.min(hold + 0.5) * sr) as usize).min(src.x.len());
        let first = ((n.src.0 * sr) as usize).min(end);
        let start = first as f64 / sr;
        let x: Vec<f64> = src.x[first..end].iter().map(|&v| v as f64).collect();
        let f0: Vec<f64> = (0..(x.len() as f64 / sr / FRAME) as usize)
            .map(|i| start + i as f64 * FRAME)
            .map(|t| if src.voiced_at(t) { hz(src.midi_at(t)) } else { 0.0 })
            .collect();
        let mut pulses = vec![];
        for m in psola::pulses(&x, sr, &f0) {
            for (i, &at) in m.iter().enumerate() {
                let time = map.out(start + at / sr);
                let j = i.min(m.len() - 2);
                // the held sound is the note's centre; the melody glides there over the last 50 ms
                pulses.push(Pulse { at, period: m[j + 1] - m[j], time, bend: bend(time) * ((grab - time) / 0.05).clamp(0.0, 1.0) });
            }
        }
        let from = pulses.first()?.time;
        pulses.truncate(pulses.partition_point(|p| p.time <= grab).max(1));
        pulses.iter_mut().for_each(|p| p.time -= from);
        Some(Voice {
            x: x.iter().map(|&v| v as f32).collect(),
            sr,
            lead: pulses.iter().fold(0.0, |m, p| p.period.max(m)),
            pulses,
            formant: 2f64.powf(n.formant / 12.0),
            gain: 10f32.powf(n.gain_db as f32 / 20.0),
            age: 0.0,
            wait: 0.0,
            bells: Vec::with_capacity(64), // the audio callback must not allocate
        })
    }

    /// The next sample at the output rate, with the note's centre at `pitch`.
    fn next(&mut self, pitch: f64, rate: f64) -> f32 {
        let step = self.formant * self.sr / rate;
        if self.wait <= 0.0 {
            let p = &self.pulses[self.pulses.partition_point(|p| p.time <= self.age).max(1) - 1];
            let gap = rate / hz(pitch + p.bend);
            // like the PSOLA engine: a bell never reaches past the next one's centre
            let half = p.period.min(gap * step);
            if self.bells.len() < self.bells.capacity() {
                self.bells.push((p.at, half, -self.lead - self.wait * step));
            }
            self.wait += gap;
        }
        self.wait -= 1.0;
        self.age += 1.0 / rate;
        let mut y = 0.0;
        for (at, half, u) in &mut self.bells {
            if u.abs() < *half && *at + *u >= 0.0 {
                let w = 0.5 + 0.5 * (std::f64::consts::PI * *u / *half).cos();
                y += w as f32 * read(&self.x, 1, 0, *at + *u);
            }
            *u += step;
        }
        self.bells.retain(|b| b.2 < b.1);
        y * self.gain
    }
}

struct Shared {
    /// A note to sound from now on, its pitch as f64 bits, and whether it is still held.
    voice: Mutex<Option<Voice>>,
    pitch: AtomicU64,
    held: AtomicBool,
    /// Interleaved samples and the number of channels.
    buffer: Mutex<(Arc<Vec<f32>>, usize)>,
    /// Play range that repeats, in sample frames.
    range: Mutex<Option<(f64, f64)>>,
    /// Position in sample frames, as f64 bits.
    pos: AtomicU64,
    playing: AtomicBool,
    failed: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    pub sr: u32,
    _stream: cpal::Stream,
}

impl Player {
    /// Opens the default output for audio at `sr`.
    pub fn new(sr: u32) -> Result<Player, String> {
        let device = cpal::default_host().default_output_device().ok_or("No audio output device found.")?;
        let config = device.default_output_config().map_err(|e| format!("The audio device cannot be opened: {e}"))?;
        let shared = Arc::new(Shared {
            voice: Default::default(),
            pitch: AtomicU64::new(0),
            held: AtomicBool::new(false),
            buffer: Mutex::new((Default::default(), 1)),
            range: Default::default(),
            pos: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        });
        let step = sr as f64 / config.sample_rate() as f64;
        let s = shared.clone();
        let stream = match config.sample_format() {
            SampleFormat::F32 => open::<f32>(&device, config.into(), s, step),
            SampleFormat::I16 => open::<i16>(&device, config.into(), s, step),
            SampleFormat::I32 => open::<i32>(&device, config.into(), s, step),
            f => return Err(format!("The audio device uses an unsupported format ({f}).")),
        }
        .and_then(|s| s.play().map(|_| s))
        .map_err(|e| format!("The audio device cannot be opened: {e}"))?;
        Ok(Player { shared, sr, _stream: stream })
    }

    pub fn set_buffer(&self, b: Arc<Vec<f32>>, channels: usize) {
        *self.shared.buffer.lock().unwrap() = (b, channels);
    }

    /// Sounds a note until `release`; `bend_to` moves it meanwhile.
    pub fn hold(&self, voice: Voice, pitch: f64) {
        self.bend_to(pitch);
        *self.shared.voice.lock().unwrap() = Some(voice);
        self.shared.held.store(true, Relaxed);
    }

    pub fn bend_to(&self, pitch: f64) {
        self.shared.pitch.store(pitch.to_bits(), Relaxed);
    }

    pub fn release(&self) {
        self.shared.held.store(false, Relaxed);
    }

    pub fn set_range(&self, r: Option<(f64, f64)>) {
        *self.shared.range.lock().unwrap() = r.map(|r| (r.0 * self.sr as f64, r.1 * self.sr as f64));
    }

    pub fn play(&self, on: bool) {
        self.shared.playing.store(on, Relaxed);
    }

    pub fn playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    /// The device went away.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Relaxed)
    }

    /// Seconds.
    pub fn pos(&self) -> f64 {
        f64::from_bits(self.shared.pos.load(Relaxed)) / self.sr as f64
    }

    pub fn seek(&self, t: f64) {
        self.shared.pos.store((t * self.sr as f64).to_bits(), Relaxed);
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    s: Arc<Shared>,
    step: f64,
) -> Result<cpal::Stream, cpal::Error> {
    let (channels, rate) = (config.channels as usize, config.sample_rate as f64);
    let (mut voice, mut voice_gain): (Option<Voice>, f32) = (None, 0.0);
    let (mut buffer, mut width, mut range, mut gain) = (Arc::new(vec![]), 1, None, 0f32);
    let on_error = s.clone();
    let fill = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
        if let Ok(b) = s.buffer.try_lock() {
            (buffer, width) = (b.0.clone(), b.1);
        }
        if let Ok(r) = s.range.try_lock() {
            range = *r;
        }
        if let Ok(mut v) = s.voice.try_lock()
            && v.is_some()
        {
            voice = v.take();
        }
        let (held, pitch) = (s.held.load(Relaxed), f64::from_bits(s.pitch.load(Relaxed)));
        let start = s.pos.load(Relaxed);
        let mut pos = f64::from_bits(start);
        for frame in out.chunks_mut(channels) {
            let on = s.playing.load(Relaxed);
            gain = (gain + if on { 0.005 } else { -0.005 }).clamp(0.0, 1.0); // a 4 ms ramp, so starting and stopping do not click
            voice_gain = (voice_gain + if held { 0.005 } else { -0.005 }).clamp(0.0, 1.0);
            if voice_gain == 0.0 {
                voice = None;
            }
            let note = voice.as_mut().map_or(0.0, |v| v.next(pitch, rate)) * voice_gain;
            let at = |side: usize| read(&buffer, width, side, pos) * gain + note;
            if width == 1 {
                frame.fill(T::from_sample(at(0)));
            } else if frame.len() == 1 {
                frame[0] = T::from_sample((at(0) + at(1)) / 2.0);
            } else {
                for (side, out) in frame.iter_mut().enumerate() {
                    *out = T::from_sample(if side < width { at(side) } else { 0.0 });
                }
            }
            if gain > 0.0 {
                pos += step;
            }
            if let Some((a, b)) = range.filter(|r| pos >= r.1) {
                pos = if b > a { a } else { pos };
            }
        }
        if pos >= (buffer.len() / width) as f64 {
            s.playing.store(false, Relaxed);
        }
        let _ = s.pos.compare_exchange(start, pos.to_bits(), Relaxed, Relaxed); // a seek made meanwhile wins
    };
    device.build_output_stream(config, fill, move |_| on_error.failed.store(true, Relaxed), None)
}

/// One channel of interleaved audio at frame `pos`.
fn read(b: &[f32], width: usize, side: usize, pos: f64) -> f32 {
    cubic(|k| b.get(k * width + side).copied().unwrap_or(0.0), pos)
}

/// Cubic read between the samples `at` gives.
fn cubic(at: impl Fn(usize) -> f32, pos: f64) -> f32 {
    let i = pos as usize;
    let d = (pos - i as f64) as f32;
    let (a, b, c, e) = (if i > 0 { at(i - 1) } else { 0.0 }, at(i), at(i + 1), at(i + 2));
    b + 0.5 * d * (c - a + d * (2.0 * a - 5.0 * b + 4.0 * c - e + d * (3.0 * (b - c) + e - a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread::sleep, time::Duration};

    #[test]
    #[ignore = "needs an audio device; plays silence"]
    fn plays_loops_and_stops() {
        let p = Player::new(44100).unwrap();
        p.set_buffer(Arc::new(vec![0.0; 44100]), 1);
        p.set_range(Some((0.2, 0.4)));
        p.seek(0.2);
        p.play(true);
        sleep(Duration::from_millis(1500));
        assert!(p.playing() && p.pos() >= 0.2 && p.pos() < 0.41, "{}", p.pos());
        p.set_range(None);
        sleep(Duration::from_millis(400));
        let t = p.pos();
        assert!(t > 0.45 && t < 1.0, "{t}"); // runs in real time
        sleep(Duration::from_millis(1200));
        assert!(!p.playing() && !p.failed());
        // stereo counts in frames, so half a second lasts half a second
        p.set_buffer(Arc::new(vec![0.0; 44100]), 2);
        p.seek(0.0);
        p.play(true);
        sleep(Duration::from_millis(250));
        assert!(p.playing() && p.pos() > 0.1 && p.pos() < 0.45, "{}", p.pos());
        sleep(Duration::from_millis(600));
        assert!(!p.playing() && !p.failed());
    }

    #[test]
    fn a_held_note_sustains_and_follows_the_pitch() {
        let src = crate::source::tests::sing(&[(57.0, 0.5, 0.3), (60.0, 0.5, 0.3)]);
        let n = src.notes.iter().rfind(|n| n.pitched).unwrap();
        let map = TimeMap::new(&src.notes, src.duration());
        let mut v = Voice::new(&src, &map, n, n.out.0 + 0.2, |_| 0.0).unwrap();
        // far longer than the note, and moved up a fourth halfway, at another rate than the recording
        let y: Vec<f64> = (0..96000).map(|i| v.next(if i < 48000 { 60.0 } else { 65.0 }, 48000.0) as f64).collect();
        let f0 = crate::dsp::world::track_f0(&y, 48000);
        for (t, want) in [(0.1, 60.0), (0.8, 60.0), (1.2, 65.0), (1.8, 65.0)] {
            let got = crate::source::midi(f0[(t / FRAME) as usize]);
            assert!((got - want).abs() < 0.1, "{got} at {t} s");
        }
        let rms = |a: usize| (y[a..a + 9600].iter().map(|v| v * v).sum::<f64>() / 9600.0).sqrt();
        let m = ((n.src.0 + 0.2) * src.sr as f64) as usize;
        let sung = (src.x[m - 2000..m + 2000].iter().map(|v| (v * v) as f64).sum::<f64>() / 4000.0).sqrt();
        assert!((rms(30000) / sung - 1.0).abs() < 0.2 && (rms(80000) / sung - 1.0).abs() < 0.3, "{sung} {} {}", rms(30000), rms(80000));
    }

    #[test]
    fn reads_between_samples() {
        let b: Vec<f32> = (0..100).map(|i| (i as f32 * 0.3).sin()).collect();
        assert!((read(&b, 1, 0, 40.5) - (40.5f32 * 0.3).sin()).abs() < 1e-3);
        assert_eq!((read(&b, 1, 0, 0.0), read(&b, 1, 0, 1e6)), (0.0, 0.0));
    }

    #[test]
    fn mixes_the_backing_track_where_it_was_put() {
        let backing = Backing { x: (0..8000).map(|i| [i as f32 / 8000.0, -0.5]).collect(), sr: 8000, peaks: vec![], tempo: None };
        let mut bgm = Bgm { path: "".into(), start: 0.5, trim: (0.0, 1.0), gain_db: 0.0, mute: false };
        let vocal = vec![0.25f32; 8000];
        let m = mix(&vocal, 8000, &backing, &bgm);
        assert_eq!((m.sr, m.x.len()), (8000, 2 * 12000));
        assert_eq!((m.x[2 * 3999], m.x[2 * 4000 + 1]), (0.25, -0.25));
        assert!((m.x[2 * 6000] - 0.5).abs() < 1e-4 && (m.x[2 * 10000] - 0.75).abs() < 1e-4);
        // before the start of the timeline it is left out, trimmed parts are silent, and the rate is the higher one
        (bgm.start, bgm.trim, bgm.gain_db) = (-0.5, (0.0, 0.75), -6.0206);
        let m = mix(&vocal, 16000, &backing, &bgm);
        assert_eq!((m.sr, m.x.len()), (16000, 2 * 8000));
        assert!((m.x[2 * 1600] - (0.25 + 0.3)).abs() < 1e-3, "{}", m.x[2 * 1600]);
        assert_eq!(m.x[2 * 6000], 0.25);
    }
}
