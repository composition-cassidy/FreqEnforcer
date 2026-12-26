//! Drives the real window code without a screen. Set FREQ_SHOTS=<folder> to also write screenshots, and
//! FREQ_AUDIO=<file> to take them with a real recording.
use eframe::egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use freqenforcer::app::{App, Tool};
use freqenforcer::theme::Theme;
use std::path::PathBuf;

fn wait(h: &mut Harness<App>) {
    for _ in 0..1500 {
        h.step();
        if !h.state().rendering() && h.state().src.is_some() {
            h.run_steps(3);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the worker never finished");
}

/// Four sung notes: A3, C4, E4, G3.
fn recording() -> PathBuf {
    let path = std::env::temp_dir().join(format!("freqenforcer-ui-{}-{:?}.wav", std::process::id(), std::thread::current().id()));
    let spec = hound::WavSpec { channels: 1, sample_rate: 44100, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    let mut phase = 0f64;
    for (i, midi) in [57.2, 60.0, 64.0, 55.0].into_iter().enumerate() {
        for k in 0..30000 {
            let t = k as f64 / 44100.0;
            let vibrato = 0.25 * (std::f64::consts::TAU * 5.5 * t).sin();
            phase += 440.0 * 2f64.powf((midi + vibrato - 69.0) / 12.0) / 44100.0;
            let voice: f64 = (1..20).map(|h| (phase * h as f64 * std::f64::consts::TAU).sin() / h as f64).sum();
            let edge = (t / 0.02).min((30000.0 - k as f64) / 44100.0 / 0.02).min(1.0);
            w.write_sample((voice * edge * if i % 2 == 0 { 9000.0 } else { 7000.0 }) as i16).unwrap();
        }
    }
    w.finalize().unwrap();
    path
}

fn window(path: PathBuf, size: (f32, f32)) -> Harness<'static, App> {
    let mut h = Harness::builder().with_size(vec2(size.0, size.1)).with_max_steps(30).with_step_dt(1.0 / 60.0).wgpu().build_eframe(move |cc| {
        let mut app = App::new(cc);
        app.silent = true;
        app.open(path);
        app
    });
    wait(&mut h);
    h
}

fn canvas(h: &Harness<App>) -> Rect {
    h.get_by_label("Note editor").rect()
}

/// Middle of note `i` on screen.
fn at(h: &Harness<App>, i: usize) -> Pos2 {
    let (c, v, n) = (canvas(h), &h.state().view, &h.state().song.notes[i]);
    c.min + vec2(((n.out.0 + n.len() / 2.0 - v.x0) * v.sx) as f32, ((v.top - n.pitch) * v.sy) as f32)
}

fn button(h: &mut Harness<App>, p: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event_modifiers(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers }, modifiers);
    h.step();
}

fn drag(h: &mut Harness<App>, from: Pos2, to: Pos2, m: Modifiers) {
    h.event(Event::PointerMoved(from));
    h.step();
    button(h, from, true, m);
    for k in 1..=4 {
        h.event_modifiers(Event::PointerMoved(from + (to - from) * k as f32 / 4.0), m);
        h.step();
    }
    button(h, to, false, m);
    wait(h);
    h.run_steps(30); // long enough that the next press is not a double click
}

fn click(h: &mut Harness<App>, p: Pos2, times: usize) {
    h.event(Event::PointerMoved(p));
    h.step();
    for _ in 0..times {
        button(h, p, true, Modifiers::NONE);
        button(h, p, false, Modifiers::NONE);
    }
    wait(h);
    h.run_steps(30);
}

#[test]
fn editing_by_hand() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let start = h.state().song.clone();
    assert_eq!(start.notes.iter().filter(|n| n.pitched).count(), 4);
    let sy = h.state().view.sy as f32;

    // pitch, snapped and with Alt
    let p = at(&h, 0);
    drag(&mut h, p, p - vec2(3.0, 2.0 * sy), Modifiers::NONE);
    assert_eq!(h.state().song.notes[0].pitch, 59.0);
    assert_eq!(h.state().sel, [0]);
    let p = at(&h, 0);
    drag(&mut h, p, p - vec2(0.0, 0.4 * sy), Modifiers::ALT);
    assert!((h.state().song.notes[0].pitch - 59.4).abs() < 0.02, "{}", h.state().song.notes[0].pitch);

    // each drag is one undo step
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);
    assert_eq!(h.state().song.notes[0].pitch, 59.0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);
    assert_eq!(h.state().song, start);

    // time: the note starts on the 1/16 grid and the joined neighbour follows
    let p = at(&h, 1);
    drag(&mut h, p, p + vec2(40.0, 2.0), Modifiers::NONE);
    let s = h.state().song.clone();
    let moved = s.notes[1].out.0 - start.notes[1].out.0;
    assert!(moved > 0.05, "{moved}");
    let begins = s.notes[1].out.0;
    assert!((begins - s.snap_time(begins)).abs() < 1e-6);
    assert_eq!(s.notes[0].out.1, s.notes[1].out.0);
    assert_eq!(s.notes[1].pitch, start.notes[1].pitch);

    // the other tools
    let up = vec2(0.0, -30.0);
    let mut use_tool = |key: Key, tool: Tool, i: usize, by| {
        h.key_press(key);
        h.run_steps(2);
        assert_eq!(h.state().tool, tool);
        let p = at(&h, i);
        drag(&mut h, p, p + by, Modifiers::NONE);
        h.state().song.notes[i].clone()
    };
    assert!(use_tool(Key::M, Tool::Modulation, 2, up).modulation > 1.2);
    assert!(use_tool(Key::D, Tool::Drift, 2, up).drift > 1.2);
    assert!(use_tool(Key::F, Tool::Formant, 2, up).formant > 1.0);
    assert!(use_tool(Key::A, Tool::Level, 2, up).gain_db > 2.0);
    assert!(use_tool(Key::S, Tool::Sibilants, 2, up).sibilant_db > 2.0);
    assert!(use_tool(Key::K, Tool::Attack, 2, up).attack > 0.2);
    let v = use_tool(Key::B, Tool::Vibrato, 2, vec2(50.0, -20.0)).vibrato;
    assert!(v.depth > 40.0 && (v.from - 0.5).abs() < 0.02 && v.to > 0.6 && v.to < 1.0, "{v:?}");
    let n = use_tool(Key::H, Tool::Handle, 3, vec2(20.0, 0.0));
    assert!(n.handles.len() == 1 && n.handles[0].1 > n.handles[0].0 + 0.05, "{:?}", n.handles);
    let fade = use_tool(Key::E, Tool::Fade, 3, vec2(-20.0, 0.0));
    assert!(fade.fade_out > 20.0 || fade.fade_in == 0.0);

    // cut in two and join again
    let count = h.state().song.notes.len();
    h.key_press(Key::C);
    h.run_steps(2);
    let p = at(&h, 0);
    click(&mut h, p, 1);
    assert_eq!(h.state().song.notes.len(), count + 1);
    click(&mut h, p, 2);
    assert_eq!(h.state().song.notes.len(), count);

    // everything that was done can be taken back
    for _ in 0..40 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.step();
    }
    wait(&mut h);
    assert_eq!(h.state().song, start);
}

/// A note sounds while a pitch drag holds it, and only then.
#[test]
fn a_held_note_sounds() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let mut held = |key: Key, by| {
        h.key_press(key);
        h.run_steps(2);
        let p = at(&h, 1);
        h.event(Event::PointerMoved(p));
        h.step();
        button(&mut h, p, true, Modifiers::NONE);
        let pressed = h.state().held;
        for k in 1..=4 {
            h.event(Event::PointerMoved(p + by * k as f32 / 4.0));
            h.step();
        }
        let dragged = h.state().held;
        button(&mut h, p + by, false, Modifiers::NONE);
        assert_eq!(h.state().held, None);
        wait(&mut h);
        h.run_steps(30);
        (pressed, dragged)
    };
    let (up, right) = (vec2(0.0, -50.0), vec2(50.0, 0.0));
    assert_eq!(held(Key::V, up), (Some(1), Some(1)));
    assert_eq!(held(Key::P, up), (Some(1), Some(1)));
    assert_eq!(held(Key::V, right), (Some(1), None)); // moving in time is silent
    assert_eq!(held(Key::A, up), (None, None));
}

/// Hold the right button, let go on a tool. A short right-click is still the menu.
#[test]
fn the_tool_wheel() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let right = |h: &mut Harness<App>, pos: Pos2, pressed: bool| {
        h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.step();
    };
    let start = h.state().song.clone();
    let mut pick = |from: Pos2, to: Pos2, shot: Option<&str>| {
        h.event(Event::PointerMoved(from));
        h.step();
        right(&mut h, from, true);
        assert!(h.state().wheel.is_some());
        h.event(Event::PointerMoved(to));
        for _ in 0..60 {
            h.step(); // a second, longer than a click may last
        }
        if let (Some(dir), Some(name)) = (std::env::var_os("FREQ_SHOTS").map(PathBuf::from), shot) {
            h.render().unwrap().save(dir.join(name)).unwrap();
        }
        right(&mut h, to, false);
        assert!(h.state().wheel.is_none());
        h.run_steps(30);
        for label in ["Join with the next note", "Right-click a note to edit it."] {
            assert!(h.query_by_label(label).is_none(), "the menu opened");
        }
        h.state().tool
    };
    let c = pos2(600.0, 420.0);
    assert_eq!(pick(c, c + vec2(125.0, -20.0), Some("5-wheel-pitch.png")), Tool::Modulation);
    assert_eq!(pick(c, c + vec2(-10.0, 50.0), Some("5b-wheel-group.png")), Tool::Formant);
    assert_eq!(pick(c, c + vec2(20.0, 130.0), Some("5c-wheel-sound.png")), Tool::Fade);
    assert_eq!(pick(c, c + vec2(12.0, 0.0), None), Tool::Fade); // back in the middle: nothing changes
    // in a corner it moves in, and still opens without picking anything by itself
    let corner = pos2(1080.0, 760.0);
    assert_eq!(pick(corner, corner, Some("5d-wheel-corner.png")), Tool::Fade);

    let p = at(&h, 1);
    h.event(Event::PointerMoved(p));
    h.step();
    right(&mut h, p, true);
    right(&mut h, p, false);
    h.run_steps(5);
    assert!(h.query_by_label("Join with the next note").is_some());
    assert_eq!((h.state().tool, &h.state().sel[..]), (Tool::Fade, &[1][..]));
    assert_eq!(h.state().song, start);
}

/// What a first-time user does: find the key, press the button. Then the shortcuts on and beside the notes.
#[test]
fn enforce_keyboard_and_quick_controls() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let start = h.state().song.clone();
    h.get_by_label("Find key").click_accesskit();
    wait(&mut h);
    assert!(h.state().song.scale > 0);
    h.get_by_label_contains("The notes fit"); // said in the status bar
    h.get_by_label("Hard").click_accesskit();
    h.run_steps(3);
    h.get_by_label("Enforce pitch").click_accesskit();
    wait(&mut h);
    for n in h.state().song.notes.iter().filter(|n| n.pitched) {
        assert!((n.pitch - n.pitch.round()).abs() < 1e-9 && n.drift == 0.0 && n.modulation == 0.0, "{n:?}");
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);
    assert_eq!(h.state().song, start);

    // a click on the keyboard forces the selected note there, and only that one
    let p = at(&h, 1);
    click(&mut h, p, 1);
    let key = pos2(h.get_by_label("Keyboard").rect().left() + 10.0, canvas(&h).top() + ((h.state().view.top - 62.0) * h.state().view.sy) as f32);
    h.event(Event::PointerMoved(key));
    h.run_steps(3);
    h.get_by_label_contains("force 1 note onto D4");
    click(&mut h, key, 1);
    assert_eq!(h.state().song.notes[1].pitch, 62.0);
    assert_eq!(h.state().song.notes[0], start.notes[0]);

    // the strip under the note: a drag changes the value and neither moves nor deselects the note
    let before = h.state().song.notes[1].clone();
    let level = h.get_by_label("Level value").rect().center();
    drag(&mut h, level, level + vec2(-60.0, 0.0), Modifiers::NONE);
    let after = h.state().song.notes[1].clone();
    assert!(after.gain_db < -5.0, "{}", after.gain_db);
    assert_eq!((after.out, after.pitch), (before.out, before.pitch));
    assert_eq!(h.state().sel, [1]);
}

/// The window has no system frame, so our bar has to do what that did.
#[test]
fn title_bar_is_the_window_frame() {
    use eframe::egui::{ResizeDirection, ViewportCommand as V, ViewportId};
    fn press(h: &mut Harness<App>, p: Pos2, then: Option<Pos2>) -> Vec<V> {
        let mut sent = vec![];
        let mut step = |h: &mut Harness<App>, e: Event| {
            h.event(e);
            h.step();
            sent.extend(h.output().viewport_output[&ViewportId::ROOT].commands.clone());
        };
        let click = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        step(h, Event::PointerMoved(p));
        step(h, click(p, true));
        if let Some(to) = then {
            step(h, Event::PointerMoved(to));
        }
        step(h, click(then.unwrap_or(p), false));
        h.run_steps(30);
        sent
    }
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let start = h.state().song.clone();
    let of = |h: &Harness<App>, label: &str| h.get_by_label(label).rect().center();

    let empty = pos2(400.0, 18.0);
    assert!(press(&mut h, empty, Some(empty + vec2(30.0, 10.0))).contains(&V::StartDrag));
    let p = of(&h, "Minimise window");
    assert!(press(&mut h, p, None).contains(&V::Minimized(true)));
    let p = of(&h, "Maximise window");
    assert!(press(&mut h, p, None).contains(&V::Maximized(true)));
    let p = of(&h, "Close window");
    assert!(press(&mut h, p, None).contains(&V::Close));
    for (p, dir) in [(pos2(2.0, 400.0), ResizeDirection::West), (pos2(1358.0, 798.0), ResizeDirection::SouthEast), (pos2(700.0, 1.0), ResizeDirection::North)] {
        let sent = press(&mut h, p, None);
        assert!(sent.contains(&V::BeginResize(dir)) && !sent.contains(&V::StartDrag), "{sent:?}");
    }

    // nothing on the bar overlaps or falls off it, down to the smallest window
    for width in [1360.0, 960.0] {
        h.set_size(vec2(width, 800.0));
        h.run_steps(5);
        let row = ["File", "Help", "Back to the start", "Play", "Loop", "Tempo", "Original", "Export", "Minimise window", "Maximise window", "Close window"];
        let mut end = 0.0;
        for label in row {
            let r = h.get_by_label(label).rect();
            assert!(r.left() >= end && r.right() <= width && r.height() >= 24.0, "{label} {r:?} after {end}");
            end = r.right();
        }
    }
    h.set_size(vec2(1360.0, 800.0));
    h.run_steps(5);

    // Escape closes a menu and leaves the selection alone
    let p = at(&h, 0);
    click(&mut h, p, 1);
    let p = of(&h, "File");
    click(&mut h, p, 1);
    assert!(h.query_by(|n| n.label().is_some_and(|l| l.starts_with("Exit"))).is_some());
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(h.query_by(|n| n.label().is_some_and(|l| l.starts_with("Exit"))).is_none());
    assert_eq!(h.state().sel, [0]);

    // the menus do what the shortcuts do
    let p = at(&h, 0);
    let sy = h.state().view.sy as f32;
    drag(&mut h, p, p - vec2(0.0, 2.0 * sy), Modifiers::NONE);
    assert_ne!(h.state().song, start);
    for label in ["Edit", "Undo"] {
        let p = h.get_by(|n| n.label().is_some_and(|l| l.starts_with(label))).rect().center();
        click(&mut h, p, 1);
    }
    assert_eq!(h.state().song, start);

    // the loop covers the selected note
    let p = at(&h, 1);
    click(&mut h, p, 1);
    h.get_by_label("Loop").click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().loop_range(), Some(h.state().song.notes[1].out));
}

#[test]
fn limiter_is_per_note() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let p = at(&h, 1);
    click(&mut h, p, 1);
    h.get_by_label("Harmonic limiter").click_accesskit();
    wait(&mut h);
    let levels = &h.state().levels.as_ref().expect("the pane shows the note").2;
    assert!((levels.f0 - 261.6).abs() < 4.0 && levels.peaks.len() > 10);
    // the second harmonic, somewhere in the lower third of the window
    let (lo, hi) = (levels.f0 * 0.6, levels.f0 * levels.peaks.len() as f64 * 1.15);
    let pane = h.get_by_label("Harmonic limiter plot").rect();
    let x = pane.left() + 40.0 + (pane.width() - 50.0) * ((levels.f0 * 2.0 / lo).ln() / (hi / lo).ln()) as f32;
    drag(&mut h, pos2(x, pane.center().y), pos2(x, pane.center().y + 30.0), Modifiers::NONE);
    let notes = &h.state().song.notes;
    assert!(notes[1].ceilings[1] < -5.0, "{:?}", notes[1].ceilings);
    assert!(notes.iter().enumerate().all(|(i, n)| n.ceilings.iter().enumerate().all(|(k, c)| *c == 0.0 || (i, k) == (1, 1))));
    // the number field follows the harmonic that was dragged and changes the same value
    assert_eq!(h.state().harmonic, 1);
    let p = h.get_by(|n| n.role() == eframe::egui::accesskit::Role::SpinButton && n.label().is_some_and(|l| l == "Ceiling")).rect().center();
    let before = h.state().song.notes[1].ceilings[1];
    drag(&mut h, p, p - vec2(40.0, 0.0), Modifiers::NONE);
    assert!(h.state().song.notes[1].ceilings[1] < before - 2.0);
}

#[test]
fn zoom_and_scroll() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let c = canvas(&h).center();
    h.event(Event::PointerMoved(c));
    h.step();
    let before = h.state().view.sx;
    let wheel = |modifiers| Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, 120.0), phase: TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers };
    h.event_modifiers(wheel(Modifiers::COMMAND), Modifiers::COMMAND);
    h.run_steps(20);
    assert!(h.state().view.sx > before * 1.2);
    let before = h.state().view.sy;
    h.event_modifiers(wheel(Modifiers::ALT), Modifiers::ALT);
    h.run_steps(20);
    assert!(h.state().view.sy > before * 1.1, "{before} {}", h.state().view.sy);
}

#[test]
fn screenshots() {
    let Some(dir) = std::env::var_os("FREQ_SHOTS").map(PathBuf::from) else { return };
    let path = std::env::var_os("FREQ_AUDIO").map_or_else(recording, PathBuf::from);
    let shot = |h: &mut Harness<App>, name: &str| h.render().unwrap().save(dir.join(name)).unwrap();
    let mut h = Harness::builder().with_size(vec2(1360.0, 800.0)).wgpu().build_eframe(|cc| App::new(cc));
    h.run_steps(5);
    shot(&mut h, "0-welcome.png");
    let mut h = window(path, (1600.0, 900.0));
    shot(&mut h, "1-opened.png");
    let pitched: Vec<usize> = (0..h.state().song.notes.len()).filter(|&i| h.state().song.notes[i].pitched).collect();
    let (a, b) = (pitched[1], pitched[3]);
    let p = at(&h, a);
    let sy = h.state().view.sy as f32;
    h.event(Event::PointerMoved(p));
    h.step();
    button(&mut h, p, true, Modifiers::NONE);
    for by in [1.0, 2.4] {
        h.event(Event::PointerMoved(p - vec2(0.0, by * sy)));
        h.step();
    }
    shot(&mut h, "1a-dragging.png");
    button(&mut h, p, false, Modifiers::NONE);
    wait(&mut h);
    h.run_steps(30);
    drag(&mut h, p, p - vec2(0.0, 3.0 * sy), Modifiers::NONE);
    shot(&mut h, "1b-selected.png");
    let p = h.get_by_label("File").rect().center();
    click(&mut h, p, 1);
    shot(&mut h, "1d-menu.png");
    h.key_press(Key::Escape);
    h.run_steps(5);
    h.key_press(Key::F1);
    h.run_steps(5);
    shot(&mut h, "1c-help.png");
    h.get_by_label("All tools and shortcuts").click_accesskit();
    h.run_steps(20);
    shot(&mut h, "1e-shortcuts.png");
    h.key_press(Key::F1);
    h.run_steps(5);
    h.key_press(Key::B);
    h.run_steps(2);
    let p = at(&h, b);
    drag(&mut h, p - vec2(20.0, 0.0), p + vec2(60.0, -50.0), Modifiers::NONE);
    if let Some(bgm) = std::env::var_os("FREQ_BGM") {
        h.state_mut().add_bgm(bgm.into());
        for _ in 0..1000 {
            h.step();
            if h.state().song.bgm.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        h.state_mut().song.bgm.as_mut().unwrap().start = 0.7;
        wait(&mut h);
    }
    h.state_mut().limiter_open = true;
    h.state_mut().song.notes[b].ceilings[1] = -15.0;
    h.state_mut().song.notes[a].mute = true;
    h.state_mut().song.scale = 1;
    wait(&mut h);
    h.run_steps(5);
    wait(&mut h);
    shot(&mut h, "2-edited.png");
    let ctx = h.ctx.clone();
    h.state_mut().set_theme(&ctx, Theme::Light);
    h.run_steps(5);
    shot(&mut h, "3-light.png");
    h.get_by_label("Loop").click_accesskit();
    h.set_size(vec2(960.0, 560.0));
    h.run_steps(5);
    shot(&mut h, "3b-light-small.png");
    h.state_mut().set_theme(&ctx, Theme::Contrast);
    h.run_steps(5);
    shot(&mut h, "4-contrast-small.png");
}

#[test]
fn cut_paste_delete_and_trim_change_the_audio() {
    let path = recording();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    let start = h.state().song.clone();
    let heard = |h: &Harness<App>, a: f64, b: f64| {
        let y = &h.state().rendered.as_ref().unwrap().audio;
        y[(a * 44100.0) as usize..((b * 44100.0) as usize).min(y.len())].iter().fold(0f32, |m, v| m.max(v.abs()))
    };

    // Delete takes the note and its sound out, and undo brings both back
    let p = at(&h, 1);
    click(&mut h, p, 1);
    h.key_press(Key::Delete);
    wait(&mut h);
    let gone = start.notes[1].out;
    assert_eq!(h.state().song.notes.len(), start.notes.len() - 1);
    assert_eq!(heard(&h, gone.0 + 0.01, gone.1 - 0.01), 0.0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);
    assert_eq!(h.state().song, start);

    // copy one note, paste it after the others, twice
    let p = at(&h, 0);
    click(&mut h, p, 1);
    h.event(Event::Copy);
    h.run_steps(2);
    let end = start.notes.last().unwrap().out.1;
    h.state_mut().seek(end);
    for k in 1..=2 {
        h.event(Event::Paste("notes".into()));
        wait(&mut h);
        assert_eq!(h.state().song.notes.len(), start.notes.len() + k);
    }
    let n = h.state().song.notes.clone();
    let (a, b) = (&n[n.len() - 2], &n[n.len() - 1]);
    assert!(b.out.0 >= a.out.1 - 1e-6 && (b.len() - start.notes[0].len()).abs() < 1e-6);
    assert!(heard(&h, b.out.0 + 0.1, b.out.1 - 0.1) > 0.1);

    // Ctrl+X takes it away again
    h.event(Event::Cut);
    wait(&mut h);
    assert_eq!(h.state().song.notes.len(), start.notes.len() + 1);

    // with the main tool an edge trims: the note gets shorter at the same speed
    h.key_press(Key::Escape);
    h.key_press(Key::Z);
    h.run_steps(30);
    let (c, v) = (canvas(&h), &h.state().view);
    let n = h.state().song.notes[3].clone();
    let edge = c.min + vec2(((n.out.1 - v.x0) * v.sx) as f32 - 2.0, ((v.top - n.pitch) * v.sy) as f32);
    let by = vec2((-0.2 * v.sx) as f32, 0.0);
    drag(&mut h, edge, edge + by, Modifiers::ALT);
    let after = h.state().song.notes[3].clone();
    assert!(after.len() < n.len() - 0.1, "{} {}", after.len(), n.len());
    assert!((after.len() - (after.src.1 - after.src.0)).abs() < 1e-6);
}

#[test]
fn a_backing_track_is_placed_heard_and_saved() {
    let (path, bgm) = (recording(), recording().with_extension("bgm.wav"));
    std::fs::copy(&path, &bgm).unwrap();
    let mut h = window(path.clone(), (1360.0, 800.0));
    std::fs::remove_file(path).unwrap();
    h.get_by_label("Add a backing track"); // offered before there is one
    h.state_mut().add_bgm(bgm.clone());
    for _ in 0..500 {
        h.step();
        if h.state().song.bgm.is_some() && !h.state().rendering() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(30);
    wait(&mut h);
    std::fs::remove_file(bgm).unwrap();
    let mix = h.state().rendered.as_ref().unwrap().mix.as_ref().expect("the vocal is heard over it");
    assert_eq!(mix.sr, 44100);
    let vocal = h.state().rendered.as_ref().unwrap().audio.clone();
    assert!((mix.x[2 * 20000] - 2.0 * vocal[20000]).abs() < 1e-4);

    // with Snap time on, the track's beat lands on a beat of the grid
    let lane = h.get_by_label("Backing track").rect();
    let sx = h.state().view.sx;
    let from = pos2(lane.center().x, lane.center().y);
    drag(&mut h, from, from + vec2((0.6 * sx) as f32, 0.0), Modifiers::NONE);
    let (bgm, song) = (h.state().song.bgm.clone().unwrap(), h.state().song.clone());
    let anchor = h.state().backing.as_ref().unwrap().1.tempo.map_or(bgm.trim.0, |t| t.1);
    let beats = (bgm.start + anchor - song.grid_start) / song.beat();
    assert!((beats - beats.round()).abs() < 1e-6 && bgm.start > 0.2, "{beats} {}", bgm.start);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);

    // without it, drag it along the time line, then trim its start
    h.state_mut().snap_time = false;
    let lane = h.get_by_label("Backing track").rect();
    let sx = h.state().view.sx;
    let from = pos2(lane.center().x, lane.center().y);
    drag(&mut h, from, from + vec2((0.5 * sx) as f32, 0.0), Modifiers::NONE);
    let placed = h.state().song.bgm.clone().unwrap();
    assert!((placed.start - 0.5).abs() < 0.02, "{}", placed.start);
    let lane = h.get_by_label("Backing track").rect();
    let from = pos2(lane.left() + 2.0, lane.center().y);
    drag(&mut h, from, from + vec2((0.3 * sx) as f32, 0.0), Modifiers::NONE);
    let trimmed = h.state().song.bgm.clone().unwrap();
    assert!((trimmed.trim.0 - 0.3).abs() < 0.02 && trimmed.start == placed.start, "{trimmed:?}");

    // one undo step each
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h);
    assert_eq!(h.state().song.bgm, Some(placed));
    h.state_mut().song.bgm.as_mut().unwrap().mute = true;
    h.run_steps(3);
    wait(&mut h);
    assert!(h.state().rendered.as_ref().unwrap().mix.is_none());
}
