//! FreqEnforcer's own drawings: the two-key mark and the tool icons. Vector, so they follow theme and scale.
use crate::app::Tool;
use crate::theme::{Tokens, bold};
use eframe::egui::{Align2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

/// The app icon: an F key and an E key between two black ones.
pub fn mark(p: &Painter, r: Rect, t: &Tokens) {
    let blue = Color32::from_rgb(0x49, 0x87, 0xc7); // the icon's own blue, the same in every theme
    let w = r.width() / 2.0;
    let round = r.width() * 0.07;
    let edge = Stroke::new((r.width() * 0.03).max(1.0), t.ink);
    for (i, letter) in ["F", "E"].into_iter().enumerate() {
        let key = Rect::from_min_size(r.min + vec2(i as f32 * w, 0.0), vec2(w, r.height()));
        p.rect(key, round, Color32::WHITE, edge, StrokeKind::Inside);
        p.text(key.center_bottom() - vec2(0.0, r.height() * 0.03), Align2::CENTER_BOTTOM, letter, bold(r.height() * 0.5), blue);
    }
    for x in [r.left(), r.right() - w * 0.24] {
        p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(w * 0.24, r.height() * 0.52)), round * 0.6, t.ink);
    }
}

/// Tool icons all show the same thing, a note as a bar or its pitch as a line, and what the tool does to it.
pub fn icon(p: &Painter, centre: Pos2, tool: Tool, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x, y);
    let pen = Stroke::new(1.5, color);
    let bar = |x0: f32, x1: f32, y: f32| {
        p.rect_filled(Rect::from_min_max(at(x0, y - 2.5), at(x1, y + 2.5)), 1.0, color);
    };
    let line = |v: &[(f32, f32)]| {
        p.line(v.iter().map(|v| at(v.0, v.1)).collect(), pen);
    };
    let wave = |x0: f32, x1: f32, size: f32, cycles: f32| {
        let n = 24;
        let point = |i: i32| {
            let f = i as f32 / n as f32;
            at(x0 + (x1 - x0) * f, -size * (f * cycles * std::f32::consts::TAU).sin())
        };
        p.line((0..=n).map(point).collect(), pen);
    };
    // a small triangle pointing along (dx, dy)
    let arrow = |x: f32, y: f32, dx: f32, dy: f32| {
        let tip = at(x + dx * 3.0, y + dy * 3.0);
        p.add(Shape::convex_polygon(vec![tip, at(x - dy * 3.0, y - dx * 3.0), at(x + dy * 3.0, y + dx * 3.0)], color, Stroke::NONE));
    };
    match tool {
        Tool::Main => {
            bar(-4.0, 4.0, 0.0);
            arrow(0.0, -4.5, 0.0, -1.0);
            arrow(0.0, 4.5, 0.0, 1.0);
            arrow(-6.0, 0.0, -1.0, 0.0);
            arrow(6.0, 0.0, 1.0, 0.0);
        }
        Tool::Pitch => {
            bar(-8.0, 8.0, 0.0);
            arrow(0.0, -4.5, 0.0, -1.0);
            arrow(0.0, 4.5, 0.0, 1.0);
        }
        Tool::Time => {
            bar(-3.5, 3.5, 0.0);
            arrow(-6.0, 0.0, -1.0, 0.0);
            arrow(6.0, 0.0, 1.0, 0.0);
        }
        Tool::Modulation => wave(-8.0, 8.0, 5.0, 2.0),
        Tool::Drift => {
            line(&[(-8.0, 0.0), (-5.0, 0.0)]);
            line(&[(-1.5, 0.0), (1.5, 0.0)]);
            line(&[(5.0, 0.0), (8.0, 0.0)]);
            line(&[(-8.0, 5.0), (-3.0, 2.5), (3.0, -2.5), (8.0, -5.0)]);
        }
        Tool::Vibrato => {
            line(&[(-9.0, 0.0), (-2.0, 0.0)]);
            wave(-2.0, 9.0, 4.5, 2.0);
        }
        Tool::Transition => {
            bar(-9.0, -3.5, 4.0);
            bar(3.5, 9.0, -4.0);
            line(&[(-3.5, 4.0), (-1.5, 3.0), (1.5, -3.0), (3.5, -4.0)]);
        }
        Tool::Formant => line(&[(-9.0, 5.0), (-6.5, 1.0), (-4.5, -5.0), (-2.5, 0.5), (0.0, 3.0), (2.0, 1.0), (4.0, -2.0), (6.0, 2.0), (9.0, 5.0)]),
        Tool::Level => {
            for (x, h) in [(-6.0, 3.0), (-2.0, 6.0), (2.0, 9.0), (6.0, 12.0)] {
                p.rect_filled(Rect::from_min_max(at(x - 1.25, 6.0 - h), at(x + 1.25, 6.0)), 0.5, color);
            }
        }
        Tool::Fade => {
            p.add(Shape::convex_polygon(vec![at(-8.0, 5.0), at(8.0, -5.0), at(8.0, 5.0)], color, Stroke::NONE));
        }
        Tool::Sibilants => line(&[(-8.0, 0.0), (-6.0, -5.0), (-4.5, 4.0), (-3.0, -3.0), (-1.0, 5.5), (0.5, -5.5), (2.0, 3.0), (4.0, -4.0), (5.5, 5.0), (8.0, 0.0)]),
        Tool::Handle => {
            bar(-8.0, 8.0, 1.5);
            line(&[(2.0, -5.0), (2.0, 6.0)]);
            p.circle_filled(at(2.0, -5.0), 2.5, color);
        }
        Tool::Attack => line(&[(-8.0, 5.0), (-5.0, 5.0), (-3.0, -5.0), (1.0, -2.0), (8.0, -1.0)]),
        Tool::Cut => {
            bar(-9.0, -2.5, 0.0);
            bar(2.5, 9.0, 0.0);
            for y in [-6.0, -2.0, 2.0, 6.0] {
                line(&[(0.0, y - 1.2), (0.0, y + 1.2)]);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Glyph {
    Start,
    Play,
    Stop,
    Loop,
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// Transport and window signs, in the same weight as the tools.
pub fn glyph(p: &Painter, centre: Pos2, glyph: Glyph, color: Color32) {
    let at = |x: f32, y: f32| centre + vec2(x, y);
    let pen = Stroke::new(1.5, color);
    let thin = Stroke::new(1.0, color);
    let fill = |v: Vec<Pos2>| {
        p.add(Shape::convex_polygon(v, color, Stroke::NONE));
    };
    let line = |v: &[(f32, f32)], pen: Stroke| {
        p.line(v.iter().map(|v| at(v.0, v.1)).collect(), pen);
    };
    let square = |x: f32, y: f32, size: f32| {
        p.rect_stroke(Rect::from_min_size(at(x, y), vec2(size, size)), 0.0, thin, StrokeKind::Inside);
    };
    match glyph {
        Glyph::Start => {
            line(&[(-5.0, -5.0), (-5.0, 5.0)], pen);
            fill(vec![at(-3.5, 0.0), at(5.0, -5.0), at(5.0, 5.0)]);
        }
        Glyph::Play => fill(vec![at(-4.0, -6.0), at(6.0, 0.0), at(-4.0, 6.0)]),
        Glyph::Stop => {
            p.rect_filled(Rect::from_center_size(centre, vec2(10.0, 10.0)), 1.0, color);
        }
        Glyph::Loop => {
            line(&[(-7.0, 1.0), (-7.0, -4.0), (4.0, -4.0)], pen);
            line(&[(7.0, -1.0), (7.0, 4.0), (-4.0, 4.0)], pen);
            fill(vec![at(3.0, -7.0), at(6.5, -4.0), at(3.0, -1.0)]);
            fill(vec![at(-3.0, 7.0), at(-6.5, 4.0), at(-3.0, 1.0)]);
        }
        Glyph::Minimise => line(&[(-5.0, 0.5), (5.0, 0.5)], thin),
        Glyph::Maximise => square(-5.0, -5.0, 10.0),
        Glyph::Restore => {
            square(-5.0, -3.0, 8.0);
            line(&[(-2.5, -3.0), (-2.5, -5.5), (5.5, -5.5), (5.5, 2.5), (3.0, 2.5)], thin);
        }
        Glyph::Close => {
            line(&[(-5.0, -5.0), (5.0, 5.0)], thin);
            line(&[(-5.0, 5.0), (5.0, -5.0)], thin);
        }
    }
}
