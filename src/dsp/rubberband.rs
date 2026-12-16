//! Rubber Band (vendored C++), R3 "finer" engine, offline with a key-frame map.
use std::ffi::{c_int, c_uint, c_void};

#[rustfmt::skip]
unsafe extern "C" {
    fn rubberband_new(sr: c_uint, ch: c_uint, opt: c_int, time: f64, pitch: f64) -> *mut c_void;
    fn rubberband_delete(s: *mut c_void);
    fn rubberband_set_expected_input_duration(s: *mut c_void, n: c_uint);
    fn rubberband_set_max_process_size(s: *mut c_void, n: c_uint);
    fn rubberband_set_key_frame_map(s: *mut c_void, n: c_uint, from: *mut c_uint, to: *mut c_uint);
    fn rubberband_study(s: *mut c_void, x: *const *const f32, n: c_uint, last: c_int);
    fn rubberband_process(s: *mut c_void, x: *const *const f32, n: c_uint, last: c_int);
    fn rubberband_available(s: *mut c_void) -> c_int;
    fn rubberband_retrieve(s: *mut c_void, y: *const *mut f32, n: c_uint) -> c_uint;
}

const ENGINE_FINER: c_int = 0x2000_0000;
const THREADING_NEVER: c_int = 0x0001_0000;
const BLOCK: usize = 1024;

/// `anchors`: (output sample, source sample) pairs, rising in both.
pub fn stretch(x: &[f64], sr: u32, n_out: usize, anchors: &[(f64, f64)]) -> Vec<f64> {
    let x: Vec<f32> = x.iter().map(|&v| v as f32).collect();
    let (mut from, mut to): (Vec<c_uint>, Vec<c_uint>) = (vec![], vec![]);
    for &(o, s) in anchors {
        let (o, s) = (o.round() as c_uint, s.round() as c_uint);
        if s > *from.last().unwrap_or(&0) && o > *to.last().unwrap_or(&0) && (s as usize) < x.len() {
            from.push(s);
            to.push(o);
        }
    }
    let mut y: Vec<f32> = Vec::with_capacity(n_out + BLOCK);
    // SAFETY: the handle is created, used and freed here; every pointer covers the sample count passed with it.
    unsafe {
        let s = rubberband_new(sr, 1, ENGINE_FINER | THREADING_NEVER, n_out as f64 / x.len() as f64, 1.0);
        rubberband_set_expected_input_duration(s, x.len() as c_uint);
        rubberband_set_max_process_size(s, BLOCK as c_uint);
        if !from.is_empty() {
            rubberband_set_key_frame_map(s, from.len() as c_uint, from.as_mut_ptr(), to.as_mut_ptr());
        }
        let blocks = x.len().div_ceil(BLOCK);
        for (i, b) in x.chunks(BLOCK).enumerate() {
            rubberband_study(s, &b.as_ptr(), b.len() as c_uint, (i + 1 == blocks) as c_int);
        }
        for (i, b) in x.chunks(BLOCK).enumerate() {
            rubberband_process(s, &b.as_ptr(), b.len() as c_uint, (i + 1 == blocks) as c_int);
            while let n @ 1.. = rubberband_available(s) {
                let at = y.len();
                y.resize(at + n as usize, 0.0);
                let got = rubberband_retrieve(s, &y[at..].as_mut_ptr(), n as c_uint);
                y.truncate(at + got as usize);
                if got == 0 {
                    break;
                }
            }
        }
        rubberband_delete(s);
    }
    y.resize(n_out, 0.0);
    y.into_iter().map(f64::from).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn follows_key_frames() {
        let sr = 44100;
        let mut x = vec![0.0; sr];
        x[22050..22100].fill(0.8); // a click halfway must land on its key frame
        let y = super::stretch(&x, sr as u32, 66150, &[(44100.0, 22050.0)]);
        let peak = (0..y.len()).max_by(|&a, &b| y[a].abs().total_cmp(&y[b].abs())).unwrap();
        assert!(y.len() == 66150 && (peak as f64 - 44100.0).abs() < 900.0, "{peak}");
    }
}
