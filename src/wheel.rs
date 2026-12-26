//! The tool wheel: hold the right button for it, let go on a tool to take that tool. The four groups are the inner ring,
//! the tools of the group in that direction the outer one. A short right-click still opens the menu of the note.
use crate::app::{App, TOOLS, Tool};
use crate::theme::bold;
use eframe::egui::{self, Align2, Color32, FontId, Mesh, Painter, PointerButton, Pos2, Response, Shape, Stroke, Vec2, pos2, vec2};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU};

/// Radii of the empty middle, of the groups and of the tools.
const HOLE: f32 = 28.0;
const GROUPS: f32 = 84.0;
const RIM: f32 = 168.0;
/// Seconds before it shows, so a short right-click does not flash it.
const DELAY: f64 = 0.15;

pub struct Wheel {
    centre: Pos2,
    from: Pos2,
    since: f64,
    /// The mouse has moved, so letting go picks something.
    moved: bool,
}

type Row = (&'static str, Tool, &'static str, egui::Key, &'static str);

/// The groups of the tool list, clockwise from the top. The first one has no title there.
fn groups() -> Vec<(&'static str, Vec<Row>)> {
    let mut out: Vec<(&str, Vec<Row>)> = vec![("Main", vec![])];
    for row in TOOLS {
        if !row.0.is_empty() {
            out.push((row.0, vec![]));
        }
        out.last_mut().unwrap().1.push(row);
    }
    out
}

/// Where tool `k` of `n` sits in its quarter. The lower and left quarters run backwards, to read left to right and down.
fn slot(group: usize, k: usize, n: usize) -> usize {
    if group >= 2 { n - 1 - k } else { k }
}

/// What lies `d` away from the middle: the group, and its tool. In the inner ring that is the first of the group.
fn pointed(d: Vec2) -> Option<(usize, usize)> {
    if d.length() < HOLE {
        return None;
    }
    // quarter turns clockwise, counted from the upper left corner
    let turn = (d.x.atan2(-d.y) + FRAC_PI_4).rem_euclid(TAU) / FRAC_PI_2;
    let g = (turn as usize).min(3);
    let n = groups()[g].1.len();
    let k = slot(g, ((turn.fract() * n as f32) as usize).min(n - 1), n);
    Some((g, if d.length() < GROUPS { 0 } else { k }))
}

/// `r` away from the middle, at `a` clockwise from the top.
fn polar(c: Pos2, r: f32, a: f32) -> Pos2 {
    c + r * vec2(a.sin(), -a.cos())
}

fn sector(p: &Painter, c: Pos2, (r0, r1): (f32, f32), (a0, a1): (f32, f32), fill: Color32, edge: Stroke) {
    let n = 24;
    let arc = |r: f32| (0..=n).map(move |i| polar(c, r, a0 + (a1 - a0) * i as f32 / n as f32));
    let mut mesh = Mesh::default();
    for (i, (a, b)) in arc(r0).zip(arc(r1)).enumerate() {
        mesh.colored_vertex(a, fill);
        mesh.colored_vertex(b, fill);
        if i > 0 {
            let k = 2 * i as u32;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::closed_line(arc(r0).chain(arc(r1).collect::<Vec<_>>().into_iter().rev()).collect(), edge));
}

impl App {
    /// `r` is the canvas; the wheel opens where it is pressed.
    pub fn tool_wheel(&mut self, ctx: &egui::Context, r: &Response) {
        let (pressed, down, at, now) = ctx.input(|i| {
            let p = &i.pointer;
            (p.button_pressed(PointerButton::Secondary), p.button_down(PointerButton::Secondary), p.latest_pos(), i.time)
        });
        let Some(at) = at else {
            self.wheel = None;
            return;
        };
        if pressed && r.is_pointer_button_down_on() && self.drag.is_none() {
            // all of it stays in the window, so near an edge it opens beside the mouse
            let room = ctx.content_rect().shrink(RIM + 4.0);
            let centre = pos2(at.x.min(room.right()).max(room.left()), at.y.min(room.bottom()).max(room.top()));
            self.wheel = Some(Wheel { centre, from: at, since: now, moved: false });
        }
        let Some(w) = &mut self.wheel else { return };
        w.moved |= at.distance(w.from) > 8.0;
        let (centre, moved, wait) = (w.centre, w.moved, w.since + DELAY - now);
        let hit = pointed(at - centre).filter(|_| moved);
        let groups = groups();
        if !down {
            self.wheel = None;
            if let Some((g, k)) = hit {
                self.tool = groups[g].1[k].1;
            }
            return;
        }
        if let Some((g, k)) = hit {
            self.hint = groups[g].1[k].4.into();
        }
        if !moved && wait > 0.0 {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            return;
        }

        let t = self.theme();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("tool wheel")));
        let edge = Stroke::new(1.5, t.ink);
        // as in the tool list, the tool in hand is an ivory key
        let look = |on: bool, held: bool| match (on, held) {
            (true, _) => (t.accent, t.accent_fg),
            (_, true) => (t.key, t.ink),
            _ => (t.bg2, t.fg1),
        };
        p.circle(centre, HOLE, t.bg1, edge);
        crate::art::glyph(&p, centre, crate::art::Glyph::Close, if hit.is_none() { t.fg1 } else { t.fg3 });
        for (g, (name, tools)) in groups.iter().enumerate() {
            let from = g as f32 * FRAC_PI_2 - FRAC_PI_4;
            let open = hit.is_some_and(|h| h.0 == g);
            let (face, ink) = look(open, tools.iter().any(|row| row.1 == self.tool));
            sector(&p, centre, (HOLE, GROUPS), (from, from + FRAC_PI_2), face, edge);
            p.text(polar(centre, (HOLE + GROUPS) / 2.0, from + FRAC_PI_4), Align2::CENTER_CENTER, name, bold(13.0), ink);
            if !open {
                continue;
            }
            let width = FRAC_PI_2 / tools.len() as f32;
            for (k, row) in tools.iter().enumerate() {
                let a = from + slot(g, k, tools.len()) as f32 * width;
                let (face, ink) = look(hit == Some((g, k)), row.1 == self.tool);
                sector(&p, centre, (GROUPS, RIM), (a, a + width), face, edge);
                let mid = polar(centre, (GROUPS + RIM) / 2.0 + 4.0, a + width / 2.0);
                crate::art::icon(&p, mid - vec2(0.0, 9.0), row.1, ink);
                p.text(mid + vec2(0.0, 9.0), Align2::CENTER_CENTER, row.2, FontId::proportional(11.0), ink);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_its_place() {
        let tool = |x: f32, y: f32| pointed(vec2(x, y)).map(|(g, k)| groups()[g].1[k].1);
        assert_eq!(groups().iter().map(|g| (g.0, g.1.len())).collect::<Vec<_>>(), [("Main", 3), ("Pitch", 4), ("Sound", 4), ("Time", 3)]);
        assert_eq!(tool(5.0, 5.0), None);
        // the inner ring gives the first of each group
        assert_eq!([tool(0.0, -50.0), tool(50.0, 0.0), tool(0.0, 50.0), tool(-50.0, 0.0)], [Tool::Main, Tool::Pitch, Tool::Formant, Tool::Time].map(Some));
        // the outer one reads left to right and down, and goes on past the rim
        assert_eq!([tool(-90.0, -110.0), tool(0.0, -900.0), tool(90.0, -110.0)], [Tool::Main, Tool::Vibrato, Tool::Cut].map(Some));
        assert_eq!([tool(110.0, -90.0), tool(110.0, 90.0)], [Tool::Pitch, Tool::Transition].map(Some));
        assert_eq!([tool(-90.0, 110.0), tool(90.0, 110.0)], [Tool::Formant, Tool::Sibilants].map(Some));
        assert_eq!([tool(-110.0, -90.0), tool(-110.0, 90.0)], [Tool::Time, Tool::Attack].map(Some));
    }
}
