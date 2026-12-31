//! Renders a file with one setting for all notes, to compare engines:
//! `cargo run --release --example render -- in.wav out.wav lockstep|turnstile|world|psola|ratchet lockstep|turnstile|mono|speech|rubberband <semitones> <stretch> [formant]`
use freqenforcer::render::Renderer;
use freqenforcer::song::{PitchEngine, Song, StretchEngine, note_name};
use freqenforcer::source::Source;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let num = |i: usize, or: f64| a.get(i).map_or(or, |v| v.parse().expect("a number"));
    let t = Instant::now();
    let src = Source::load(a[0].as_ref()).unwrap();
    println!("loaded {:.1} s of audio in {:.2?}, {} phrases", src.duration(), t.elapsed(), src.phrases.len());
    for n in &src.notes {
        let name = if n.pitched { note_name(n.orig) } else { "-".into() };
        println!("  {:6.2} - {:5.2} {name:4} {:6.2}{}", n.src.0, n.src.1, n.orig, if n.joined { " joined" } else { "" });
    }
    let mut song = Song::new(src.notes.clone());
    song.pitch_engine = match a[2].as_str() {
        "turnstile" => PitchEngine::Turnstile,
        "world" => PitchEngine::World,
        "psola" => PitchEngine::Psola,
        "ratchet" => PitchEngine::Ratchet,
        _ => PitchEngine::Lockstep,
    };
    song.stretch_engine = match a[3].as_str() {
        "turnstile" => StretchEngine::Turnstile,
        "mono" => StretchEngine::MonoPlus,
        "speech" => StretchEngine::SpeechPlus,
        "rubberband" => StretchEngine::Rubberband,
        _ => StretchEngine::Lockstep,
    };
    let (semitones, stretch) = (num(4, 0.0), num(5, 1.0));
    for n in &mut song.notes {
        n.pitch += semitones;
        n.formant = num(6, 0.0);
        n.out = (n.out.0 * stretch, n.out.1 * stretch);
    }
    let t = Instant::now();
    let y = Renderer::default().render(&src, &song);
    println!("rendered in {:.2?}, peak {:.2}", t.elapsed(), y.peak);
    let spec = hound::WavSpec { channels: 1, sample_rate: src.sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(&a[1], spec).unwrap();
    y.audio.iter().for_each(|v| w.write_sample(*v).unwrap());
    w.finalize().unwrap();
}
