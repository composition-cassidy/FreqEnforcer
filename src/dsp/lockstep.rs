//! Lockstep, the default pitch and stretch engine.
//!
//! The sound is split into the partials of a gap-free F0 grid with a pitch-synchronous two-period Hann window, which
//! reconstructs perfectly, so an edit-free render returns the input. Each output partial then takes its amplitude from
//! the source at its own frequency (formants stay put) and its phase relative to the fundamental: partials 1-6 from
//! the source partial of the same index, higher ones from the source partial nearest to their own frequency.
use super::{interp, lerp};
use rayon::prelude::*;
use realfft::RealFftPlanner;
use realfft::num_complex::{Complex32, Complex64};
use std::f64::consts::TAU;

/// Seconds between synthesis frames.
pub const HOP: f64 = 0.0005;
/// Partials up to this one keep the phase of their own index, higher ones that of their frequency.
const N_INDEX: usize = 6;
/// New overtones above a band-limited source: (Hz, dB relative to the mean partial at 14-16 kHz).
#[rustfmt::skip]
const FILL: [(f64, f64); 8] = [(16000., -6.), (17500., -8.), (18500., -10.), (19500., -13.), (20500., -19.), (21500., -24.), (22500., -31.), (23500., -41.)];
/// Downshift formant model: read offset / (f0_src - f0_out) against sqrt(f_out * f_original) in Hz.
const WARP: [(f64, f64); 3] = [(0.0, 0.85), (720.0, 1.33), (2405.0, 0.0)];

/// Number of HOP frames that cover `n` samples.
pub fn frames(n: usize, sr: u32) -> usize {
    (n as f64 / sr as f64 / HOP).ceil() as usize + 1
}

/// Four-tap Lagrange weights for a read at fraction `d` after the second tap.
pub(super) fn cubic(d: f64) -> [f64; 4] {
    [
        -d * (d - 1.) * (d - 2.) / 6.,
        (d + 1.) * (d - 1.) * (d - 2.) / 2.,
        -(d + 1.) * d * (d - 2.) / 2.,
        (d + 1.) * d * (d - 1.) / 6.,
    ]
}

/// Band-limited 4x upsampling, so that cubic reads stay clean in the highs.
pub(super) fn upsample4(x: &[f64]) -> Vec<f64> {
    let (n, mut plan) = (x.len().next_power_of_two(), RealFftPlanner::new());
    let (fwd, inv) = (plan.plan_fft_forward(n), plan.plan_fft_inverse(4 * n));
    let (mut a, mut spec, mut wide, mut y) = (x.to_vec(), fwd.make_output_vec(), inv.make_input_vec(), inv.make_output_vec());
    a.resize(n, 0.0);
    fwd.process(&mut a, &mut spec).unwrap();
    wide[..n / 2].copy_from_slice(&spec[..n / 2]);
    inv.process(&mut wide, &mut y).unwrap();
    y.truncate(4 * x.len());
    y.iter_mut().for_each(|v| *v /= n as f64);
    y
}

/// Partials as [frame * k + h], with the h * phase(F0) carrier removed.
struct Partials {
    k: usize,
    amp: Vec<f32>,
    /// Unwrapped phase.
    phase: Vec<f64>,
    f0: Vec<f64>,
}

fn analyse(x: &[f64], sr: u32, f0: impl Fn(f64) -> f64 + Sync) -> Partials {
    let (n, sr) = (x.len(), sr as f64);
    let count = frames(n, sr as u32);
    let f_src: Vec<f64> = (0..count).map(|i| f0(i as f64 * HOP)).collect();
    let low = f_src.iter().copied().fold(f64::MAX, f64::min);
    let pts = ((sr / low).ceil() as usize).next_power_of_two(); // samples per period
    let pad = (2.0 * sr / low) as usize + 8; // room for the edge windows
    let mut padded = vec![0.0; n + 2 * pad];
    padded[pad..pad + n].copy_from_slice(x);
    let xs = upsample4(&padded);
    let mut acc = 0.0;
    let mut phi: Vec<f64> = (0..padded.len())
        .map(|i| {
            acc += f0((i as f64 - pad as f64) / sr) / sr;
            acc
        })
        .collect();
    let zero = phi[pad]; // the cycle count is 0 at t = 0, as in synthesis
    phi.iter_mut().for_each(|p| *p -= zero);

    let (k, len) = (pts / 2, 2 * pts);
    let win: Vec<f64> = super::stft::hann(len).iter().map(|w| w * 2.0 / pts as f64).collect();
    let fft = RealFftPlanner::new().plan_fft_forward(len);
    let mut c = vec![Complex32::ZERO; count * k];
    c.par_chunks_mut(k).enumerate().for_each_init(
        || (fft.make_input_vec(), fft.make_output_vec()),
        |(seg, spec), (i, row)| {
            let q = lerp(&phi, i as f64 * HOP * sr + pad as f64);
            let mut j = phi.partition_point(|&p| p <= q - 1.0).saturating_sub(1);
            for m in 0..len {
                let target = q + m as f64 / pts as f64 - 1.0;
                while j + 2 < phi.len() && phi[j + 1] <= target {
                    j += 1;
                }
                let pos = 4.0 * (j as f64 + ((target - phi[j]) / (phi[j + 1] - phi[j])).clamp(0.0, 1.0));
                let p = pos.clamp(1.0, (xs.len() - 3) as f64);
                let (a, w) = (p as usize, cubic(p.fract()));
                seg[(m + pts) % len] = win[m] * (0..4).map(|o| w[o] * xs[a + o - 1]).sum::<f64>();
            }
            fft.process(seg, spec).unwrap();
            for h in 1..k {
                let v = spec[2 * h] * Complex64::cis(-TAU * (h as f64 * q).fract());
                row[h] = Complex32::new(v.re as f32, v.im as f32);
            }
        },
    );
    let mut amp: Vec<f32> = c.iter().map(|v| v.norm()).collect();
    amp.chunks_mut(k).for_each(|r| r[0] = r[1]); // below the first partial the envelope is flat
    let mut phase: Vec<f64> = c.iter().take(k).map(|v| v.arg() as f64).collect();
    phase.reserve(c.len() - k);
    for i in k..c.len() {
        phase.push(phase[i - k] + (c[i] * c[i - k].conj()).arg() as f64);
    }
    Partials { k, amp, phase, f0: f_src }
}

/// Source frequency that output frequency `f` takes its amplitude from. `r` is F0 out/in.
fn read_position(f: f64, f0_src: f64, r: f64, formant: f64) -> f64 {
    let f = f * 2f64.powf(-formant / 12.0);
    let r = r.min(1.0); // upshifts leave formants alone
    f + f0_src * (1.0 - r) * interp(&WARP, f / r.sqrt())
}

/// Render `x` to `n_out` samples. `f0` (Hz, gap-free) is a function of source time in seconds. `ratio` (F0 out/in),
/// `src` (source time in seconds) and `formant` (semitones) are given per output frame, `frames(n_out, sr)` of each.
pub fn render(x: &[f64], sr: u32, f0: impl Fn(f64) -> f64 + Sync, n_out: usize, ratio: &[f64], src: &[f64], formant: &[f64]) -> Vec<f64> {
    let p = analyse(x, sr, f0);
    let (srf, k, count, last) = (sr as f64, p.k, frames(n_out, sr), p.f0.len() as f64 - 1.001);
    assert!(ratio.len() == count && src.len() == count && formant.len() == count);
    let pos: Vec<f64> = src.iter().map(|s| (s / HOP).clamp(0.0, last)).collect();
    let f0s: Vec<f64> = pos.iter().map(|&q| lerp(&p.f0, q)).collect();
    let f0o: Vec<f64> = f0s.iter().zip(ratio).map(|(f, r)| f * r).collect();
    let low = f0o.iter().copied().fold(f64::MAX, f64::min);
    let n = ((1.05 * srf / low).ceil() as usize).next_power_of_two();
    let half = n / 2;

    // Phase is exact once per source pitch cycle; in between it runs at the measured frequencies, so a stretched
    // breath keeps its natural rate instead of slowing down. At stretch 1 this is the identity.
    let mut cyc = vec![0.0; p.f0.len()];
    for i in 1..cyc.len() {
        cyc[i] = cyc[i - 1] + p.f0[i - 1] * HOP;
    }
    let cycle_at = |c: f64| {
        let i = cyc.partition_point(|&v| v <= c).clamp(1, cyc.len() - 1);
        ((i - 1) as f64 + (c - cyc[i - 1]) / (cyc[i] - cyc[i - 1])).clamp(0.0, last)
    };
    let read = |q: f64, h: usize| {
        let (i, w) = (q as usize * k + h, q.fract());
        p.phase[i] * (1.0 - w) + p.phase[i + k] * w
    };

    // The fundamental's own deviation scales with the pitch ratio, so jitter stays proportional.
    let mut q1 = vec![p.phase[pos[0] as usize * k + 1]; count];
    for i in 1..count {
        let j = (pos[i] - 1.0).clamp(0.0, (p.f0.len() - 2) as f64) as usize;
        let step = |j: usize| p.phase[(j + 1) * k + 1] - p.phase[j * k + 1];
        let w = (pos[i] - 1.0).max(0.0).fract();
        q1[i] = q1[i - 1] + ratio[i] * (step(j) * (1.0 - w) + step((j + 1).min(p.f0.len() - 2)) * w);
    }

    let ifft = RealFftPlanner::new().plan_fft_inverse(n);
    let mut tables = vec![0f32; count * n];
    tables.par_chunks_mut(n).enumerate().for_each_init(
        || (ifft.make_input_vec(), ifft.make_output_vec(), vec![0.0; half]),
        |(spec, wave, amp), (i, table)| {
            let (r, at, fo) = (ratio[i], pos[i], f0o[i]);
            let (row, w) = (at as usize * k, at.fract() as f32);
            let level = |h: usize| (p.amp[row + h] * (1.0 - w) + p.amp[row + k + h] * w) as f64;
            let (mut sum, mut tops) = (0.0, 0);
            for h in 0..half {
                let fh = h as f64 * fo;
                let x = (read_position(fh, f0s[i], r, formant[i]) / f0s[i]).clamp(0.0, k as f64 - 1.001);
                let (j, d) = (x as usize, x.fract());
                amp[h] = if x < k as f64 - 2.0 { level(j) * (1.0 - d) + level(j + 1) * d } else { 0.0 };
                if fh > 14000.0 && fh < 16000.0 {
                    sum += amp[h];
                    tops += 1;
                }
            }
            let top = sum / tops.max(1) as f64;

            let c0 = lerp(&cyc, at).floor();
            let (pa, pb) = (cycle_at(c0), cycle_at(c0 + 1.0));
            let u = if pb > pa { (at - pa) / (pb - pa) } else { 0.0 };
            let (b, a) = ((i + 1).min(count - 1), i.saturating_sub(1));
            let speed = (pos[b] - pos[a]) / (b - a).max(1) as f64;
            let slow = if speed > 1e-6 { 1.0 / speed } else { 1.0 };
            let path = |h: usize| {
                let (ua, ub, uu) = (read(pa, h), read(pb, h), read(at, h));
                let miss = (1.0 - slow) * (ub - ua);
                ua + slow * (uu - ua) + u * (miss - TAU * (miss / TAU).round())
            };
            let base = path(1);
            spec.fill(Complex64::ZERO);
            for h in 1..half {
                let fh = h as f64 * fo;
                if fh >= 0.49 * srf {
                    break;
                }
                let j = (if h <= N_INDEX { h } else { (h as f64 * r + 0.5) as usize }).min(k - 1);
                let a = if fh >= 16000.0 { amp[h].max(top * 10f64.powf(interp(&FILL, fh) / 20.0)) } else { amp[h] };
                spec[h] = Complex64::from_polar(a, h as f64 * q1[i] + path(j) - j as f64 * base);
            }
            ifft.process(spec, wave).unwrap();
            table.iter_mut().zip(wave.iter()).for_each(|(t, v)| *t = (*v * 0.5) as f32);
        },
    );

    // Wavetable playback: one period per frame, cubic in phase, linear between frames.
    let mut phase = 0.0;
    let turns: Vec<f64> = (0..n_out)
        .map(|s| {
            if s > 0 {
                phase += lerp(&f0o, s as f64 / srf / HOP) / srf * n as f64;
            }
            phase
        })
        .collect();
    (0..n_out)
        .into_par_iter()
        .with_min_len(4096)
        .map(|s| {
            let g = s as f64 / srf / HOP;
            let (i, j) = ((g as usize).min(count - 2), turns[s] as usize);
            let (w, c) = (g - i as f64, cubic(turns[s].fract()));
            let (a, b) = (&tables[i * n..][..n], &tables[(i + 1) * n..][..n]);
            (0..4)
                .map(|o| {
                    let m = (j + n + o - 1) & (n - 1);
                    c[o] * ((1.0 - w) * a[m] as f64 + w * b[m] as f64)
                })
                .sum()
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub const SR: u32 = 48000;

    /// A vibrato tone stack and its F0.
    pub fn tone() -> (Vec<f64>, impl Fn(f64) -> f64 + Sync + Copy) {
        let f0 = |t: f64| 180.0 + 12.0 * (TAU * 5.0 * t).sin();
        let mut p = 0.0;
        let x = (0..SR)
            .map(|i| {
                p += f0(i as f64 / SR as f64) / SR as f64;
                (1..60).map(|h| 0.3 / h as f64 * (TAU * h as f64 * p + h as f64).cos()).sum()
            })
            .collect();
        (x, f0)
    }

    #[test]
    fn unedited_is_transparent() {
        let (x, f0) = tone();
        let n = frames(x.len(), SR);
        let src: Vec<f64> = (0..n).map(|i| i as f64 * HOP).collect();
        let y = render(&x, SR, f0, x.len(), &vec![1.0; n], &src, &vec![0.0; n]);
        let r = 2000..x.len() - 2000;
        let (s, e) = r.fold((0.0, 0.0), |(s, e), i| (s + x[i] * x[i], e + (x[i] - y[i]).powi(2)));
        let snr = 10.0 * f64::log10(s / e);
        assert!(snr > 35.0, "SNR {snr:.1} dB");
    }

    #[test]
    fn snaps_and_stretches() {
        let (x, f0) = tone();
        let n_out = 2 * x.len();
        let n = frames(n_out, SR);
        let src: Vec<f64> = (0..n).map(|i| i as f64 * HOP / 2.0).collect();
        let ratio: Vec<f64> = src.iter().map(|&t| 240.0 / f0(t)).collect();
        let y = render(&x, SR, f0, n_out, &ratio, &src, &vec![0.0; n]);
        assert_eq!(y.len(), n_out);
        let level = |f: f64| {
            let c: Complex64 = (SR as usize / 2..SR as usize * 3 / 2).map(|i| y[i] * Complex64::cis(-TAU * f * i as f64 / SR as f64)).sum();
            2.0 * c.norm() / SR as f64
        };
        assert!(level(240.0) > 0.2 && level(180.0) < 0.01, "{} {}", level(240.0), level(180.0));
        assert!(y.iter().all(|v| v.is_finite()));
    }
}
