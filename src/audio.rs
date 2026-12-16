//! Playback. The audio callback never waits: it reads the buffer through a try_lock and keeps the last one it saw.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

struct Shared {
    buffer: Mutex<Arc<Vec<f32>>>,
    /// Play range that repeats, in samples.
    range: Mutex<Option<(f64, f64)>>,
    /// Position in samples, as f64 bits.
    pos: AtomicU64,
    playing: AtomicBool,
    failed: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    sr: f64,
    _stream: cpal::Stream,
}

impl Player {
    /// Opens the default output for audio at `sr`.
    pub fn new(sr: u32) -> Result<Player, String> {
        let device = cpal::default_host().default_output_device().ok_or("No audio output device found.")?;
        let config = device.default_output_config().map_err(|e| format!("The audio device cannot be opened: {e}"))?;
        let shared = Arc::new(Shared {
            buffer: Default::default(),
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
        Ok(Player { shared, sr: sr as f64, _stream: stream })
    }

    pub fn set_buffer(&self, b: Arc<Vec<f32>>) {
        *self.shared.buffer.lock().unwrap() = b;
    }

    pub fn set_range(&self, r: Option<(f64, f64)>) {
        *self.shared.range.lock().unwrap() = r.map(|r| (r.0 * self.sr, r.1 * self.sr));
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
        f64::from_bits(self.shared.pos.load(Relaxed)) / self.sr
    }

    pub fn seek(&self, t: f64) {
        self.shared.pos.store((t * self.sr).to_bits(), Relaxed);
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    s: Arc<Shared>,
    step: f64,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = config.channels as usize;
    let (mut buffer, mut range, mut gain) = (Arc::new(vec![]), None, 0f32);
    let on_error = s.clone();
    let fill = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
        if let Ok(b) = s.buffer.try_lock() {
            buffer = b.clone();
        }
        if let Ok(r) = s.range.try_lock() {
            range = *r;
        }
        let start = s.pos.load(Relaxed);
        let mut pos = f64::from_bits(start);
        for frame in out.chunks_mut(channels) {
            let on = s.playing.load(Relaxed);
            gain = (gain + if on { 0.005 } else { -0.005 }).clamp(0.0, 1.0); // a 4 ms ramp, so starting and stopping do not click
            frame.fill(T::from_sample(read(&buffer, pos) * gain));
            if gain > 0.0 {
                pos += step;
            }
            if let Some((a, b)) = range.filter(|r| pos >= r.1) {
                pos = if b > a { a } else { pos };
            }
        }
        if pos >= buffer.len() as f64 {
            s.playing.store(false, Relaxed);
        }
        let _ = s.pos.compare_exchange(start, pos.to_bits(), Relaxed, Relaxed); // a seek made meanwhile wins
    };
    device.build_output_stream(config, fill, move |_| on_error.failed.store(true, Relaxed), None)
}

/// Cubic read, silence outside.
fn read(b: &[f32], pos: f64) -> f32 {
    let i = pos as usize;
    let d = (pos - i as f64) as f32;
    let at = |k: usize| b.get(k).copied().unwrap_or(0.0);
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
        p.set_buffer(Arc::new(vec![0.0; 44100]));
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
    }

    #[test]
    fn reads_between_samples() {
        let b: Vec<f32> = (0..100).map(|i| (i as f32 * 0.3).sin()).collect();
        assert!((read(&b, 40.5) - (40.5f32 * 0.3).sin()).abs() < 1e-3);
        assert_eq!((read(&b, 0.0), read(&b, 1e6)), (0.0, 0.0));
    }
}
