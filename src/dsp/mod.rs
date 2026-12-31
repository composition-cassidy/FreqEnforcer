//! Signal processing. Engines work on one mono phrase of f64 samples.
pub mod effects;
pub mod lockstep;
pub mod psola;
pub mod ratchet;
pub mod rubberband;
pub mod splice;
pub mod stft;
pub mod turnstile;
pub mod world;

/// Linear read of evenly spaced values, clamped at both ends.
pub fn lerp(v: &[f64], pos: f64) -> f64 {
    let p = pos.clamp(0.0, (v.len() - 1) as f64);
    let i = p as usize;
    let j = (i + 1).min(v.len() - 1);
    v[i] + (v[j] - v[i]) * (p - i as f64)
}

/// Linear interpolation through (x, y) points sorted by x, clamped at both ends.
pub fn interp(pts: &[(f64, f64)], x: f64) -> f64 {
    let k = pts.partition_point(|p| p.0 <= x);
    if k == 0 {
        return pts[0].1;
    }
    if k == pts.len() {
        return pts[k - 1].1;
    }
    let (a, b) = (pts[k - 1], pts[k]);
    a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0)
}

pub fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let h = v.len() / 2;
    if v.len() % 2 == 1 { v[h] } else { (v[h - 1] + v[h]) / 2.0 }
}

/// Centred moving average of width `w`, shrinking at the ends.
pub fn smooth(x: &[f64], w: usize) -> Vec<f64> {
    let mut acc = vec![0.0; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        acc[i + 1] = acc[i] + v;
    }
    let h = w / 2;
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(h), (i + h + 1).min(x.len()));
            (acc[b] - acc[a]) / (b - a) as f64
        })
        .collect()
}
