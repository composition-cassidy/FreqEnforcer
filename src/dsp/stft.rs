//! Hann STFT with 75% overlap. The signal is padded by a whole window, so every sample gets full overlap.
use rayon::prelude::*;
use realfft::RealFftPlanner;
use realfft::num_complex::Complex64;

pub type Frame = Vec<Complex64>;

pub fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos()).collect()
}

/// Frame k is centred on sample `centre(k, n)`.
pub fn centre(k: usize, n: usize) -> f64 {
    (k * n / 4) as f64 - (n / 2) as f64
}

pub fn forward(x: &[f64], n: usize) -> Vec<Frame> {
    let (hop, w) = (n / 4, hann(n));
    let fft = RealFftPlanner::new().plan_fft_forward(n);
    (0..x.len().div_ceil(hop) + 4)
        .into_par_iter()
        .map(|k| {
            let a = (k * hop) as isize - n as isize;
            let at = |i: usize| usize::try_from(a + i as isize).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0);
            let mut seg: Vec<f64> = (0..n).map(|i| at(i) * w[i]).collect();
            let mut out = fft.make_output_vec();
            fft.process(&mut seg, &mut out).unwrap();
            out
        })
        .collect()
}

pub fn inverse(frames: Vec<Frame>, n: usize, len: usize) -> Vec<f64> {
    let (hop, w) = (n / 4, hann(n));
    let fft = RealFftPlanner::new().plan_fft_inverse(n);
    let segs: Vec<Vec<f64>> = frames
        .into_par_iter()
        .map(|mut f| {
            f[0].im = 0.0;
            f[n / 2].im = 0.0;
            let mut out = fft.make_output_vec();
            fft.process(&mut f, &mut out).unwrap();
            out
        })
        .collect();
    let mut y = vec![0.0; len + 2 * n];
    for (k, s) in segs.iter().enumerate() {
        for i in 0..n {
            if let Some(v) = y.get_mut(k * hop + i) {
                *v += s[i] * w[i];
            }
        }
    }
    y[n..n + len].iter().map(|v| v / (1.5 * n as f64)).collect() // squared Hann at 75% overlap sums to 1.5
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        let x: Vec<f64> = (0..5000).map(|i| ((i * i) as f64 * 0.001).sin()).collect();
        let y = super::inverse(super::forward(&x, 1024), 1024, x.len());
        assert!(x.iter().zip(&y).all(|(a, b)| (a - b).abs() < 1e-9));
    }
}
