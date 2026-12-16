//! WORLD vocoder (vendored C++): F0 tracking for the whole app, and the WORLD pitch engine.
use super::lerp;
use std::ffi::c_int;

#[repr(C)]
struct HarvestOption {
    f0_floor: f64,
    f0_ceil: f64,
    frame_period: f64,
}
#[repr(C)]
struct CheapTrickOption {
    q1: f64,
    f0_floor: f64,
    fft_size: c_int,
}
#[repr(C)]
struct D4COption {
    threshold: f64,
}

#[rustfmt::skip]
unsafe extern "C" {
    fn Harvest(x: *const f64, n: c_int, fs: c_int, o: *const HarvestOption, t: *mut f64, f0: *mut f64);
    fn GetSamplesForHarvest(fs: c_int, n: c_int, period: f64) -> c_int;
    fn StoneMask(x: *const f64, n: c_int, fs: c_int, t: *const f64, f0: *const f64, len: c_int, out: *mut f64);
    fn InitializeCheapTrickOption(fs: c_int, o: *mut CheapTrickOption);
    fn GetFFTSizeForCheapTrick(fs: c_int, o: *const CheapTrickOption) -> c_int;
    fn CheapTrick(x: *const f64, n: c_int, fs: c_int, t: *const f64, f0: *const f64, len: c_int, o: *const CheapTrickOption, sp: *mut *mut f64);
    fn D4C(x: *const f64, n: c_int, fs: c_int, t: *const f64, f0: *const f64, len: c_int, fft: c_int, o: *const D4COption, ap: *mut *mut f64);
    fn Synthesis(f0: *const f64, len: c_int, sp: *const *const f64, ap: *const *const f64, fft: c_int, period: f64, fs: c_int, n: c_int, y: *mut f64);
}

/// Seconds between F0 frames, everywhere in the app.
pub const FRAME: f64 = 0.005;
const FLOOR: f64 = 55.0;
const CEIL: f64 = 1100.0;

/// F0 in Hz every FRAME seconds, 0 where unvoiced.
pub fn track_f0(x: &[f64], sr: u32) -> Vec<f64> {
    if x.len() < sr as usize / 20 {
        return vec![0.0; (x.len() as f64 / sr as f64 / FRAME) as usize + 1];
    }
    let (n, fs) = (x.len() as c_int, sr as c_int);
    let opt = HarvestOption { f0_floor: FLOOR, f0_ceil: CEIL, frame_period: FRAME * 1000.0 };
    // SAFETY: all buffers have the lengths the library asks for and outlive the calls.
    unsafe {
        let len = GetSamplesForHarvest(fs, n, opt.frame_period);
        let (mut t, mut f, mut out) = (vec![0.0; len as usize], vec![0.0; len as usize], vec![0.0; len as usize]);
        Harvest(x.as_ptr(), n, fs, &opt, t.as_mut_ptr(), f.as_mut_ptr());
        StoneMask(x.as_ptr(), n, fs, t.as_ptr(), f.as_ptr(), len, out.as_mut_ptr());
        out
    }
}

/// Resynthesise with F0 multiplied by `ratio` and the envelope shifted by `formant` semitones; both per F0 frame.
pub fn shift(x: &[f64], sr: u32, f0: &[f64], ratio: &[f64], formant: &[f64]) -> Vec<f64> {
    let (n, fs, len) = (x.len() as c_int, sr as c_int, f0.len() as c_int);
    // CheapTrick yields NaN where a band is exactly empty (band-limited files), so add dither at -100 dBFS
    let mut seed = 1u32;
    let dither = |v: &f64| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        v + 2e-5 * (seed as f64 / u32::MAX as f64 - 0.5)
    };
    let x: Vec<f64> = x.iter().map(dither).collect();
    let t: Vec<f64> = (0..f0.len()).map(|i| i as f64 * FRAME).collect();
    // SAFETY: rows hold fft/2+1 values each, as CheapTrick, D4C and Synthesis require.
    unsafe {
        let mut opt = CheapTrickOption { q1: 0.0, f0_floor: 0.0, fft_size: 0 };
        InitializeCheapTrickOption(fs, &mut opt);
        opt.f0_floor = FLOOR;
        opt.fft_size = GetFFTSizeForCheapTrick(fs, &opt);
        let bins = opt.fft_size as usize / 2 + 1;
        let (mut sp, mut ap) = (vec![0.0f64; bins * f0.len()], vec![0.0f64; bins * f0.len()]);
        let rows = |m: &mut Vec<f64>| m.chunks_mut(bins).map(|r| r.as_mut_ptr()).collect::<Vec<_>>();
        let (mut sp_rows, mut ap_rows) = (rows(&mut sp), rows(&mut ap));
        CheapTrick(x.as_ptr(), n, fs, t.as_ptr(), f0.as_ptr(), len, &opt, sp_rows.as_mut_ptr());
        D4C(x.as_ptr(), n, fs, t.as_ptr(), f0.as_ptr(), len, opt.fft_size, &D4COption { threshold: 0.85 }, ap_rows.as_mut_ptr());
        for (i, row) in sp.chunks_mut(bins).enumerate() {
            if formant[i] != 0.0 {
                let (k, src) = (2f64.powf(-formant[i] / 12.0), row.to_vec());
                row.iter_mut().enumerate().for_each(|(b, v)| *v = lerp(&src, b as f64 * k));
            }
        }
        let f_out: Vec<f64> = f0.iter().zip(ratio).map(|(f, r)| f * r).collect();
        let (sp_rows, ap_rows) = (rows(&mut sp), rows(&mut ap));
        let mut y = vec![0.0; x.len()];
        Synthesis(f_out.as_ptr(), len, sp_rows.as_ptr().cast(), ap_rows.as_ptr().cast(), opt.fft_size, FRAME * 1000.0, fs, n, y.as_mut_ptr());
        y
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn survives_digital_silence() {
        let sr = 44100u32;
        let mut x = vec![0.0; sr as usize];
        for i in 15000..30000 {
            x[i] = (1..20).map(|h| 0.2 / h as f64 * (std::f64::consts::TAU * 200.0 * (h * i) as f64 / sr as f64).cos()).sum();
        }
        let f0 = super::track_f0(&x, sr);
        let y = super::shift(&x, sr, &f0, &vec![1.0; f0.len()], &vec![0.0; f0.len()]);
        let bad = y.iter().filter(|v| !v.is_finite()).count();
        assert_eq!(bad, 0);
        let rms = |x: &[f64]| (x[18000..27000].iter().map(|v| v * v).sum::<f64>() / 9000.0).sqrt();
        assert!((rms(&y) / rms(&x) - 1.0).abs() < 0.15, "{} {}", rms(&y), rms(&x));
    }
}
