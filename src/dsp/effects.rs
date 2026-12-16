//! Effects that follow the edited pitch. `f0` is the F0 of the audio itself, every FRAME seconds, 0 = unvoiced.
//! Amounts are functions of time in seconds, so each note can have its own.
use super::stft::{self, Frame};
use super::world::FRAME;
use super::{lerp, smooth};
use rayon::prelude::*;
use realfft::num_complex::Complex64;
use std::f64::consts::{PI, TAU};

pub const HARMONICS: usize = 20;

/// F0 at time `t`: the nearest frame decides on voicing, the value is read between voiced frames.
fn f0_at(f0: &[f64], t: f64) -> Option<f64> {
    let p = (t / FRAME).clamp(0.0, f0.len() as f64 - 1.0);
    let near = f0[p.round() as usize];
    let other = f0[if p.fract() < 0.5 { p.ceil() } else { p.floor() } as usize];
    (near > 0.0).then(|| if other > 0.0 { near + (other - near) * (p - p.round()).abs() } else { near })
}

/// STFT size with at least 4 bins between the harmonics of the lowest sustained pitch.
fn fft_size(f0: &[f64], sr: f64) -> Option<usize> {
    let mut v: Vec<f64> = f0.iter().copied().filter(|&f| f > 0.0).collect();
    v.sort_by(f64::total_cmp);
    let low = *v.get(v.len() / 20)?;
    Some(((4.0 * sr / low) as usize).next_power_of_two().clamp(2048, 8192))
}

/// Removes what lies between the harmonics. `percent` sets how tight the comb is, `rollback` (percent) fades it out
/// towards the highs, from Nyquist at 0 down to 2 kHz at 100.
pub fn cleanliness(x: &[f64], sr: u32, f0: &[f64], percent: impl Fn(f64) -> f64 + Sync, rollback: impl Fn(f64) -> f64 + Sync) -> Vec<f64> {
    let sr = sr as f64;
    let Some(n) = fft_size(f0, sr) else { return x.to_vec() };
    let mut frames = stft::forward(x, n);
    let (bin, nyq) = (sr / n as f64, sr / 2.0);
    let masks: Vec<Option<Vec<f64>>> = (0..frames.len())
        .into_par_iter()
        .map(|k| {
            let t = stft::centre(k, n) / sr;
            let (f, pct) = (f0_at(f0, t)?, percent(t).clamp(0.0, 100.0));
            let sigma = (200.0 - 1.9 * pct).max(2.0 * bin) / 2.355;
            let wet = (pct / 10.0).min(1.0); // the widest comb already cuts 6 dB, so ease it in over the first 10 %
            let start = nyq * (2000.0 / nyq).powf(rollback(t).clamp(0.0, 100.0) / 100.0);
            let mask = |b: usize| {
                let hz = b as f64 * bin;
                let m = (-0.5 * ((hz - (hz / f).round() * f) / sigma).powi(2)).exp();
                let fade = 1.0 - ((hz - start) / (nyq - start).max(1.0)).clamp(0.0, 1.0);
                1.0 - wet * fade * (1.0 - m)
            };
            Some((0..=n / 2).map(mask).collect())
        })
        .collect();
    // smooth over 20 ms inside voiced runs, and cross-fade to bypass at their edges
    let sigma = 0.020 * sr / (n / 4) as f64;
    let r = (4.0 * sigma).ceil() as i64;
    let kernel: Vec<f64> = (-r..=r).map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp()).collect();
    let total: f64 = kernel.iter().sum();
    frames.par_iter_mut().enumerate().for_each(|(k, frame)| {
        let mut cut = vec![0.0; n / 2 + 1];
        for (i, w) in kernel.iter().enumerate() {
            let j = k as i64 + i as i64 - r;
            if let Some(Some(m)) = usize::try_from(j).ok().and_then(|j| masks.get(j)) {
                cut.iter_mut().zip(m).for_each(|(c, m)| *c += w / total * (1.0 - m));
            }
        }
        frame.iter_mut().zip(&cut).for_each(|(v, c)| *v *= 1.0 - c);
    });
    guard(x, stft::inverse(frames, n, x.len()), sr)
}

/// Holds the 5 ms level of `y` at or below that of `x`: a long STFT frame must not spill a note into silence.
fn guard(x: &[f64], y: Vec<f64>, sr: f64) -> Vec<f64> {
    let w = (0.005 * sr) as usize | 1;
    let level = |v: &[f64]| smooth(&v.iter().map(|a| a * a).collect::<Vec<_>>(), w);
    let g: Vec<f64> = level(x).iter().zip(level(&y)).map(|(a, b)| ((a + 1e-24) / (b + 1e-24)).max(0.0).sqrt().min(1.0)).collect();
    let h = w / 2;
    let eroded: Vec<f64> = (0..g.len())
        .into_par_iter()
        .with_min_len(4096)
        .map(|i| g[i.saturating_sub(h)..(i + h + 1).min(g.len())].iter().copied().fold(1.0, f64::min))
        .collect();
    y.iter().zip(smooth(&eroded, w)).map(|(v, g)| v * g).collect()
}

/// Adds breath the way a half-open glottis does: noise coloured by the voice's own spectrum, rising towards the
/// highs, pulsing with each pitch cycle, while the upper harmonics weaken. `amount` is in percent.
pub fn breathiness(x: &[f64], sr: u32, f0: &[f64], amount: impl Fn(f64) -> f64 + Sync) -> Vec<f64> {
    const N: usize = 1024;
    let sr = sr as f64;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut uniform = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    };
    let white: Vec<f64> = x.iter().map(|_| (uniform() + uniform()) * 6f64.sqrt()).collect(); // unit variance
    // pulse shape: the 1.2 ms envelope of the voice above 2 kHz against its 12 ms average
    let hp: Vec<f64> = highpass(x, sr, 2000.0).iter().map(|v| v * v).collect();
    let (fast, slow) = (smooth(&hp, (0.0012 * sr) as usize | 1), smooth(&hp, (0.012 * sr) as usize | 1));
    let pulse = |i: usize| 0.35 + 0.65 * (fast[i].max(0.0) / (slow[i].max(0.0) + 1e-12)).sqrt().min(2.5);
    let pulsed: Vec<f64> = white.iter().enumerate().map(|(i, w)| w * pulse(i)).collect();

    let (mut voice, mut noise) = (stft::forward(x, N), stft::forward(&pulsed, N));
    let norm = (N as f64 * 0.375).sqrt(); // RMS of a unit white bin under a Hann window
    let bin = sr / N as f64;
    voice.par_iter_mut().zip(noise.par_iter_mut()).enumerate().for_each(|(k, (v, w))| {
        let t = stft::centre(k, N) / sr;
        let a = amount(t).clamp(0.0, 100.0) / 100.0;
        let Some(f) = f0_at(f0, t).filter(|_| a > 0.0) else { return w.fill(Complex64::ZERO) };
        let power: Vec<f64> = v.iter().map(|c| c.norm_sqr()).collect();
        let power = smooth(&smooth(&power, (f / bin).ceil().max(4.0) as usize | 1), 5);
        for b in 0..=N / 2 {
            let rise = (b as f64 * bin / 4000.0).min(1.0);
            w[b] *= power[b].max(0.0).sqrt() / norm * a * 1.3 * rise; // at 100 % about +2 dB over the source above 4 kHz
            v[b] *= 10f64.powf(-9.0 * a * rise / 20.0);
        }
    });
    let (v, w) = (stft::inverse(voice, N, x.len()), stft::inverse(noise, N, x.len()));
    v.iter().zip(&w).map(|(a, b)| a + b).collect()
}

/// 2nd-order Butterworth high-pass.
fn highpass(x: &[f64], sr: f64, hz: f64) -> Vec<f64> {
    let k = (PI * hz / sr).tan();
    let a0 = 1.0 + 2f64.sqrt() * k + k * k;
    let (a1, a2) = (2.0 * (k * k - 1.0) / a0, (1.0 - 2f64.sqrt() * k + k * k) / a0);
    let (mut s1, mut s2) = (0.0, 0.0);
    x.iter()
        .map(|&v| {
            let y = v / a0 + s1;
            s1 = -2.0 * v / a0 - a1 * y + s2;
            s2 = v / a0 - a2 * y;
            y
        })
        .collect()
}

/// Cutoff that rises from 20 Hz to 85 % of the note's fundamental as `percent` goes to 100. 0 = off.
pub fn low_cut_hz(f0: f64, percent: f64) -> f64 {
    if percent <= 0.0 || 0.85 * f0 <= 20.0 { 0.0 } else { 20.0 + percent.min(100.0) / 100.0 * (0.85 * f0 - 20.0) }
}

/// Zero-phase high-pass with its own cutoff for each (start s, end s, Hz) span. Spans must tile the audio in order.
pub fn low_cut(x: &[f64], sr: u32, spans: &[(f64, f64, f64)]) -> Vec<f64> {
    let sr = sr as f64;
    let (ramp, context, len) = (0.005 * sr, (0.25 * sr) as usize, x.len() as f64);
    let mut y = vec![0.0; x.len()];
    for (i, &(a, b, hz)) in spans.iter().enumerate() {
        let (a, b) = (if i == 0 { -2.0 * ramp } else { a * sr }, if i + 1 == spans.len() { len + 2.0 * ramp } else { b * sr });
        let from = (a - ramp).clamp(0.0, len) as usize;
        let to = ((b + ramp).clamp(0.0, len) as usize).max(from);
        let (c0, c1) = (from.saturating_sub(context), (to + context).min(x.len()));
        let filtered = (hz > 0.0).then(|| {
            let mut v = highpass(&x[c0..c1], sr, hz);
            v.reverse();
            v = highpass(&v, sr, hz);
            v.reverse();
            v
        });
        for s in from..to {
            let t = s as f64;
            let w = ((t - a + ramp) / (2.0 * ramp)).clamp(0.0, 1.0) + ((b + ramp - t) / (2.0 * ramp)).clamp(0.0, 1.0) - 1.0;
            y[s] += w * filtered.as_ref().map_or(x[s], |f| f[s - c0]);
        }
    }
    y
}

/// Level in dB of harmonic `h` in one frame: the strongest bin within a quarter of F0 (at least 1 bin).
fn harmonic_db(frame: &Frame, n: usize, bin: f64, f: f64, h: usize) -> Option<f64> {
    let (c, r) = (h as f64 * f / bin, (0.25 * f / bin).max(1.0));
    let (a, b) = ((c - r).round() as usize, (c + r).round() as usize);
    let top = frame.get(a..=b)?.iter().map(|v| v.norm()).fold(0.0, f64::max);
    Some(20.0 * (top / (n as f64 / 4.0)).max(1e-6).log10())
}

/// What the harmonic limiter sees of one note.
#[derive(Clone, Default)]
pub struct Levels {
    /// Highest level of each harmonic in dBFS, as far as Nyquist allows.
    pub peaks: Vec<f64>,
    /// Mean spectrum as (Hz, dBFS).
    pub spectrum: Vec<(f64, f64)>,
    pub f0: f64,
}

pub fn levels(x: &[f64], sr: u32, f0: &[f64], span: (f64, f64)) -> Levels {
    let sr = sr as f64;
    let Some(n) = fft_size(f0, sr) else { return Levels::default() };
    let bin = sr / n as f64;
    let frames = stft::forward(x, n);
    let inside: Vec<(&Frame, f64)> = frames
        .iter()
        .enumerate()
        .filter_map(|(k, fr)| {
            let t = stft::centre(k, n) / sr;
            if t >= span.0 && t < span.1 { f0_at(f0, t).map(|f| (fr, f)) } else { None }
        })
        .collect();
    if inside.is_empty() {
        return Levels::default();
    }
    let peaks = (1..=HARMONICS)
        .map_while(|h| inside.iter().filter_map(|(fr, f)| harmonic_db(fr, n, bin, *f, h)).reduce(f64::max))
        .collect();
    let spectrum = (1..=n / 2)
        .map(|b| {
            let mean = inside.iter().map(|(fr, _)| fr[b].norm()).sum::<f64>() / inside.len() as f64;
            (b as f64 * bin, 20.0 * (mean / (n as f64 / 4.0)).max(1e-6).log10())
        })
        .collect();
    Levels { peaks, spectrum, f0: inside.iter().map(|i| i.1).sum::<f64>() / inside.len() as f64 }
}

/// One note's limiter: its time span and, per harmonic, the ceiling in dB below that harmonic's own peak (0 = off).
pub struct LimiterSpan {
    pub span: (f64, f64),
    pub ceilings: [f64; HARMONICS],
}

/// Per-note harmonic limiter: 6 dB soft knee, instant attack, 50 ms release. The bands follow the edited pitch.
pub fn harmonic_limiter(x: &[f64], sr: u32, f0: &[f64], notes: &[LimiterSpan]) -> Vec<f64> {
    const KNEE: f64 = 6.0;
    let srf = sr as f64;
    let Some(n) = fft_size(f0, srf) else { return x.to_vec() };
    let bin = srf / n as f64;
    let release = (-((n / 4) as f64 / srf) / 0.050).exp();
    let mut frames = stft::forward(x, n);
    for note in notes {
        let mine: Vec<(usize, f64)> = (0..frames.len())
            .filter_map(|k| {
                let t = stft::centre(k, n) / srf;
                if t >= note.span.0 && t < note.span.1 { f0_at(f0, t).map(|f| (k, f)) } else { None }
            })
            .collect();
        for (h, offset) in (1..).zip(note.ceilings).filter(|c| c.1 < 0.0) {
            let level: Vec<f64> = mine.iter().map(|&(k, f)| harmonic_db(&frames[k], n, bin, f, h).unwrap_or(-120.0)).collect();
            let ceiling = level.iter().copied().fold(-120.0, f64::max) + offset;
            let mut held: f64 = 0.0;
            for (&(k, f), l) in mine.iter().zip(&level) {
                let over = l - ceiling;
                let cut = if over < -KNEE / 2.0 {
                    0.0
                } else if over < KNEE / 2.0 {
                    (over + KNEE / 2.0).powi(2) / (2.0 * KNEE)
                } else {
                    over
                };
                held = if cut > held { cut } else { release * held + (1.0 - release) * cut };
                let centre = h as f64 * f;
                let (a, b) = (((centre - f / 2.0) / bin).ceil() as usize, ((centre + f / 2.0) / bin) as usize);
                for i in a..=b.min(n / 2) {
                    let d = (i as f64 * bin - centre).abs() / f; // full cut to a quarter of F0, none halfway to the next
                    let w = 0.5 + 0.5 * (TAU * 2.0 * (d - 0.25).clamp(0.0, 0.25)).cos();
                    frames[k][i] *= 10f64.powf(-held * w / 20.0);
                }
            }
        }
    }
    stft::inverse(frames, n, x.len())
}

/// Multiply by a gain curve given every FRAME seconds.
pub fn gain(y: &mut [f64], sr: u32, curve: &[f64]) {
    y.iter_mut().enumerate().for_each(|(i, v)| *v *= lerp(curve, i as f64 / sr as f64 / FRAME));
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 44100;

    fn tone(f: f64, harmonics: usize) -> Vec<f64> {
        (0..SR).map(|i| (1..=harmonics).map(|h| 0.1 * (TAU * f * h as f64 * i as f64 / SR as f64).sin()).sum()).collect()
    }
    fn db_at(x: &[f64], hz: f64, (a, b): (f64, f64)) -> f64 {
        let r = (a * SR as f64) as usize..(b * SR as f64) as usize;
        let n = r.len() as f64;
        let c: Complex64 = r.map(|i| x[i] * Complex64::cis(-TAU * hz * i as f64 / SR as f64)).sum();
        20.0 * (2.0 * c.norm() / n).max(1e-9).log10()
    }

    #[test]
    fn limiter_is_per_note_and_per_harmonic() {
        let (x, f0) = (tone(200.0, 10), vec![200.0; 201]);
        let mut ceilings = [0.0; HARMONICS];
        ceilings[2] = -12.0;
        let y = harmonic_limiter(&x, SR, &f0, &[LimiterSpan { span: (0.0, 0.5), ceilings }]);
        let change = |hz, span| db_at(&y, hz, span) - db_at(&x, hz, span);
        assert!((change(600.0, (0.1, 0.4)) + 12.0).abs() < 1.0, "{}", change(600.0, (0.1, 0.4)));
        assert!(change(400.0, (0.1, 0.4)).abs() < 0.3 && change(600.0, (0.6, 0.9)).abs() < 0.3);
    }

    #[test]
    fn cleanliness_keeps_harmonics_and_cuts_between() {
        let hum: Vec<f64> = tone(300.0, 8).iter().zip(tone(450.0, 1)).map(|(a, b)| a + 0.1 * b).collect();
        let y = cleanliness(&hum, SR, &vec![300.0; 201], |_| 80.0, |_| 0.0);
        let change = |hz| db_at(&y, hz, (0.2, 0.8)) - db_at(&hum, hz, (0.2, 0.8));
        // the Python version this was ported from gives -1.35494645 and -86.324276 dB here
        assert!((change(600.0) + 1.35494645).abs() < 1e-6 && (change(450.0) + 86.324).abs() < 1e-2, "{} {}", change(600.0), change(450.0));
    }

    #[test]
    fn low_cut_is_per_note() {
        let x: Vec<f64> = tone(60.0, 1).iter().zip(tone(400.0, 1)).map(|(a, b)| a + b).collect();
        let y = low_cut(&x, SR, &[(0.0, 0.5, low_cut_hz(400.0, 100.0)), (0.5, 1.0, 0.0)]);
        let change = |hz, span| db_at(&y, hz, span) - db_at(&x, hz, span);
        assert!(change(60.0, (0.1, 0.4)) < -30.0 && change(400.0, (0.1, 0.4)) > -4.0 && change(60.0, (0.6, 0.9)).abs() < 0.1);
    }

    #[test]
    fn breath_adds_noise_on_top_and_leaves_unvoiced_alone() {
        let x = tone(200.0, 60);
        let mut f0 = vec![200.0; 201];
        f0[100..].fill(0.0);
        let y = breathiness(&x, SR, &f0, |_| 100.0);
        let change = |hz| db_at(&y, hz, (0.1, 0.4)) - db_at(&x, hz, (0.1, 0.4));
        assert!(change(6100.0) > 20.0 && change(400.0).abs() < 1.5, "{} {}", change(6100.0), change(400.0));
        assert!((26460..40000).all(|i| (x[i] - y[i]).abs() < 1e-6));
    }
}
