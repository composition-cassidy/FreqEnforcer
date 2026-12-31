//! Ratchet, a pitch engine that plays the recording like a tape and slips by whole pitch cycles.
//!
//! The tape runs at the pitch ratio. Once it is ahead of the clock it steps back a cycle, and once it is a whole cycle
//! late it skips one. Nothing is filtered or rebuilt, so formants move with the pitch and every wobble that the ratio
//! does not follow stays in the voice: the classic hard-tune sound.
use super::psola::at;
use super::{lerp, world::FRAME};
use rayon::prelude::*;
use std::f64::consts::PI;

/// Length of the splice between cycles, in seconds of recording.
const SPLICE: f64 = 0.000467;

/// `x` at the fractional position `p`, through an eight-tap sinc with a Blackman-Harris window.
fn read(x: &[f64], p: f64) -> f64 {
    let (i, d) = (p.floor(), p - p.floor());
    if d < 1e-9 {
        return at(x, i as i64);
    }
    (-3..=4)
        .map(|k| {
            let u = PI * (d - k as f64);
            let w = 0.35875 + 0.48829 * (u / 4.0).cos() + 0.14128 * (u / 2.0).cos() + 0.01168 * (u * 0.75).cos();
            at(x, i as i64 + k) * w * u.sin() / u
        })
        .sum()
}

/// `f0` (Hz, gap-free) is a function of time in seconds, `ratio` (F0 out/in) is given per FRAME.
// shortcut: no low-pass before shifting up, so what lies above sr/2/ratio folds back down; add one if breath turns harsh at +12.
pub fn shift(x: &[f64], sr: u32, f0: impl Fn(f64) -> f64, ratio: &[f64]) -> Vec<f64> {
    let sr = sr as f64;
    let splice = (SPLICE * sr).round();
    // `done` is how far the splice from `old` to `tape` has come
    let (mut tape, mut old, mut done) = (0.0, 0.0, 1.0f64);
    let path: Vec<(f64, f64, f64)> = (0..x.len())
        .map(|i| {
            let now = i as f64;
            if done >= 1.0 {
                let cycle = sr / f0(tape / sr);
                let late = ((now - tape) / cycle).floor(); // whole cycles; -1 when ahead of the clock
                if late != 0.0 {
                    (old, tape, done) = (tape, tape + late * cycle, 0.0);
                }
            }
            let here = (old, tape, 0.5 - 0.5 * (PI * done.min(1.0)).cos());
            let speed = lerp(ratio, now / sr / FRAME);
            (old, tape, done) = (old + speed, tape + speed, done + speed / splice);
            here
        })
        .collect();
    path.into_par_iter()
        .with_min_len(4096)
        .map(|(old, tape, w)| if w < 1.0 { (1.0 - w) * read(x, old) + w * read(x, tape) } else { read(x, tape) })
        .collect()
}

/// Pulls the shift towards `target` (semitones per FRAME): at once at hardness 100, with a time constant of 100 ms at 0.
pub fn glide(target: &[f64], hardness: f64) -> Vec<f64> {
    let keep = (-FRAME / (0.001 * (100.0 - hardness))).exp();
    let mut at = target[0];
    let pull = |t: &f64| {
        at = t + (at - t) * keep;
        at
    };
    target.iter().map(pull).collect()
}

#[cfg(test)]
mod tests {
    use super::super::lockstep::tests::{SR, tone};
    use super::*;
    use std::f64::consts::TAU;

    fn level(y: &[f64], f: f64) -> f64 {
        let (mut c, mut s) = (0.0, 0.0);
        for (i, v) in y.iter().enumerate().skip(y.len() / 4).take(y.len() / 2) {
            let p = TAU * f * i as f64 / SR as f64;
            (c, s) = (c + v * p.cos(), s + v * p.sin());
        }
        4.0 * f64::hypot(c, s) / y.len() as f64
    }

    #[test]
    fn unedited_is_bit_identical_and_shifts_land() {
        let (x, f0) = tone();
        let frames = 201;
        assert!(shift(&x, SR, f0, &vec![1.0; frames]) == x);
        for want in [110.0, 240.0] {
            let ratio: Vec<f64> = (0..frames).map(|i| want / f0(i as f64 * FRAME)).collect();
            let y = shift(&x, SR, f0, &ratio);
            assert!(level(&y, want) > 0.2 && level(&y, 180.0) < 0.02, "{want}: {} {}", level(&y, want), level(&y, 180.0));
        }
    }

    /// One resonance at the sixth harmonic of 200 Hz: it is still the sixth after a shift, so it moved with the pitch.
    #[test]
    fn formants_move_with_the_pitch() {
        let peak = |h: f64| (-0.5 * ((h - 6.0) / 1.5f64).powi(2)).exp();
        let x: Vec<f64> = (0..SR).map(|i| (1..60).map(|h| 0.1 * peak(h as f64) * (TAU * 200.0 * (h * i) as f64 / SR as f64).cos()).sum()).collect();
        let y = shift(&x, SR, |_| 200.0, &[1.5; 201]);
        let top = (1..20).max_by(|a, b| level(&y, 300.0 * *a as f64).total_cmp(&level(&y, 300.0 * *b as f64)));
        assert_eq!(top, Some(6));
    }

    /// Two octaves down on a high note: one cycle per splice would not keep up with the clock.
    #[test]
    fn deep_shifts_do_not_fall_behind() {
        let x: Vec<f64> = (0..SR).map(|i| if i < SR / 2 { (TAU * 1000.0 * i as f64 / SR as f64).sin() } else { 0.0 }).collect();
        let y = shift(&x, SR, |_| 1000.0, &[0.25; 201]);
        assert!(y[SR as usize / 2 + 200..].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn hardness_sets_the_pull() {
        let target: Vec<f64> = (0..100).map(|i| if i == 0 { 0.0 } else { 1.0 }).collect();
        assert!(glide(&target, 100.0) == target);
        for (hardness, ms) in [(0.0, 100.0), (50.0, 50.0), (80.0, 20.0)] {
            let at = glide(&target, hardness)[(ms / 1000.0 / FRAME) as usize];
            assert!((at - (1.0 - (-1f64).exp())).abs() < 1e-9, "{hardness}: {at}");
        }
    }
}
