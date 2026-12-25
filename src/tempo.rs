//! Tempo and first beat of a backing track, so the grid can be laid over it. Assumes one steady tempo.
use rayon::prelude::*;
use realfft::RealFftPlanner;
use std::f64::consts::TAU;

/// How far ahead of an attack its rise is seen, in seconds; measured with the test below.
const EARLY: f64 = 0.006;

/// Tempo in BPM and the time of the first beat in seconds. None if there is too little to go by.
pub fn find(x: &[[f32; 2]], sr: u32) -> Option<(f64, f64)> {
    let hop = sr as usize / 200;
    let size = (hop * 4).next_power_of_two();
    let frames = x.len() / hop;
    let rate = sr as f64 / hop as f64; // frames per second
    if frames < (4.0 * rate) as usize {
        return None;
    }
    // how much louder each frame got, over all frequencies and in the bass alone
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(size);
    let (mut input, mut spectrum) = (fft.make_input_vec(), fft.make_output_vec());
    let low = (150 * size / sr as usize).max(2);
    let mut last = vec![0f32; spectrum.len()];
    let (mut all, mut bass) = (vec![0f64; frames], vec![0f64; frames]);
    let window: Vec<f32> = (0..size).map(|j| 0.5 - 0.5 * (TAU as f32 * j as f32 / size as f32).cos()).collect();
    for n in 0..frames {
        for (j, v) in input.iter_mut().enumerate() {
            let s = (n * hop + j).checked_sub(size / 2).and_then(|k| x.get(k));
            *v = window[j] * s.map_or(0.0, |s| (s[0] + s[1]) / 2.0);
        }
        fft.process(&mut input, &mut spectrum).ok()?;
        for (bin, (c, old)) in spectrum.iter().zip(&mut last).enumerate() {
            let now = (1.0 + 10.0 * c.norm()).ln();
            let rise = (now - *old).max(0.0) as f64;
            *old = now;
            all[n] += rise;
            if bin < low {
                bass[n] += rise;
            }
        }
    }
    // only what stands out from its surroundings counts, both on the same scale
    let peaks = |v: &[f64]| -> Vec<f64> {
        let reach = (0.1 * rate) as usize;
        let out: Vec<f64> = (0..v.len())
            .map(|i| {
                let near = &v[i.saturating_sub(reach)..(i + reach).min(v.len())];
                (v[i] - near.iter().sum::<f64>() / near.len() as f64).max(0.0)
            })
            .collect();
        let mean = (out.iter().sum::<f64>() / out.len() as f64).max(1e-9);
        out.iter().map(|v| v / mean).collect()
    };
    let (all, bass) = (peaks(&all), peaks(&bass));
    let env: Vec<f64> = all.iter().zip(&bass).map(|(a, b)| a + b).collect();
    if env.iter().all(|v| *v == 0.0) {
        return None;
    }

    // roughly: the delay at which the track looks most like itself, leaning towards usual tempos
    let soft: Vec<f64> = (0..frames).map(|i| env[i.saturating_sub(1)] + 2.0 * env[i] + env[(i + 1).min(frames - 1)]).collect();
    let alike = |lag: usize| soft.iter().zip(&soft[lag..]).map(|(a, b)| a * b).sum::<f64>() / (frames - lag) as f64;
    let rough = ((60.0 * rate / 200.0) as usize..=(60.0 * rate / 70.0) as usize)
        .map(|lag| {
            let bpm = 60.0 * rate / lag as f64;
            let usual = (-0.5 * ((bpm / 135.0).log2() / 0.9).powi(2)).exp();
            ((alike(lag) + 0.5 * alike(2 * lag)) * usual, bpm)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))?
        .1;

    // finely: the tempo whose beat, half beat and quarter beat line up over the whole length
    let strength = |bpm: f64| -> f64 {
        [1.0, 2.0, 4.0]
            .iter()
            .map(|h| {
                let (sin, cos) = (TAU * h * bpm / 60.0 / rate).sin_cos();
                let (mut z, mut sum) = ((1.0, 0.0), (0.0, 0.0));
                for v in &env {
                    sum = (sum.0 + v * z.0, sum.1 + v * z.1);
                    z = (z.0 * cos - z.1 * sin, z.0 * sin + z.1 * cos);
                }
                sum.0.hypot(sum.1)
            })
            .sum()
    };
    let steps = (rough * 3.0) as i64; // 3 % either way, in hundredths
    let bpm = (-steps..=steps)
        .into_par_iter()
        .map(|i| rough + i as f64 * 0.01)
        .map(|bpm| (strength(bpm), bpm))
        .max_by(|a, b| a.0.total_cmp(&b.0))?
        .1;
    // music made in a DAW runs at a whole or half number
    let half = (bpm * 2.0).round() / 2.0;
    let bpm = if (bpm - half).abs() < 0.06 { half } else { (bpm * 100.0).round() / 100.0 };

    // where in the beat the attacks fall; the bass decides, because off-beat hats are as sharp as anything on the beat
    let period = 60.0 * rate / bpm;
    let kicks: Vec<f64> = all.iter().zip(&bass).map(|(a, b)| 0.25 * a + b).collect();
    let at = |p: f64| crate::dsp::lerp(&kicks, p);
    let score = |phase: f64| (0..).map(|k| phase + k as f64 * period).take_while(|p| *p < frames as f64).map(at).sum::<f64>();
    let phase = (0..(period * 4.0) as usize).map(|i| i as f64 / 4.0).map(|p| (score(p), p)).max_by(|a, b| a.0.total_cmp(&b.0))?.1;

    // bar 1 is the first beat that has sound
    let loud = |s: &[f32; 2]| s[0].abs().max(s[1].abs());
    let top = x.iter().fold(0f32, |m, s| m.max(loud(s)));
    let start = x.iter().position(|s| loud(s) > 0.03 * top)? as f64 / sr as f64;
    let beat = 60.0 / bpm;
    let first = (phase / rate + EARLY).rem_euclid(beat);
    Some((bpm, first + ((start - beat / 4.0 - first) / beat).ceil() * beat))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kicks on the beat and quieter clicks between them, from `from` seconds on.
    pub fn drums(bpm: f64, from: f64, secs: f64, sr: u32) -> Vec<[f32; 2]> {
        let mut noise = 1u32;
        (0..(secs * sr as f64) as usize)
            .map(|i| {
                noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                let t = i as f64 / sr as f64 - from;
                if t < 0.0 {
                    return [0.0; 2];
                }
                let beat = 60.0 / bpm;
                let (on, off) = (t % beat, (t + beat / 2.0) % beat);
                let kick = (TAU * (50.0 * on + 2.0 * (1.0 - (-on * 40.0).exp()))).sin() * (-on * 18.0).exp();
                let hat = if t > beat / 2.0 { ((noise >> 16) as f64 / 65536.0 - 0.5) * (-off * 60.0).exp() * 0.4 } else { 0.0 };
                [(0.7 * kick + hat) as f32; 2]
            })
            .collect()
    }

    #[test]
    fn hears_the_tempo_and_the_first_beat() {
        for (bpm, from, sr) in [(140.0, 0.35, 44100), (128.0, 0.0, 48000), (174.5, 1.2, 44100), (100.0, 0.05, 22050)] {
            let (got, first) = find(&drums(bpm, from, 40.0, sr), sr).unwrap();
            println!("{bpm} from {from}: {got} from {first:.4}");
            assert_eq!(got, bpm);
            assert!((first - from).abs() < 0.008, "{first} instead of {from}");
        }
        assert!(find(&vec![[0.0; 2]; 44100 * 10], 44100).is_none());
    }
}
