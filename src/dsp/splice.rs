//! Mono+ and Speech+ stretchers, ported from the improved engines of the "Vegas Pitch Sampler" re-creation.
//! The originals take one stretch factor; these follow any rising map between output and source samples.
use super::{lerp, median};
use rayon::prelude::*;
use std::collections::HashMap;
use std::f64::consts::PI;

const HOP: usize = 128;

fn at(x: &[f64], i: i64) -> f64 {
    usize::try_from(i).ok().and_then(|i| x.get(i)).copied().unwrap_or(0.0)
}

/// Normalised match of the `w` samples around `c` with the same span one lag earlier, for lags lo..=hi.
fn similarity(x: &[f64], c: i64, lo: usize, hi: usize, w: usize) -> Vec<f32> {
    let a = c - w as i64 / 2;
    let seg: Vec<f32> = (0..w).map(|i| at(x, a + i as i64) as f32).collect();
    let refs: Vec<f32> = (0..w + hi - lo).map(|i| at(x, a - hi as i64 + i as i64) as f32).collect();
    let sq = |v: f32| v as f64 * v as f64;
    let es: f64 = seg.iter().map(|&v| sq(v)).sum();
    let mut er: f64 = refs[..w].iter().map(|&v| sq(v)).sum();
    let mut s = vec![0.0; hi - lo + 1];
    for k in 0..=hi - lo {
        let mut q = [0f32; 8];
        let (r8, g8) = (refs[k..k + w].chunks_exact(8), seg.chunks_exact(8));
        let tail: f32 = r8.remainder().iter().zip(g8.remainder()).map(|(r, g)| r * g).sum();
        for (r, g) in r8.zip(g8) {
            for j in 0..8 {
                q[j] += r[j] * g[j];
            }
        }
        let d = q.iter().sum::<f32>() + tail;
        s[hi - lo - k] = (2.0 * d as f64 / (er.max(0.0) + es + 1e-9)) as f32;
        if k < hi - lo {
            er += sq(refs[k + w]) - sq(refs[k]);
        }
    }
    s
}

/// Offset of a parabola's top from its middle sample.
fn vertex(a: f64, b: f64, c: f64) -> f64 {
    let q = a - 2.0 * b + c;
    if q < -1e-9 { (0.5 * (a - c) / q).clamp(-0.5, 0.5) } else { 0.0 }
}

/// Fractional periods down to 40 Hz, plus a 0..1 "has a pitch" value, per HOP.
fn periods(x: &[f64], sr: u32) -> (Vec<f64>, Vec<f64>) {
    let k = sr as f64 / 44100.0;
    let (lo, hi, w) = ((32.0 * k) as usize, (1110.0 * k) as usize, (1400.0 * k) as usize);
    let raw: Vec<(f64, bool)> = (0..x.len().div_ceil(HOP))
        .into_par_iter()
        .map(|c| {
            let s = similarity(x, (c * HOP) as i64, lo, hi, w);
            let peaks: Vec<usize> = (1..s.len() - 1).filter(|&i| s[i] >= s[i - 1] && s[i] >= s[i + 1]).collect();
            let best = peaks.iter().map(|&i| s[i]).fold(0.0, f32::max);
            match peaks.iter().find(|&&i| best > 0.5 && s[i] >= 0.88 * best) {
                Some(&i) => ((lo + i) as f64 + vertex(s[i - 1] as f64, s[i] as f64, s[i + 1] as f64), true),
                None => (100.0 * k, false),
            }
        })
        .collect();
    let n = raw.len();
    let (mut t, mut grown) = (vec![0.0; n], vec![0.0; n]);
    for i in 0..n {
        // the median fixes octave slips; pitched areas grow by 3 hops so attacks are kept
        let near = |r: usize| &raw[i.saturating_sub(r)..(i + r + 1).min(n)];
        let mut m: Vec<f64> = near(4).iter().filter(|r| r.1).map(|r| r.0).collect();
        t[i] = raw[i].0;
        if !m.is_empty() {
            m.sort_by(f64::total_cmp);
            let md = m[m.len() / 2];
            if !raw[i].1 || (raw[i].0 / md - 1.0).abs() > 0.2 {
                t[i] = md;
            }
        }
        grown[i] = near(3).iter().any(|r| r.1) as u8 as f64;
    }
    let voiced = (0..n as i64).map(|i| (-2..=2).map(|j| grown[(i + j).clamp(0, n as i64 - 1) as usize] / 5.0).sum()).collect();
    (t, voiced)
}

/// One mark per period: where the cycle's short-term energy peaks, then locked to its neighbour by waveform match.
fn marks(x: &[f64], t: &[f64]) -> Vec<f64> {
    let n = (0.25 * median(&mut t.to_vec())) as usize | 1;
    let w: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * (i + 1) as f64 / (n + 1) as f64).cos()).collect();
    let sum: f64 = w.iter().sum();
    let e: Vec<f64> = (0..x.len())
        .into_par_iter()
        .with_min_len(4096)
        .map(|i| (0..n).map(|j| w[j] / sum * at(x, (i + j) as i64 - n as i64 / 2).powi(2)).sum())
        .collect();
    let period = |m: i64| t[(m as usize / HOP).min(t.len() - 1)];
    let m0 = (0..e.len()).max_by(|&a, &b| e[a].total_cmp(&e[b]).then(b.cmp(&a))).unwrap() as i64;
    let mut a = vec![m0];
    for d in [1, -1] {
        let mut m = m0;
        loop {
            let p = period(m);
            let (u, v) = (m + d * (p * 0.85) as i64, m + d * (p * 1.15) as i64);
            let (u, v) = (u.min(v), u.max(v));
            if u < 0 || v >= x.len() as i64 {
                break;
            }
            let top = (u..=v).map(|i| e[i as usize]).fold(1e-9, f64::max);
            let score = |i: i64| e[i as usize] / top - 2.0 * (((i - m) as f64 - d as f64 * p) / p).powi(2);
            m = (u..=v).max_by(|&a, &b| score(a).total_cmp(&score(b)).then(b.cmp(&a))).unwrap();
            a.push(m);
        }
    }
    a.sort();
    let mut m: Vec<f64> = a.iter().map(|&v| v as f64).collect();
    for j in 1..m.len() {
        let t = period(a[j]);
        let (r, h) = (((t * 0.12) as i64).max(3), (t * 0.6) as i64);
        let (p0, c0) = (m[j - 1].round() as i64, (m[j - 1] + t).round() as i64);
        let c: Vec<f64> = (-r..=r)
            .map(|q| {
                let (mut n, mut e) = (0.0, 1e-9);
                for i in -h..=h {
                    let (u, w) = (at(x, p0 + i), at(x, c0 + q + i));
                    n += u * w;
                    e += w * w + u * u;
                }
                2.0 * n / e
            })
            .collect();
        let b = (0..c.len()).max_by(|&a, &b| c[a].total_cmp(&c[b]).then(b.cmp(&a))).unwrap();
        if c[b] < 0.5 {
            continue;
        }
        let f = if b > 0 && b < c.len() - 1 { vertex(c[b - 1], c[b], c[b + 1]) } else { 0.0 };
        let locked = (c0 + b as i64 - r) as f64 + f + (m[j - 1] - p0 as f64);
        if (locked - m[j]).abs() < 0.35 * t {
            m[j] = locked + 0.03 * (m[j] - locked); // slow pull back to the energy peak
        }
    }
    m
}

fn kaiser(d: f64, half: f64) -> f64 {
    if d.abs() >= half {
        return 0.0;
    }
    let i0 = |v: f64| {
        let (mut t, mut r) = (1.0, 1.0);
        for i in 1..40 {
            t *= v * v / 4.0 / (i * i) as f64;
            r += t;
        }
        r
    };
    let u = PI * d;
    (if u.abs() < 1e-9 { 1.0 } else { u.sin() / u }) * i0(8.0 * (1.0 - d * d / half / half).sqrt()) / i0(8.0)
}

/// Mono+: pitch-synchronous pulses that morph from cycle to cycle; breaths and consonants go through Speech+.
/// `src_at` maps an output sample to a source sample and `out_at` is its inverse.
pub fn mono_plus(x: &[f64], sr: u32, n_out: usize, src_at: impl Fn(f64) -> f64, out_at: impl Fn(f64) -> f64) -> Vec<f64> {
    const H: i64 = 12;
    let (t, voiced) = periods(x, sr);
    let a = marks(x, &t);
    let period = |s: f64| t[((s / HOP as f64) as usize).min(t.len() - 1)];
    let mut out = vec![0.0; n_out];
    let (mut j, mut o) = (0, out_at(a[0]));
    while o > period(a[0]) {
        o -= period(a[0]);
    }
    while o < n_out as f64 + t[t.len() - 1] {
        // Each output pulse blends the two source pulses either side of the nominal source time, so a stretched
        // note glides from cycle to cycle instead of repeating one and jumping.
        let s = src_at(o);
        while j + 1 < a.len() && a[j + 1] <= s {
            j += 1;
        }
        let j2 = (j + 1).min(a.len() - 1);
        let f = if j2 > j { ((s - a[j]) / (a[j2] - a[j])).clamp(0.0, 1.0) } else { 0.0 };
        let step = (1.0 - f) * period(a[j]) + f * period(a[j2]);
        let (flat, end, start, full) = (0.35 * step, 0.9 * step, -0.65 * step, -0.1 * step);
        let m = o.floor();
        let taps = [(a[j], 1.0 - f), (a[j2], f)].map(|(mark, gain)| {
            let pos = mark - (o - m); // sub-sample placement of both pulses
            let p0 = pos.floor();
            let k: Vec<f64> = (0..2 * H).map(|q| gain * kaiser((q - H + 1) as f64 - (pos - p0), H as f64)).collect();
            (p0 as i64, k, gain)
        });
        for i in start.ceil() as i64..=end as i64 + 1 {
            let Some(y) = usize::try_from(m as i64 + i).ok().and_then(|k| out.get_mut(k)) else { continue };
            let u = i as f64 - (o - m);
            let w = if u < full {
                (u - start) / (full - start)
            } else if u > flat {
                1.0 - (u - flat) / (end - flat)
            } else {
                1.0
            };
            if w > 0.0 {
                let w = 0.5 - 0.5 * (PI * w.min(1.0)).cos(); // flat over the pulse, neighbours still sum to 1
                for (p0, k, _) in taps.iter().filter(|t| t.2 > 0.0) {
                    *y += w * k.iter().enumerate().map(|(q, k)| k * at(x, p0 + i + q as i64 - H + 1)).sum::<f64>();
                }
            }
        }
        o += step;
    }
    let dry = speech_plus(x, sr, n_out, &src_at); // breaths, consonants, noise: the original audio, not a made-up pitch
    for (i, y) in out.iter_mut().enumerate() {
        let g = lerp(&voiced, src_at(i as f64) / HOP as f64);
        *y = g * *y + (1.0 - g) * dry[i];
    }
    out
}

/// Speech+: two read heads a whole number of periods apart, with a blend that slides from the first to the second
/// and then hands over. Noisy audio gets short crossfades instead, and attacks are never blended if that can wait.
pub fn speech_plus(x: &[f64], sr: u32, n_out: usize, src_at: impl Fn(f64) -> f64) -> Vec<f64> {
    const B: usize = 128;
    let k = sr as f64 / 44100.0;
    let (lo, hi, w) = ((200.0 * k) as usize, (510.0 * k) as usize, (700.0 * k) as usize);
    let e: Vec<f64> = x.chunks(B).map(|c| c.iter().map(|v| v * v).sum()).collect();
    let top = e.iter().copied().fold(0.0, f64::max);
    let attacks: Vec<i64> = (0..e.len()) // sudden 4x energy jumps
        .filter(|&i| e[i] > 1e-3 * top && e[i] > 4.0 * e[i.saturating_sub(6)..i].iter().copied().fold(0.0, f64::max))
        .map(|i| (i * B) as i64)
        .collect();
    let has_attack = |a: i64, b: i64| attacks.get(attacks.partition_point(|&v| v < a - 128)).is_some_and(|&v| v < b);
    let mut memo: HashMap<i64, (i64, f64)> = HashMap::new();
    let mut lag = |src: i64| {
        let key = (src + 16).div_euclid(32);
        *memo.entry(key).or_insert_with(|| {
            let s = similarity(x, key * 32, lo, hi, w);
            let best = s.iter().copied().fold(f32::MIN, f32::max);
            let mut j = s.iter().position(|&v| v >= best - 0.03 * best.abs()).unwrap_or(0);
            while j + 1 < s.len() && s[j + 1] > s[j] {
                j += 1;
            }
            ((lo + j) as i64, s[j].clamp(0.0, 1.0) as f64)
        })
    };
    let (mut src, mut off, mut f, mut df, mut r) = (src_at(0.0).round() as i64, 0i64, 0.0, 0.0, 1.0);
    (0..n_out)
        .map(|o| {
            let now = src_at(o as f64);
            let slope = src_at(o as f64 + 1.0) - now;
            let err = now - src as f64;
            if off == 0 && ((1.0 - slope).abs() > 1e-9 || err.abs() > lo as f64) {
                let (t, matched) = lag(src);
                let tf = t as f64;
                // the direction a hand-over must go: back when slowed down, forward when sped up
                let dir = if err.abs() > tf { err.signum() } else if slope < 1.0 { -1.0 } else { 1.0 };
                let (behind, rho) = (dir * err, (1.0 - slope).abs().max(1e-3));
                let k0 = (rho - 1e-9).ceil().max(1.0);
                r = matched;
                let (mut m, mut n) = (((r - 0.6) / 0.3).clamp(0.0, 1.0), k0);
                if behind > tf {
                    m = 0.0;
                    n = k0.max((behind / tf + rho).round()); // catching up after waiting out an attack
                }
                let span = tf + m * ((n * tf / rho).min(8.0 * tf) - tf);
                let jump = n as i64 * t;
                if behind >= n * tf / 2.0 - rho * span / 2.0
                    && (behind >= 1800.0 * k || !has_attack(src - jump - 128, src + jump + span as i64 + 128))
                {
                    (off, f, df) = (dir as i64 * jump, 0.0, 1.0 / span);
                }
            }
            let y = if off != 0 {
                f = f64::min(1.0, f + df);
                let g = 1.0 / (f * f + (1.0 - f) * (1.0 - f) + 2.0 * f * (1.0 - f) * r).sqrt(); // no level dip on noise
                g * ((1.0 - f) * at(x, src) + f * at(x, src + off))
            } else {
                at(x, src)
            };
            if off != 0 && f >= 1.0 {
                src += off;
                off = 0;
            }
            src += 1;
            y
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::dsp::world::track_f0;
    use std::f64::consts::TAU;

    #[test]
    fn stretch_keeps_pitch_and_follows_the_map() {
        let sr = 44100u32;
        let x: Vec<f64> = (0..sr)
            .map(|i| (1..20).map(|h| 0.2 / h as f64 * (TAU * 150.3 * (h * i) as f64 / sr as f64).cos()).sum())
            .collect();
        let n = 66150; // 1x for half a second, then 2x
        let src = |o: f64| if o < 22050.0 { o } else { 22050.0 + (o - 22050.0) / 2.0 };
        let out = |s: f64| if s < 22050.0 { s } else { 22050.0 + (s - 22050.0) * 2.0 };
        for y in [super::mono_plus(&x, sr, n, src, out), super::speech_plus(&x, sr, n, src)] {
            assert_eq!(y.len(), n);
            let f = track_f0(&y, sr);
            assert!(f[50..250].iter().all(|f| (f - 150.3).abs() < 1.0));
            let rms = (y[30000..60000].iter().map(|v| v * v).sum::<f64>() / 30000.0).sqrt();
            let want = (x[..22050].iter().map(|v| v * v).sum::<f64>() / 22050.0).sqrt();
            assert!((rms / want - 1.0).abs() < 0.1, "{rms} {want}");
        }
    }
}
