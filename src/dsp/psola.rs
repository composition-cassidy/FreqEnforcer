//! TD-PSOLA the way Praat does it: pulses found by cross-correlation from the loudest point of each voiced stretch,
//! then Hann bells moved to the new pulse times. Everything unvoiced is copied as it is.
use super::world::FRAME;
use std::f64::consts::PI;

pub(super) fn at(x: &[f64], i: i64) -> f64 {
    usize::try_from(i).ok().and_then(|i| x.get(i)).copied().unwrap_or(0.0)
}

/// Best match of the `w`-wide window around `t` with one centred in `lo..hi`: (position, correlation, peak level).
fn best_match(x: &[f64], t: f64, w: f64, lo: f64, hi: f64) -> (f64, f64, f64) {
    let (h, c) = ((w / 2.0) as i64, t.round() as i64);
    let corr = |p: i64| {
        let (mut ab, mut aa, mut bb) = (0.0, 1e-12, 1e-12);
        for i in -h..=h {
            let (a, b) = (at(x, c + i), at(x, p + i));
            ab += a * b;
            aa += a * a;
            bb += b * b;
        }
        ab / f64::sqrt(aa * bb)
    };
    let (a, b) = (lo.ceil() as i64, hi.floor() as i64);
    let Some((p, r)) = (a..=b).map(|p| (p, corr(p))).max_by(|u, v| u.1.total_cmp(&v.1)) else { return (t, -1.0, 0.0) };
    let (l, n) = (corr(p - 1), corr(p + 1));
    let q = l - 2.0 * r + n;
    let d = if q < -1e-12 { (0.5 * (l - n) / q).clamp(-0.5, 0.5) } else { 0.0 };
    (p as f64 + d + t - c as f64, r, (-h..=h).map(|i| at(x, p + i).abs()).fold(0.0, f64::max))
}

/// Pulse positions (samples) of each voiced stretch.
pub fn pulses(x: &[f64], sr: f64, f0: &[f64]) -> Vec<Vec<f64>> {
    let loudest = x.iter().fold(0.0, |m: f64, v| m.max(v.abs()));
    let frame = FRAME * sr;
    let mut out = vec![];
    let mut i = 0;
    while i < f0.len() {
        let end = f0[i..].iter().position(|&f| f <= 0.0).map_or(f0.len(), |n| i + n);
        if end > i + 1 {
            let (left, right) = (i as f64 * frame, (end - 1) as f64 * frame);
            let period = |t: f64| sr / f0[((t / frame).round() as usize).clamp(i, end - 1)];
            let mid = (left + right) / 2.0;
            let half = period(mid) / 2.0;
            let start = ((mid - half) as i64..=(mid + half) as i64).max_by(|&a, &b| at(x, a).abs().total_cmp(&at(x, b).abs()));
            let start = start.unwrap_or(mid as i64) as f64;
            let mut marks = vec![start];
            for dir in [-1.0, 1.0] {
                let (mut t, mut added) = (start, start);
                loop {
                    let p = period(t);
                    let (a, b) = (t + dir * 0.8 * p, t + dir * 1.25 * p);
                    let (next, r, peak) = best_match(x, t, p, a.min(b), a.max(b));
                    t = if r < 0.0 { t + dir * p } else { next };
                    let inside = t >= left && t <= right;
                    let strong = if inside { r > 0.3 && peak > 0.01 * loudest } else { r > 0.7 && peak > 0.0233 * loudest };
                    if strong && (t - added).abs() > 0.8 * p && t >= 0.0 && t < x.len() as f64 {
                        marks.push(t);
                        added = t;
                    }
                    if !inside {
                        break;
                    }
                }
            }
            marks.sort_by(f64::total_cmp);
            // a hole longer than 20 ms is not voicing
            out.extend(marks.chunk_by(|a, b| b - a < 0.02 * sr).filter(|c| c.len() > 2).map(<[f64]>::to_vec));
        }
        i = end + 1;
    }
    out
}

/// `f0` (0 = unvoiced), `ratio` (F0 out/in) and `formant` (semitones) are given per F0 frame.
pub fn shift(x: &[f64], sr: u32, f0: &[f64], ratio: &[f64], formant: &[f64]) -> Vec<f64> {
    let sr = sr as f64;
    let frame = |t: f64| ((t / sr / FRAME).round() as usize).min(f0.len() - 1);
    let mut y = vec![0.0; x.len()];
    let mut flat = vec![1.0; x.len()]; // gain of the untouched copy
    for m in pulses(x, sr, f0) {
        let last = m[m.len() - 1];
        let mut targets = vec![m[0]];
        let nearest = |j: &mut usize, t: f64| {
            while *j + 1 < m.len() && (m[*j + 1] - t).abs() < (m[*j] - t).abs() {
                *j += 1;
            }
        };
        // Steps are the source's own pulse gaps divided by the ratio, so a ratio of 1 gives back the source pulses.
        let (mut t, mut j) = (m[0], 0);
        loop {
            nearest(&mut j, t);
            t += (m[(j + 1).min(m.len() - 1)] - m[j.min(m.len() - 2)]) / ratio[frame(t)];
            if t > last + 0.5 {
                break;
            }
            targets.push(t);
        }
        let mut j = 0;
        for (i, &t) in targets.iter().enumerate() {
            nearest(&mut j, t);
            let mut wl = if j == 0 { m[1] - m[0] } else { m[j] - m[j - 1] };
            let mut wr = if j + 1 == m.len() { m[j] - m[j - 1] } else { m[j + 1] - m[j] };
            if i > 0 {
                wl = wl.min(t - targets[i - 1]);
            } else {
                for s in (t - wl).max(0.0) as usize..x.len().min(t as usize + 1) {
                    flat[s] *= 0.5 + 0.5 * (PI * ((s as f64 - t + wl) / wl).clamp(0.0, 1.0)).cos();
                }
            }
            if let Some(next) = targets.get(i + 1) {
                wr = wr.min(next - t);
                flat[t.ceil() as usize..x.len().min(next.ceil() as usize)].fill(0.0);
            } else {
                for s in t.ceil() as usize..x.len().min((t + wr) as usize + 1) {
                    flat[s] *= 0.5 - 0.5 * (PI * ((s as f64 - t) / wr).clamp(0.0, 1.0)).cos();
                }
            }
            let k = 2f64.powf(formant[frame(t)] / 12.0);
            for s in (t - wl).ceil().max(0.0) as i64..=((t + wr) as i64).min(x.len() as i64 - 1) {
                let u = s as f64 - t;
                let w = 0.5 + 0.5 * (PI * (if u < 0.0 { u / wl } else { u / wr })).cos();
                // shortcut: bells sit on whole samples and formant reads are linear, upgrade to sinc reads if dull
                let v = if k == 1.0 {
                    at(x, s - (t - m[j]).round() as i64)
                } else {
                    let p = m[j] + u * k;
                    at(x, p.floor() as i64) * (1.0 - (p - p.floor())) + at(x, p.floor() as i64 + 1) * (p - p.floor())
                };
                y[s as usize] += w * v;
            }
        }
    }
    y.iter().zip(x).zip(&flat).map(|((y, x), g)| y + g * x).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn unedited_is_nearly_transparent_and_shift_lands() {
        let sr = 44100;
        let x: Vec<f64> = (0..sr)
            .map(|i| (1..20).map(|h| 0.3 / h as f64 * (std::f64::consts::TAU * 150.0 * (h * i) as f64 / sr as f64).cos()).sum())
            .collect();
        let f0 = vec![150.0; 201];
        let y = super::shift(&x, sr as u32, &f0, &vec![1.0; 201], &vec![0.0; 201]);
        let (s, e) = x.iter().zip(&y).fold((0.0, 0.0), |(s, e), (a, b)| (s + a * a, e + (a - b).powi(2)));
        assert!(10.0 * f64::log10(s / e) > 25.0, "{}", 10.0 * f64::log10(s / e));
        let up = super::shift(&x, sr as u32, &f0, &vec![1.5; 201], &vec![0.0; 201]);
        let f = super::super::world::track_f0(&up, sr as u32);
        assert!((f[100] - 225.0).abs() < 1.5, "{}", f[100]);
    }
}
