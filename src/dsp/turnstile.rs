//! Turnstile, a pitch and stretch engine that lets one whole pitch cycle through at a time.
//!
//! Each output cycle is the source cycle nearest in time, warped to the new length: harmonics keep their number and
//! phase, and cycles repeat or drop out instead of being blended. A level-only filter then puts the formants back. It
//! fades in around one semitone; smaller shifts are pure varispeed. Consonants and breath keep their own highs.
use super::lockstep::{HOP, cubic, frames, upsample4};
use super::{lerp, smooth, splice};
use rayon::prelude::*;
use realfft::RealFftPlanner;
use realfft::num_complex::Complex64;
use std::f64::consts::{PI, TAU};

/// Width (sigma) of the envelope smoothing, in source harmonics.
const ENV_WIDTH: f64 = 0.45;
/// Smoothing of the formant filter over neighbouring half harmonics.
const SMOOTH: [f64; 3] = [0.13, 0.74, 0.13];
/// Semitones between the pitch and the formant shift: filter off below the first, fully on above the second.
const BYPASS: (f64, f64) = (0.8, 1.1);
/// Half-length of the splice between cycles, in cycles.
const FADE: f64 = 0.15;
/// Unvoiced sound above this many Hz skips the engine.
const XOVER: f64 = 3200.0;

/// Close to a Gaussian of `sigma` samples.
fn blur(x: &[f64], sigma: f64) -> Vec<f64> {
    let w = 2 * sigma.round() as usize;
    smooth(&smooth(&smooth(x, w), w), w)
}

/// Pitch phase in cycles per sample: the integral of `f`, locked to the fundamental in the waveform. Never falls.
fn track(x: &[f64], sr: f64, f: &[f64]) -> Vec<f64> {
    let mut acc = 0.0;
    let mut ph: Vec<f64> = f
        .iter()
        .map(|f| {
            acc += f / sr;
            acc
        })
        .collect();
    let sigma = sr / super::median(&mut f.to_vec());
    let part = |g: fn(f64) -> f64| blur(&x.iter().zip(&ph).map(|(x, p)| x * g(TAU * p)).collect::<Vec<_>>(), sigma);
    let (re, im) = (part(f64::cos), part(|p| -p.sin()));
    let (mut off, mut top) = (0.0, f64::MIN);
    for (i, p) in ph.iter_mut().enumerate() {
        let a = im[i].atan2(re[i]) / TAU;
        off = a + (off - a).round();
        top = top.max(*p + off);
        *p = top;
    }
    ph
}

/// Smoothed harmonic levels at the fractional harmonic `k`.
fn envelope(level: &[f64], k: f64) -> f64 {
    let k = k.min((level.len() - 1) as f64);
    let near = (k as usize).saturating_sub(4)..(k as usize + 6).min(level.len()); // the rest weighs nothing
    let (sum, all) = near.fold((0.0, 0.0), |(s, a), h| {
        let w = (-0.5 * ((k - h as f64) / ENV_WIDTH).powi(2)).exp();
        (s + w * level[h], a + w)
    });
    sum / all + 1e-9
}

/// What is above XOVER.
fn highs(x: &[f64], sr: f64) -> Vec<f64> {
    const H: usize = 32;
    let mut low: Vec<f64> = (0..=2 * H)
        .map(|i| {
            let t = PI * (i as f64 - H as f64);
            let sinc = if i == H { 2.0 * XOVER / sr } else { (2.0 * XOVER / sr * t).sin() / t };
            sinc * (0.54 - 0.46 * (PI * i as f64 / H as f64).cos())
        })
        .collect();
    let sum: f64 = low.iter().sum();
    low.iter_mut().for_each(|v| *v /= sum);
    (0..x.len())
        .into_par_iter()
        .with_min_len(4096)
        .map(|i| x[i] - (0..=2 * H).filter_map(|j| Some(low[j] * x.get((i + j).checked_sub(H)?)?)).sum::<f64>())
        .collect()
}

/// Same contract as `lockstep::render`; `voiced` is also a function of source time in seconds.
#[allow(clippy::too_many_arguments)]
pub fn render(
    x: &[f64],
    sr: u32,
    f0: impl Fn(f64) -> f64,
    voiced: impl Fn(f64) -> bool,
    n_out: usize,
    ratio: &[f64],
    src: &[f64],
    formant: &[f64],
) -> Vec<f64> {
    let count = frames(n_out, sr);
    assert!(ratio.len() == count && src.len() == count && formant.len() == count);
    let srf = sr as f64;
    let per_frame = |v: &[f64], s: f64| lerp(v, s / srf / HOP);
    let src_at = |s: f64| (per_frame(src, s) * srf).clamp(0.0, (x.len() - 1) as f64);

    // room for a few whole cycles before and after
    let low = (0..x.len()).step_by(16).map(|i| f0(i as f64 / srf)).fold(f64::MAX, f64::min);
    let pad = (6.0 * srf / low) as usize + 8;
    let mut padded = vec![0.0; x.len() + 2 * pad];
    padded[pad..pad + x.len()].copy_from_slice(x);
    let f: Vec<f64> = (0..padded.len()).map(|i| f0((i as f64 - pad as f64) / srf)).collect();
    let ph = track(&padded, srf, &f);
    let xs = upsample4(&padded);
    // sample where the source reaches phase `p`, looking on from sample `j`
    let seek = |p: f64, j: &mut usize| {
        while *j + 2 < ph.len() && ph[*j + 1] <= p {
            *j += 1;
        }
        *j as f64 + ((p - ph[*j]) / (ph[*j + 1] - ph[*j]).max(1e-12)).clamp(0.0, 1.0)
    };
    let find = |p: f64| ph.partition_point(|&v| v <= p).saturating_sub(1).min(ph.len() - 2);
    let n = ((srf / low).ceil() as usize).next_power_of_two().max(1024); // samples per cycle
    let read = |from: f64, out: &mut [f64]| {
        let mut j = find(from);
        for (i, v) in out.iter_mut().enumerate() {
            let p = (4.0 * seek(from + i as f64 / n as f64, &mut j)).clamp(1.0, (xs.len() - 3) as f64);
            let (a, w) = (p as usize, cubic(p.fract()));
            *v = (0..4).map(|o| w[o] * xs[a + o - 1]).sum();
        }
    };

    // The output's phase runs at the source's own rate times the ratio, so an untouched stretch of sound stays as it is.
    let mut at = lerp(&ph, src_at(0.0) + pad as f64);
    let turns: Vec<f64> = (0..n_out)
        .map(|s| {
            let here = at;
            let p = src_at(s as f64) + pad as f64;
            at += per_frame(ratio, s as f64) * (lerp(&ph, p + 1.0) - lerp(&ph, p));
            here
        })
        .collect();

    let mut plan = RealFftPlanner::<f64>::new();
    let (one, two, back) = (plan.plan_fft_forward(n), plan.plan_fft_forward(2 * n), plan.plan_fft_inverse(2 * n));
    let taper: Vec<f64> = (0..2 * n).map(|i| ((1.0 - (i as f64 / n as f64 - 1.0).abs()) / 0.25).clamp(0.0, 1.0)).collect();
    let cycle = |j: i64| -> Option<(usize, Vec<f64>)> {
        let j = j as f64;
        let [a, c, b] = [j - FADE, j + 0.5, j + 1.0 + FADE].map(|p| turns.partition_point(|&t| t < p));
        if b - a < 4 {
            return None;
        }
        let c = c.min(n_out - 1) as f64;
        let pick = (lerp(&ph, src_at(c) + pad as f64) - 0.5).round();
        let fo = (turns[b - 1] - turns[a]) / (b - 1 - a) as f64 * srf;
        let mut k = find(pick);
        let start = seek(pick, &mut k);
        let fs = srf / (seek(pick + 1.0, &mut k) - start).max(1.0);
        // the cycle and half of each neighbour, which the splices reach into
        let (mut wave, mut spec) = (two.make_input_vec(), two.make_output_vec());
        read(pick - 0.5, &mut wave);
        wave.iter_mut().zip(&taper).for_each(|(v, t)| *v *= t);
        two.process(&mut wave, &mut spec).unwrap();

        let shift = per_frame(formant, c);
        let on = (((12.0 * (fo / fs).log2() - shift).abs() - BYPASS.0) / (BYPASS.1 - BYPASS.0)).clamp(0.0, 1.0);
        let used = ((srf / fo) as usize + 1).min(n + 1); // bins are half harmonics
        if on > 0.0 {
            let mut level = vec![0.0; ((srf / 2.0 / fs) as usize).clamp(4, n / 2) + 1];
            let (mut buf, mut out) = (one.make_input_vec(), one.make_output_vec());
            for m in [-1.0, 0.0, 1.0] {
                read(pick + m, &mut buf);
                one.process(&mut buf, &mut out).unwrap();
                level.iter_mut().zip(&out).for_each(|(l, v)| *l += v.norm_sqr() / 3.0);
            }
            level.iter_mut().for_each(|l| *l = l.sqrt());
            level[0] = 0.0; // the envelope falls towards zero below the fundamental
            let r = fo / fs / 2f64.powf(shift / 12.0);
            let gain: Vec<f64> = (0..used)
                .map(|i| i.max(2) as f64 / 2.0) // nothing real below the first harmonic
                .map(|h| (envelope(&level, h * r) / envelope(&level, h) * r).clamp(1e-3, 1e3))
                .collect();
            for i in 0..used {
                let g = SMOOTH[0] * gain[i.saturating_sub(1)] + SMOOTH[1] * gain[i] + SMOOTH[2] * gain[(i + 1).min(used - 1)];
                spec[i] *= 1.0 + on * (g - 1.0);
            }
        }
        spec[used..].fill(Complex64::ZERO);
        spec[n].im = 0.0;
        back.process(&mut spec, &mut wave).unwrap();
        let y = turns[a..b].iter().map(|t| {
            let q = t - j;
            let w = ((q + FADE) / (2.0 * FADE)).clamp(0.0, 1.0) * ((1.0 + FADE - q) / (2.0 * FADE)).clamp(0.0, 1.0);
            let p = (q + 0.5) * n as f64;
            let (i, c) = (p as usize, cubic(p.fract()));
            w * (0..4).map(|o| c[o] * wave[i + o - 1]).sum::<f64>() / (2 * n) as f64
        });
        Some((a, y.collect()))
    };
    let span = turns[0].floor() as i64..turns[n_out - 1].ceil() as i64 + 1;
    let cycles: Vec<(usize, Vec<f64>)> = span.into_par_iter().filter_map(cycle).collect();
    let mut y = vec![0.0; n_out];
    for (a, c) in cycles {
        y[a..].iter_mut().zip(c).for_each(|(y, v)| *y += v);
    }

    // unvoiced: the lows from the engine, the highs straight from the recording
    let noisy: Vec<f64> = (0..n_out).map(|s| if voiced(src_at(s as f64) / srf) { 0.0 } else { 1.0 }).collect();
    let noisy = blur(&noisy, 0.002 * srf);
    if noisy.iter().any(|v| *v > 0.0) {
        let mut miss = splice::speech_plus(x, sr, n_out, src_at); // the plain recording wherever time is not stretched
        miss.iter_mut().zip(&y).for_each(|(d, y)| *d -= y);
        let miss = highs(&miss, srf);
        (0..n_out).for_each(|i| y[i] += noisy[i] * miss[i]);
    }
    y
}

#[cfg(test)]
mod tests {
    use super::super::lockstep::tests::{SR, tone};
    use super::*;

    fn level(y: &[f64], f: f64) -> f64 {
        let c: Complex64 = (SR as usize / 4..SR as usize * 3 / 4).map(|i| y[i] * Complex64::cis(-TAU * f * i as f64 / SR as f64)).sum();
        4.0 * c.norm() / SR as f64
    }

    #[test]
    fn unedited_is_transparent() {
        let (x, f0) = tone();
        let n = frames(x.len(), SR);
        let src: Vec<f64> = (0..n).map(|i| i as f64 * HOP).collect();
        for voiced in [true, false] {
            let y = render(&x, SR, f0, |_| voiced, x.len(), &vec![1.0; n], &src, &vec![0.0; n]);
            let (s, e) = (2000..x.len() - 2000).fold((0.0, 0.0), |(s, e), i| (s + x[i] * x[i], e + (x[i] - y[i]).powi(2)));
            let snr = 10.0 * f64::log10(s / e);
            assert!(snr > 35.0, "SNR {snr:.1} dB");
        }
    }

    #[test]
    fn snaps_and_stretches() {
        let (x, f0) = tone();
        let n_out = 2 * x.len();
        let n = frames(n_out, SR);
        let src: Vec<f64> = (0..n).map(|i| i as f64 * HOP / 2.0).collect();
        let ratio: Vec<f64> = src.iter().map(|&t| 240.0 / f0(t)).collect();
        let y = render(&x, SR, f0, |_| true, n_out, &ratio, &src, &vec![0.0; n]);
        assert!(y.len() == n_out && y.iter().all(|v| v.is_finite()));
        assert!(level(&y, 240.0) > 0.2 && level(&y, 180.0) < 0.01, "{} {}", level(&y, 240.0), level(&y, 180.0));
    }

    /// One resonance at 1200 Hz over a 200 Hz tone, raised a fifth: it stays, or follows the formant setting.
    #[test]
    fn formants_stay_unless_moved() {
        let peak = |h: f64| (-0.5 * ((h * 200.0 - 1200.0) / 300.0f64).powi(2)).exp();
        let x: Vec<f64> = (0..SR).map(|i| (1..60).map(|h| 0.1 * peak(h as f64) * (TAU * 200.0 * (h * i) as f64 / SR as f64).cos()).sum()).collect();
        let n = frames(x.len(), SR);
        let src: Vec<f64> = (0..n).map(|i| i as f64 * HOP).collect();
        for (formant, want) in [(0.0, 4), (7.02, 6)] {
            let y = render(&x, SR, |_| 200.0, |_| true, x.len(), &vec![1.5; n], &src, &vec![formant; n]);
            let top = (1..20).max_by(|a, b| level(&y, 300.0 * *a as f64).total_cmp(&level(&y, 300.0 * *b as f64)));
            assert_eq!(top, Some(want), "formant {formant}");
        }
    }
}
