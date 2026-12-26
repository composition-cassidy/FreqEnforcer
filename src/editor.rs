//! The note editor: drawing, hit tests and what each tool does to the notes.
use crate::app::{App, Tool, set_ceiling};
use crate::dsp::world::FRAME;
use crate::song::{Bgm, Note, Song, TimeMap, Vibrato, note_name};
use crate::source::{PEAK_BLOCK, midi};
use crate::theme::{Tokens, bold, mix};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Mesh, PointerButton, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};

const KEYS: f32 = 60.0;
const RULER: f32 = 22.0;
const OVERVIEW: f32 = 36.0;
/// Height of the backing track, and of the strip that offers to add one.
const LANE: f32 = 44.0;
const NO_LANE: f32 = 22.0;
/// How close the pointer must be to an edge, seam or handle.
const GRAB: f32 = 7.0;
/// For areas that work by pointer only. Tab skips them: the shortcuts and the panel do the same by keyboard.
const POINT: Sense = Sense::CLICK.union(Sense::DRAG);
/// Height of the tab with a note's name.
const TAB: f32 = 15.0;

fn is_black(midi: i64) -> bool {
    matches!(midi.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

pub struct View {
    /// Time at the left edge (s) and pitch at the top edge (MIDI).
    pub x0: f64,
    pub top: f64,
    /// Pixels per second and per semitone.
    pub sx: f64,
    pub sy: f64,
    /// Zoom to the selection, or to everything, on the next frame.
    pub fit: bool,
}

impl Default for View {
    fn default() -> Self {
        View { x0: 0.0, top: 72.0, sx: 120.0, sy: 20.0, fit: true }
    }
}

/// A drag on the backing track: where it began, the track as it was then, and which edge is held (-1, 1 or 0).
pub struct BgmDrag {
    from: f32,
    was: Bgm,
    edge: i8,
}

pub struct Drag {
    from: Pos2,
    /// The song and the selection when the drag began; every frame starts over from it.
    song: Song,
    sel: Vec<usize>,
    grab: Grab,
    /// Main tool: true once the drag turned out to be sideways.
    sideways: Option<bool>,
    /// Pitch drag: how far the mouse is, before snapping.
    free: Option<f64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Body(usize),
    Left(usize),
    Right(usize),
    /// Time handle `1` of note `0`.
    Handle(usize, usize),
    Marquee,
}

/// Canvas coordinates.
#[derive(Clone, Copy)]
struct Space {
    rect: Rect,
    x0: f64,
    top: f64,
    sx: f64,
    sy: f64,
}

impl Space {
    fn x(&self, t: f64) -> f32 {
        self.rect.left() + ((t - self.x0) * self.sx) as f32
    }
    fn y(&self, m: f64) -> f32 {
        self.rect.top() + ((self.top - m) * self.sy) as f32
    }
    fn t(&self, x: f32) -> f64 {
        self.x0 + (x - self.rect.left()) as f64 / self.sx
    }
    fn body(&self, n: &Note) -> Rect {
        let half = (self.sy as f32 * 0.46).clamp(5.0, 22.0);
        Rect::from_x_y_ranges(self.x(n.out.0)..=self.x(n.out.1), self.y(n.pitch) - half..=self.y(n.pitch) + half)
    }
}

impl App {
    pub fn editor(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        let (_, mut rest) = (ui.allocate_rect(full, Sense::hover()), full);
        let overview = Rect::from_min_size(full.min, vec2(full.width(), OVERVIEW));
        rest.min.y += OVERVIEW;
        let ruler = Rect::from_min_max(rest.min + vec2(KEYS, 0.0), pos2(rest.right(), rest.top() + RULER));
        let lane = if self.song.bgm.is_some() { LANE } else { NO_LANE };
        let lane = Rect::from_min_max(rest.min + vec2(KEYS, RULER), pos2(rest.right(), rest.top() + RULER + lane));
        let canvas = Rect::from_min_max(pos2(lane.left(), lane.bottom()), rest.max);
        let keys = Rect::from_min_max(pos2(rest.left(), lane.bottom()), pos2(rest.left() + KEYS, rest.bottom()));
        if canvas.width() < 50.0 || canvas.height() < 50.0 {
            return;
        }
        self.navigate(ui, canvas);
        let s = Space { rect: canvas, x0: self.view.x0, top: self.view.top, sx: self.view.sx, sy: self.view.sy };
        self.interact(ui, s);
        self.song.carry_tails();
        self.draw_grid(ui, s, ruler);
        self.draw_notes(ui, s);
        self.draw_top(ui, s, ruler);
        self.keyboard(ui, s, keys);
        self.quick_controls(ui, s);
        self.overview(ui, overview, s);
        self.bgm_lane(ui, s, lane);

        let r = ui.interact(ruler, ui.scope_id().with("ruler"), POINT);
        if r.hovered() {
            self.hint = "Click or drag to move the playhead.".into();
        }
        if let Some(p) = r.interact_pointer_pos() {
            self.seek(s.t(p.x));
        }
    }

    /// The backing track on the same time line as the notes: drag it to place it, its edges to trim it.
    fn bgm_lane(&mut self, ui: &mut Ui, s: Space, lane: Rect) {
        let t = self.theme();
        let head = Rect::from_min_max(pos2(lane.left() - KEYS, lane.top()), lane.left_bottom());
        ui.painter().rect_filled(head.union(lane), 0.0, t.bg1);
        ui.painter().hline(head.left()..=lane.right(), lane.bottom() - 0.5, Stroke::new(1.0, t.line));
        ui.painter().text(head.left_top() + vec2(6.0, 4.0), Align2::LEFT_TOP, "BGM", bold(11.0), t.fg2);
        let Some(bgm) = self.song.bgm.clone() else {
            self.bgm_drag = None;
            let r = ui.interact(lane, ui.scope_id().with("add bgm"), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a backing track"));
            if r.hovered() || r.has_focus() {
                ui.painter().rect_filled(lane, 0.0, t.bg3);
                self.hint = "Put your backing track under the vocal, to line it up and export them together.".into();
            }
            let text = if self.loading_bgm() { "Reading the backing track\u{2026}" } else { "+  Add a backing track (BGM)" };
            ui.painter().text(lane.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), t.fg2);
            if r.clicked() {
                self.ask_bgm();
            }
            return;
        };
        let mut new = bgm.clone();

        let level = Rect::from_min_max(pos2(head.left() + 4.0, head.top() + 20.0), pos2(head.right() - 4.0, head.bottom() - 4.0));
        let format = |v: f64, _: std::ops::RangeInclusive<usize>| format!("{v:.0}\u{2009}dB").replace('-', "\u{2212}");
        let parse = |s: &str| s.trim().trim_end_matches("dB").trim().replace('\u{2212}', "-").parse::<f64>().ok();
        let d = egui::DragValue::new(&mut new.gain_db).update_while_editing(false).range(-40.0..=12.0).speed(0.2);
        let r = ui.put(level, d.custom_formatter(format).custom_parser(parse));
        ui.ctx().accesskit_node_builder(r.id, |node| node.set_label("Backing track level"));
        if r.hovered() {
            self.hint = "Volume of the backing track. Drag, or click and type.".into();
        }

        let backing = self.backing.as_ref().filter(|b| b.0 == bgm.path).map(|b| b.1.clone());
        let clip = Rect::from_x_y_ranges(s.x(bgm.start + bgm.trim.0)..=s.x(bgm.end()), lane.top() + 3.0..=lane.bottom() - 4.0);
        let p = ui.painter_at(lane);
        p.rect_filled(clip, 3.0, t.bg2);
        if let Some(b) = &backing {
            let color = if bgm.mute { t.fg_off } else { mix(t.bg2, t.wave, 0.8) };
            let gain = 10f32.powf(bgm.gain_db as f32 / 20.0);
            let per_s = b.sr as f64 / PEAK_BLOCK as f64;
            let block = |x: f32| (((s.t(x) - bgm.start) * per_s).max(0.0) as usize).min(b.peaks.len() - 1);
            let mut mesh = Mesh::default();
            let mut x = clip.left().max(lane.left());
            while x < clip.right().min(lane.right()) {
                let (i, j) = (block(x), block(x + 1.0));
                let top = b.peaks[i..=j.max(i)].iter().fold(0f32, |m, v| m.max(*v));
                let h = ((top * gain).min(1.0) * 0.5 * clip.height()).max(0.5);
                mesh.add_colored_rect(Rect::from_min_max(pos2(x, clip.center().y - h), pos2(x + 1.0, clip.center().y + h)), color);
                x += 1.0;
            }
            p.add(Shape::mesh(mesh));
        }
        p.rect_stroke(clip, 3.0, Stroke::new(1.0, t.line_ctl), StrokeKind::Inside);
        // bars and beats over the waveform, to line up by eye
        let (beat, bar) = (self.song.beat(), self.song.beats_per_bar as f64);
        let step = if beat * s.sx >= 8.0 { 1.0 } else { bar };
        if step * beat * s.sx >= 8.0 {
            let first = ((s.x0 - self.song.grid_start) / beat / step).floor() as i64;
            let beats = (first..).map(|i| i as f64 * step);
            for (b, x) in beats.map(|b| (b, s.x(self.song.grid_start + b * beat))).take_while(|v| v.1 <= lane.right()) {
                let on_bar = (b / bar - (b / bar).round()).abs() < 1e-6;
                p.vline(p.round_to_pixel_center(x), lane.y_range(), Stroke::new(1.0, t.fg1.gamma_multiply(if on_bar { 0.55 } else { 0.25 })));
            }
        }
        let file = bgm.path.file_name().unwrap_or_default().to_string_lossy();
        let state = match (&backing, bgm.mute) {
            (None, _) if self.loading_bgm() => "Reading ",
            (None, _) => "Missing: ",
            (_, true) => "Muted: ",
            _ => "",
        };
        let name = p.layout_no_wrap(format!("{state}{file}"), FontId::proportional(11.0), t.fg1);
        let at = pos2(clip.left().max(lane.left()) + 6.0, clip.top() + 2.0);
        p.rect_filled(Rect::from_min_size(at, name.size()).expand2(vec2(3.0, 0.0)), 2.0, t.bg2);
        p.galley(at, name, t.fg1);
        p.vline(s.x(self.playhead()), lane.y_range(), Stroke::new(1.0, t.fg1));

        let r = ui.interact(clip.intersect(lane), ui.scope_id().with("bgm"), POINT);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "Backing track"));
        let edge = |x: f32| match x {
            x if x < clip.left() + GRAB => -1,
            x if x > clip.right() - GRAB => 1,
            _ => 0,
        };
        if let Some(p) = r.hover_pos() {
            ui.ctx().set_cursor_icon(if edge(p.x) == 0 { CursorIcon::Grab } else { CursorIcon::ResizeHorizontal });
            self.hint = "Drag to move the backing track, its beat snaps to the grid; an edge trims it. Alt or Shift moves freely. Right-click for more.".into();
        }
        if r.drag_started_by(PointerButton::Primary)
            && let Some(from) = ui.input(|i| i.pointer.press_origin())
        {
            self.bgm_drag = Some(BgmDrag { from: from.x, was: bgm.clone(), edge: edge(from.x) });
        }
        if let (Some(d), Some(p)) = (&self.bgm_drag, r.interact_pointer_pos()) {
            let mods = ui.input(|i| i.modifiers);
            let snap = self.snap_time && !mods.alt && !mods.shift;
            let fine = if mods.shift { 0.1 } else { 1.0 };
            let dt = (p.x - d.from) as f64 / s.sx * fine;
            let length = backing.as_ref().map_or(d.was.trim.1, |b| b.duration());
            new = d.was.clone();
            match d.edge {
                -1 => new.trim.0 = (d.was.trim.0 + dt).min(d.was.trim.1 - 0.1).max(0.0),
                1 => new.trim.1 = (d.was.trim.1 + dt).clamp(d.was.trim.0 + 0.1, length.max(d.was.trim.0 + 0.1)),
                // a second of it always stays where it can be reached
                _ => new.start = (d.was.start + dt).clamp(1.0 - d.was.trim.1, 3000.0),
            }
            if snap {
                match d.edge {
                    -1 => new.trim.0 = (self.song.snap_time(new.start + new.trim.0) - new.start).min(d.was.trim.1 - 0.1).max(0.0),
                    1 => new.trim.1 = (self.song.snap_time(new.start + new.trim.1) - new.start).min(length).max(d.was.trim.0 + 0.1),
                    _ => {
                        // its first beat, or else its start, goes on a whole beat
                        let anchor = backing.as_ref().and_then(|b| b.tempo).map_or(new.trim.0, |t| t.1);
                        let from = new.start + anchor - self.song.grid_start;
                        new.start += (from / beat).round() * beat - from;
                    }
                }
            }
        }
        if !r.dragged() {
            self.bgm_drag = None;
        }
        let mut remove = false;
        r.context_menu(|ui| {
            if ui.button(if new.mute { "Unmute" } else { "Mute" }).clicked() {
                new.mute = !new.mute;
                ui.close();
            }
            if ui.button("Fit the grid to this track").clicked() {
                self.fit_grid();
                ui.close();
            }
            if ui.button("Start at the playhead").clicked() {
                new.start = self.cursor - new.trim.0;
                ui.close();
            }
            if ui.button("Undo the trim").clicked() {
                new.trim = (0.0, backing.as_ref().map_or(new.trim.1, |b| b.duration()));
                ui.close();
            }
            ui.separator();
            if ui.button("Replace\u{2026}").clicked() {
                self.ask_bgm();
                ui.close();
            }
            if ui.button("Remove").clicked() {
                remove = true;
                ui.close();
            }
        });
        if new != bgm {
            self.song.bgm = Some(new);
        }
        if remove {
            self.song.bgm = None;
        }
    }

    fn navigate(&mut self, ui: &Ui, canvas: Rect) {
        let end = self.end();
        if std::mem::take(&mut self.view.fit) {
            let notes: Vec<&Note> = match self.sel.len() {
                0 => self.song.notes.iter().collect(),
                _ => self.sel.iter().map(|&i| &self.song.notes[i]).collect(),
            };
            let (a, b) = if self.sel.is_empty() { (0.0, end) } else { (notes[0].out.0 - 0.1, notes[notes.len() - 1].out.1 + 0.1) };
            // a long recording opens at a readable zoom instead of all at once
            let b = if self.sel.is_empty() { b.min(a + 12.0) } else { b };
            self.view.x0 = a.max(0.0);
            self.view.sx = canvas.width() as f64 / (b - self.view.x0).max(0.2);
            let pitches = || notes.iter().filter(|n| n.pitched && n.len() > 0.12).map(|n| n.pitch); // blips do not count
            let (low, high) = (pitches().fold(f64::MAX, f64::min), pitches().fold(f64::MIN, f64::max));
            let (low, high) = if low > high { (50.0, 64.0) } else { (low - 3.0, high + 3.0) };
            self.view.sy = (canvas.height() as f64 / (high - low)).clamp(10.0, 40.0);
            self.view.top = (high + low) / 2.0 + canvas.height() as f64 / self.view.sy / 2.0;
        }
        // straight from the wheel: egui's own deltas glide for a few frames after the wheel has stopped
        let (scroll, zoom, mods, at, pan) = ui.input(|i| {
            let (mut scroll, mut zoom) = (egui::Vec2::ZERO, 1.0f32);
            for e in &i.events {
                match e {
                    egui::Event::Zoom(by) => zoom *= by,
                    egui::Event::MouseWheel { unit, delta, modifiers, .. } => {
                        let d = *delta
                            * match unit {
                                egui::MouseWheelUnit::Point => 1.0,
                                egui::MouseWheelUnit::Line => 40.0,
                                egui::MouseWheelUnit::Page => canvas.height(),
                            };
                        match (modifiers.command, modifiers.shift) {
                            (true, _) => zoom *= (d.y / 200.0).exp(),
                            (_, true) => scroll.x += d.x + d.y,
                            _ => scroll += d,
                        }
                    }
                    _ => {}
                }
            }
            let pan = if i.pointer.button_down(PointerButton::Middle) { i.pointer.delta() } else { egui::Vec2::ZERO };
            (scroll, zoom, i.modifiers, i.pointer.hover_pos(), pan)
        });
        let v = &mut self.view;
        // the wheel works over the backing track and the ruler too
        if let Some(p) = at.filter(|p| canvas.with_min_y(canvas.top() - LANE).contains(*p) && ui.ui_contains_pointer()) {
            let (px, py) = ((p.x - canvas.left()) as f64, (p.y - canvas.top()) as f64);
            let (t, m) = (v.x0 + px / v.sx, v.top - py / v.sy);
            if zoom != 1.0 {
                v.sx = (v.sx * zoom as f64).clamp(5.0, 4000.0);
                v.x0 = t - px / v.sx;
            } else if mods.alt {
                v.sy = (v.sy * (scroll.y as f64 * 0.005).exp()).clamp(6.0, 80.0);
                v.top = m + py / v.sy;
            } else {
                v.x0 -= (scroll.x + pan.x) as f64 / v.sx;
                v.top += (scroll.y + pan.y) as f64 / v.sy;
            }
        }
        if self.playing() && self.drag.is_none() {
            // follow the playhead page by page
            let (now, width) = (self.playhead(), canvas.width() as f64 / self.view.sx);
            if now < self.view.x0 || now > self.view.x0 + width {
                self.view.x0 = now;
            }
        }
        let v = &mut self.view;
        v.x0 = v.x0.clamp(0.0, (end - 0.5 * canvas.width() as f64 / v.sx).max(0.0));
        let rows = canvas.height() as f64 / v.sy;
        v.top = v.top.clamp(rows.min(24.0), 120.0f64.max(rows));
    }

    /// The note under the pointer and which part of it.
    fn hit(&self, s: Space, p: Pos2) -> Option<Grab> {
        let near = |i: &usize| s.body(&self.song.notes[*i]).expand2(vec2(3.0, 4.0)).contains(p);
        let i = self.sel.iter().copied().find(near).or_else(|| (0..self.song.notes.len()).rev().find(near))?;
        let (n, r) = (&self.song.notes[i], s.body(&self.song.notes[i]));
        if self.tool == Tool::Handle {
            let x = |h: &(f64, f64)| s.x(n.out.0 + h.1 * n.len());
            if let Some(h) = n.handles.iter().position(|h| (x(h) - p.x).abs() < GRAB) {
                return Some(Grab::Handle(i, h));
            }
        }
        if matches!(self.tool, Tool::Main | Tool::Time) {
            let grab = GRAB.min(r.width() / 4.0);
            if p.x < r.left() + grab {
                return Some(Grab::Left(i));
            }
            if p.x > r.right() - grab {
                return Some(Grab::Right(i));
            }
        }
        Some(Grab::Body(i))
    }

    /// Note whose end is the seam nearest to time `t`, seen from note `i`.
    fn seam(&self, i: usize, t: f64) -> usize {
        let n = &self.song.notes[i];
        if i > 0 && t < (n.out.0 + n.out.1) / 2.0 { i - 1 } else { i }
    }

    fn interact(&mut self, ui: &mut Ui, s: Space) {
        let r = ui.interact(s.rect, ui.scope_id().with("canvas"), POINT);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Note editor"));
        let mods = ui.input(|i| i.modifiers);
        if let Some(p) = r.hover_pos() {
            let icon = match (self.hit(s, p), self.tool) {
                (_, Tool::Cut) => CursorIcon::VerticalText,
                (Some(Grab::Left(_) | Grab::Right(_) | Grab::Handle(..)), _) => CursorIcon::ResizeHorizontal,
                (Some(_), Tool::Main) => CursorIcon::Move,
                (Some(_), Tool::Time | Tool::Handle | Tool::Transition | Tool::Fade | Tool::Vibrato) => CursorIcon::ResizeHorizontal,
                (Some(_), _) => CursorIcon::ResizeVertical,
                _ => CursorIcon::Default,
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let pointer = r.interact_pointer_pos();
        if let Some(p) = pointer.filter(|_| r.double_clicked()) {
            self.double_click(s, p);
        } else if let Some(p) = pointer.filter(|_| r.clicked()) {
            let hit = self.hit(s, p).and_then(|g| g.note());
            match hit {
                Some(i) if self.tool == Tool::Cut => {
                    let b = s.body(&self.song.notes[i]);
                    if p.x - b.left() > GRAB && b.right() - p.x > GRAB {
                        self.cut(i, s.t(p.x));
                    }
                }
                Some(i) if mods.shift || mods.command => match self.sel.binary_search(&i) {
                    Ok(k) => drop(self.sel.remove(k)),
                    Err(k) => self.sel.insert(k, i),
                },
                Some(i) => self.sel = vec![i],
                None => {
                    self.sel.clear();
                    self.seek(s.t(p.x));
                }
            }
        }
        // a note sounds from the moment it is pressed, before the drag is one
        if r.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed())
            && matches!(self.tool, Tool::Main | Tool::Pitch)
            && let Some(p) = pointer
            && let Some(Grab::Body(i)) = self.hit(s, p)
        {
            self.hold(i, s.t(p.x));
        }
        if r.drag_started_by(PointerButton::Primary) {
            let from = ui.input(|i| i.pointer.press_origin()).or(pointer).unwrap_or_default();
            let grab = self.hit(s, from).unwrap_or(Grab::Marquee);
            if let Some(i) = grab.note()
                && !self.sel.contains(&i)
            {
                if mods.shift || mods.command {
                    self.sel.push(i);
                    self.sel.sort();
                } else {
                    self.sel = vec![i];
                }
            }
            if grab == Grab::Marquee && !(mods.shift || mods.command) {
                self.sel.clear();
            }
            self.drag = Some(Drag { from, song: self.song.clone(), sel: self.sel.clone(), grab, sideways: None, free: None });
        }
        if let (Some(mut d), Some(p)) = (self.drag.take(), pointer) {
            self.dragged(s, &mut d, p, mods);
            if r.dragged() {
                self.drag = Some(d);
            }
        }
        if self.held.is_some() {
            let sideways = self.drag.as_ref().is_some_and(|d| d.sideways == Some(true));
            if sideways || self.playing() || !ui.input(|i| i.pointer.primary_down()) {
                self.release();
            } else {
                self.bend_held();
            }
        }
        let menu_at = r.secondary_clicked().then_some(pointer).flatten().and_then(|p| self.hit(s, p)).and_then(|g| g.note());
        if let Some(i) = menu_at.filter(|i| !self.sel.contains(i)) {
            self.sel = vec![i];
        }
        r.context_menu(|ui| self.menu(ui));
        self.tool_wheel(ui.ctx(), &r);
    }

    fn menu(&mut self, ui: &mut Ui) {
        let sel = self.sel.clone();
        let Some(&first) = sel.first() else {
            ui.label("Right-click a note to edit it.");
            if self.can_paste() && ui.button("Paste at the playhead").clicked() {
                self.paste();
                ui.close();
            }
            return;
        };
        let (ctx, can_paste) = (ui.ctx().clone(), self.can_paste());
        let mut item = |ui: &mut Ui, name: &str, f: &mut dyn FnMut(&mut App)| {
            if ui.button(name).clicked() {
                f(self);
                ui.close();
            }
        };
        item(ui, "Cut", &mut |a| {
            a.copy(&ctx);
            a.delete();
        });
        item(ui, "Copy", &mut |a| a.copy(&ctx));
        if can_paste {
            item(ui, "Paste at the playhead", &mut |a| a.paste());
        }
        item(ui, "Delete", &mut |a| a.delete());
        ui.separator();
        item(ui, "Snap to the key", &mut |a| a.song.correct_pitch(&sel, 1.0));
        item(ui, "Flatten the pitch", &mut |a| sel.iter().for_each(|&i| (a.song.notes[i].modulation, a.song.notes[i].drift) = (0.0, 0.0)));
        item(ui, "Mute or unmute", &mut |a| {
            let on = sel.iter().any(|&i| !a.song.notes[i].mute);
            sel.iter().for_each(|&i| a.song.notes[i].mute = on);
        });
        ui.separator();
        item(ui, "Join with the next note", &mut |a| a.join(first));
        item(ui, "Let neighbours stretch along", &mut |a| {
            for &i in &sel {
                // only notes that touch can be joined
                let touch = |a: &Note, b: &Note| b.out.0 - a.out.1 < 1e-6;
                if i + 1 < a.song.notes.len() && touch(&a.song.notes[i], &a.song.notes[i + 1]) {
                    a.song.notes[i].joined = true;
                }
            }
        });
        item(ui, "Separate from neighbours", &mut |a| {
            for &i in &sel {
                a.song.notes[i].joined = false;
                if i > 0 {
                    a.song.notes[i - 1].joined = false;
                }
            }
        });
        ui.separator();
        item(ui, "Reset", &mut |a| a.reset(&sel));
    }

    fn double_click(&mut self, s: Space, p: Pos2) {
        let Some(grab) = self.hit(s, p) else { return };
        let Some(i) = grab.note() else { return };
        let seam = self.seam(i, s.t(p.x));
        let sel = if self.sel.contains(&i) { self.sel.clone() } else { vec![i] };
        if self.tool == Tool::Cut {
            // the first click of the pair may have cut right beside the seam, but never within reach of it
            if (s.x(self.song.notes[seam].out.1) - p.x).abs() <= GRAB {
                self.join(seam);
            }
            return;
        }
        if self.tool == Tool::Transition {
            self.song.notes[seam].transition = 50.0;
            return;
        }
        let mute = !self.song.notes[i].mute;
        if matches!(self.tool, Tool::Main | Tool::Pitch) {
            return self.song.correct_pitch(&sel, 1.0);
        }
        for &i in &sel {
            let n = &mut self.song.notes[i];
            match self.tool {
                Tool::Modulation => n.modulation = 1.0,
                Tool::Drift => n.drift = 1.0,
                Tool::Vibrato => n.vibrato = Vibrato::default(),
                Tool::Formant => n.formant = 0.0,
                Tool::Level => n.mute = mute,
                Tool::Fade => (n.fade_in, n.fade_out) = (0.0, 0.0),
                Tool::Sibilants => n.sibilant_db = 0.0,
                Tool::Attack => n.attack = 0.0,
                _ => {}
            }
        }
        if let Grab::Handle(i, h) = grab {
            self.song.notes[i].handles.remove(h);
        }
    }

    /// Applies the drag so far, starting over from the state before it.
    fn dragged(&mut self, s: Space, d: &mut Drag, p: Pos2, mods: egui::Modifiers) {
        let fine = if mods.shift { 0.1 } else { 1.0 };
        let (dx, dy) = ((p.x - d.from.x) as f64 * fine, (p.y - d.from.y) as f64 * fine);
        let dt = dx / s.sx;
        let Some(hit) = d.grab.note() else {
            let area = Rect::from_two_pos(d.from, p);
            let inside = (0..self.song.notes.len()).filter(|&i| s.body(&self.song.notes[i]).intersects(area));
            self.sel = inside.chain(d.sel.iter().copied()).collect();
            self.sel.sort();
            self.sel.dedup();
            return;
        };
        self.song = d.song.clone();
        let start = d.song.notes[hit].clone();
        let snap_time = self.snap_time && !mods.alt;
        if let Grab::Left(i) | Grab::Right(i) = d.grab {
            let right = d.grab == Grab::Right(i);
            let edge = if right { start.out.1 } else { start.out.0 };
            let dt = if snap_time { self.song.snap_time(edge + dt) - edge } else { dt };
            if self.tool == Tool::Time {
                self.song.move_edge(i, right, dt);
            } else {
                self.song.trim(self.recorded(), i, right, edge + dt);
            }
            return;
        }
        let sideways = match self.tool {
            Tool::Main => *d.sideways.get_or_insert((p.x - d.from.x).abs() > (p.y - d.from.y).abs()),
            t => t == Tool::Time,
        };
        match self.tool {
            Tool::Main | Tool::Time if sideways => {
                // the start of the note goes on the grid: it is the edge one sees
                let dt = if snap_time { self.song.snap_time(start.out.0 + dt) - start.out.0 } else { dt };
                self.move_notes(&d.sel, dt);
            }
            Tool::Main | Tool::Pitch => {
                let want = start.pitch - dy / s.sy;
                d.free = Some(want - start.pitch);
                let by = if self.snap_pitch && !mods.alt { self.song.snap_pitch(want) - start.pitch } else { want - start.pitch };
                for &i in &d.sel {
                    let n = &mut self.song.notes[i];
                    n.pitch = (n.pitch + by).clamp(0.0, 127.0);
                }
            }
            Tool::Transition => {
                let i = self.seam(hit, s.t(d.from.x));
                let n = &mut self.song.notes[i];
                n.transition = (n.transition + dt * 2000.0).clamp(0.0, 400.0);
            }
            Tool::Handle => {
                let before = self.time_map(&d.song);
                let n = &mut self.song.notes[hit];
                let at = |x: f32| ((s.t(x) - n.out.0) / n.len()).clamp(0.0, 1.0);
                let h = match d.grab {
                    Grab::Handle(_, h) => h,
                    _ => {
                        // a new handle, placed where the note already is at that moment
                        let o = at(d.from.x).clamp(0.02, 0.98);
                        let src = (before.src(n.out.0 + o * n.len()) - n.src.0) / (n.src.1 - n.src.0);
                        let h = n.handles.partition_point(|h| h.1 < o);
                        n.handles.insert(h, (src.clamp(0.001, 0.999), o));
                        h
                    }
                };
                let gap = 0.01;
                let low = if h > 0 { n.handles[h - 1].1 } else { 0.0 } + gap;
                let high = n.handles.get(h + 1).map_or(1.0, |h| h.1) - gap;
                if low < high {
                    n.handles[h].1 = (n.handles[h].1 + dt / n.len()).clamp(low, high);
                }
            }
            Tool::Vibrato => {
                let n = &mut self.song.notes[hit];
                let at = |x: f32| ((s.t(x) - start.out.0) / start.len()).clamp(0.0, 1.0);
                if (p.x - d.from.x).abs() > 8.0 {
                    let (a, b) = (at(d.from.x), at(p.x));
                    (n.vibrato.from, n.vibrato.to) = (a.min(b), a.max(b));
                }
                let depth = if start.vibrato.depth > 0.0 { start.vibrato.depth } else { 40.0 };
                n.vibrato.depth = (depth - dy * 0.5).clamp(0.0, 200.0);
            }
            Tool::Fade => {
                let left = s.t(d.from.x) < (start.out.0 + start.out.1) / 2.0;
                for &i in &d.sel {
                    let n = &mut self.song.notes[i];
                    let most = n.len() * 1000.0;
                    if left {
                        n.fade_in = (n.fade_in + dt * 1000.0).clamp(0.0, most);
                    } else {
                        n.fade_out = (n.fade_out - dt * 1000.0).clamp(0.0, most);
                    }
                }
            }
            tool => {
                for &i in &d.sel {
                    let n = &mut self.song.notes[i];
                    match tool {
                        Tool::Modulation => n.modulation = (n.modulation - dy / 100.0).clamp(-1.0, 3.0),
                        Tool::Drift => n.drift = (n.drift - dy / 100.0).clamp(-1.0, 3.0),
                        Tool::Formant => n.formant = (n.formant - dy / 20.0).clamp(-12.0, 12.0),
                        Tool::Level => n.gain_db = (n.gain_db - dy / 8.0).clamp(-40.0, 12.0),
                        Tool::Sibilants => n.sibilant_db = (n.sibilant_db - dy / 8.0).clamp(-40.0, 12.0),
                        Tool::Attack => n.attack = (n.attack - dy / 100.0).clamp(-1.0, 1.0),
                        _ => {}
                    }
                }
            }
        }
    }

    fn time_map(&self, song: &Song) -> TimeMap {
        TimeMap::new(&song.notes, self.src.as_ref().map_or(0.0, |s| s.duration()))
    }

    /// The value the current tool works on, as text.
    fn readout(&self, n: &Note) -> String {
        let moved = n.pitch - n.orig;
        let moved = if moved.abs() >= 0.005 { format!("  moved {moved:+.2} st") } else { String::new() };
        let pitch = format!("{} {:+.0} ct{moved}", note_name(n.pitch), (n.pitch - n.pitch.round()) * 100.0);
        let text = match self.tool {
            Tool::Modulation => format!("{:.0} %", n.modulation * 100.0),
            Tool::Drift => format!("{:.0} %", n.drift * 100.0),
            Tool::Vibrato if n.vibrato.depth > 0.0 => format!("{:.0} ct, {:.1} Hz", n.vibrato.depth, n.vibrato.rate),
            Tool::Transition => format!("{:.0} ms", n.transition),
            Tool::Formant => format!("{:+.1} st", n.formant),
            Tool::Level => format!("{:+.1} dB", n.gain_db),
            Tool::Fade => format!("{:.0} / {:.0} ms", n.fade_in, n.fade_out),
            Tool::Sibilants => format!("{:+.1} dB", n.sibilant_db),
            Tool::Attack => format!("{:+.0} %", n.attack * 100.0),
            _ if n.pitched => pitch,
            _ => String::new(),
        };
        text.replace('-', "\u{2212}")
    }

    // ---------------------------------------------------------------- drawing

    fn draw_grid(&self, ui: &Ui, s: Space, ruler: Rect) {
        let t = self.theme();
        let p = ui.painter_at(s.rect);
        let (hi, lo) = (s.top.ceil() as i64 + 1, (s.top - s.rect.height() as f64 / s.sy).floor() as i64 - 1);
        for m in lo.max(0)..=hi.min(127) {
            let (a, b) = (s.y(m as f64 + 0.5), s.y(m as f64 - 0.5));
            let inside = self.song.in_scale(m);
            if if self.song.scale == 0 { is_black(m) } else { !inside } {
                p.rect_filled(Rect::from_x_y_ranges(s.rect.x_range(), a..=b), 0.0, t.row_off);
            }
            let root = m.rem_euclid(12) == self.song.root as i64;
            p.hline(s.rect.x_range(), p.round_to_pixel_center(b), Stroke::new(1.0, if root { t.grid_beat } else { t.grid_step }));
        }

        let r = ui.painter_at(ruler);
        r.rect_filled(ruler, 0.0, t.bg1);
        let beat = self.song.beat() * s.sx;
        let bar = self.song.beats_per_bar as f64;
        // the finest step that keeps lines at least 8 px apart
        let steps = [self.song.grid, 1.0, bar, bar * 4.0, bar * 16.0, bar * 64.0];
        let step = steps.into_iter().find(|v| v * beat >= 8.0).unwrap_or(bar * 256.0);
        let label = [1.0, bar, bar * 4.0, bar * 16.0, bar * 64.0].into_iter().find(|v| v * beat >= 34.0).unwrap_or(bar * 256.0);
        let whole = |v: f64, of: f64| (v / of - (v / of).round()).abs() < 1e-6;
        let first = ((s.x0 - self.song.grid_start) / self.song.beat() / step).floor() as i64;
        for i in first.. {
            let b = i as f64 * step;
            let x = s.x(self.song.grid_start + b * self.song.beat());
            if x > s.rect.right() {
                break;
            }
            let color = if whole(b, bar) { t.grid_bar } else if whole(b, 1.0) { t.grid_beat } else { t.grid_step };
            p.vline(p.round_to_pixel_center(x), s.rect.y_range(), Stroke::new(1.0, color));
            if whole(b, label) && b >= -1e-6 {
                let (n, rest) = ((b / bar + 1e-6).floor(), (b.rem_euclid(bar) + 1e-6).floor());
                let text = if rest < 0.5 { format!("{}", n + 1.0) } else { format!("{}.{}", n + 1.0, rest + 1.0) };
                r.vline(r.round_to_pixel_center(x), ruler.top() + 12.0..=ruler.bottom(), Stroke::new(1.0, t.line_ctl));
                r.text(pos2(x + 4.0, ruler.center().y), Align2::LEFT_CENTER, text, FontId::proportional(11.0), if rest < 0.5 { t.fg1 } else { t.fg3 });
            }
        }
        r.hline(ruler.x_range(), ruler.bottom() - 0.5, Stroke::new(1.0, t.line));
    }

    /// How far off the key a note is: 0 within 10 cents, 1 from a quarter tone.
    fn off_key(&self, n: &Note) -> f32 {
        let off = (n.pitch - self.song.snap_pitch(n.pitch)).abs();
        if n.pitched && off >= 0.1 { (off as f32 * 2.0).min(1.0) } else { 0.0 }
    }

    /// The keyboard: shows which keys belong to the scale and which one sounds, and forces the selection onto a key.
    fn keyboard(&mut self, ui: &mut Ui, s: Space, rect: Rect) {
        let t = self.theme();
        let r = ui.interact(rect, ui.scope_id().with("keyboard"), Sense::CLICK);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, "Keyboard"));
        let under = r.hover_pos().map(|p| (s.top - (p.y - rect.top()) as f64 / s.sy).round().clamp(0.0, 127.0));
        if let Some(key) = under {
            self.hint = match self.sel.is_empty() {
                true => "Select notes first, or Ctrl+A for all of them. Then click a key to force them onto it.".into(),
                false => format!("Click to force {} onto {}.", self.who(), note_name(key)),
            };
            if r.clicked() {
                for i in self.sel.clone() {
                    if self.song.notes[i].pitched {
                        self.song.notes[i].pitch = key;
                    }
                }
            }
        }
        let now = self.playhead();
        let sounding = self.song.notes.iter().find(|n| n.pitched && !n.mute && n.out.0 <= now && now < n.out.1);
        let sounding = sounding.filter(|_| self.playing()).map(|n| n.pitch.round() as i64);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, t.ink);
        let (hi, lo) = (s.top.ceil() as i64 + 1, (s.top - s.rect.height() as f64 / s.sy).floor() as i64 - 1);
        let label_all = s.sy >= 13.0;
        for m in lo.max(0)..=hi.min(127) {
            let lane = Rect::from_x_y_ranges(rect.x_range(), s.y(m as f64 + 0.5)..=s.y(m as f64 - 0.5));
            let (black, inside, root) = (is_black(m), self.song.in_scale(m), m.rem_euclid(12) == self.song.root as i64);
            let lit = sounding == Some(m) || (under == Some(m as f64) && !self.sel.is_empty());
            let (face, text) = match (lit, black) {
                (true, _) => (t.accent, t.accent_fg),
                (_, true) => (t.ink, t.key),
                // keys outside the scale are worn down
                _ => (if inside { t.key } else { mix(t.key, t.ink, 0.35) }, t.ink),
            };
            // ivory shows behind a black key, which stops short like a real one
            if black {
                p.rect_filled(lane, 0.0, mix(t.key, t.ink, if inside { 0.0 } else { 0.35 }));
                p.hline(rect.x_range(), lane.center().y, (1.0, t.ink));
            }
            let key = if black { lane.with_max_x(rect.left() + KEYS * 0.68) } else { lane.shrink2(vec2(0.0, 0.5)) };
            p.rect_filled(key, egui::CornerRadius { ne: 3, se: 3, nw: 0, sw: 0 }, face);
            if label_all || root {
                let color = if inside || lit { text } else { mix(face, text, 0.55) };
                let font = if root && self.song.scale > 0 { bold(11.0) } else { FontId::proportional(11.0) };
                p.text(pos2(rect.left() + 6.0, lane.center().y), Align2::LEFT_CENTER, note_name(m as f64), font, color);
            }
        }
        p.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, t.ink));
    }

    /// The settings people reach for most, right under the selected notes, with their names on.
    fn quick_controls(&mut self, ui: &mut Ui, s: Space) {
        type Get = fn(&mut Note) -> &mut f64;
        const ALL: [(&str, Get, f64, f64, f64, f64, &str, &str); 4] = [
            ("Modulation", |n| &mut n.modulation, -100.0, 300.0, 100.0, 100.0, "%", "How much the pitch wobbles. 100 % as sung, 0 % flat. Right-click resets."),
            ("Drift", |n| &mut n.drift, -100.0, 300.0, 100.0, 100.0, "%", "How much the pitch slowly slides off. 100 % as sung, 0 % steady. Right-click resets."),
            ("Formant", |n| &mut n.formant, -12.0, 12.0, 0.0, 1.0, "st", "Up for a brighter voice, down for a darker one. The pitch stays. Right-click resets."),
            ("Level", |n| &mut n.gain_db, -40.0, 12.0, 0.0, 1.0, "dB", "Volume of the notes. Right-click resets."),
        ];
        if !self.quick() || self.tool != Tool::Main || self.drag.is_some() || self.playing() {
            return;
        }
        let on_screen = |i: &&usize| s.body(&self.song.notes[**i]).intersects(s.rect);
        let Some(area) = self.sel.iter().filter(on_screen).map(|&i| s.body(&self.song.notes[i])).reduce(Rect::union) else { return };
        let pitched = self.sel.iter().any(|&i| self.song.notes[i].pitched);
        let shown = if pitched { &ALL[..] } else { &ALL[3..] };
        let t = self.theme();
        let cell = vec2(74.0, 44.0);
        let size = vec2(cell.x * shown.len() as f32, cell.y);
        let room = s.rect.shrink(6.0);
        let x = area.left().clamp(room.left(), (room.right() - size.x).max(room.left()));
        // under the notes or above their names, wherever it hides fewer other notes; else at the bottom of the window
        let covers = |y: &f32| {
            let strip = Rect::from_min_size(pos2(x, *y), size);
            self.song.notes.iter().filter(|n| n.pitched && s.body(n).intersects(strip)).count()
        };
        let places = [area.bottom() + 10.0, area.top() - TAB - 8.0 - size.y];
        let y = places.into_iter().filter(|y| *y >= room.top() && y + size.y <= room.bottom()).min_by_key(covers).unwrap_or(room.bottom() - size.y);
        let strip = Rect::from_min_size(pos2(x, y), size);
        ui.interact(strip, ui.scope_id().with("quick"), POINT); // so a near miss does not hit a note behind
        ui.painter_at(s.rect).rect(strip, 4.0, t.bg1, Stroke::new(1.0, t.line_ctl), StrokeKind::Outside);
        for (i, &(name, get, low, high, neutral, scale, unit, hint)) in shown.iter().enumerate() {
            let at = Rect::from_min_size(strip.min + vec2(i as f32 * cell.x, 0.0), cell);
            let (first, mixed) = self.shared(get);
            let mut v = first * scale;
            let color = if first * scale == neutral && !mixed { t.fg2 } else { t.accent };
            let name = if mixed { format!("{name} *") } else { name.into() };
            ui.painter().text(at.center_top() + vec2(0.0, 4.0), Align2::CENTER_TOP, &name, FontId::proportional(11.0), color);
            let decimals = if high - low < 100.0 { 1 } else { 0 };
            let format = move |v: f64, _: std::ops::RangeInclusive<usize>| format!("{v:.decimals$}\u{2009}{unit}").replace('-', "\u{2212}");
            let parse = |s: &str| s.trim().trim_end_matches(unit).trim().replace('\u{2212}', "-").parse::<f64>().ok();
            let d = egui::DragValue::new(&mut v).update_while_editing(false).range(low..=high).speed((high - low) / 300.0);
            let r = ui.put(Rect::from_min_max(at.min + vec2(3.0, 18.0), at.max - vec2(3.0, 2.0)), d.custom_formatter(format).custom_parser(parse));
            ui.ctx().accesskit_node_builder(r.id, |node| node.set_label(format!("{name} value")));
            if r.secondary_clicked() {
                v = neutral;
            }
            if r.hovered() {
                self.hint = format!("Drag sideways, or click and type. {hint}");
            }
            if v != first * scale {
                self.targets().iter().for_each(|&i| *get(&mut self.song.notes[i]) = v / scale);
            }
        }
    }

    fn draw_notes(&self, ui: &Ui, s: Space) {
        let t = self.theme();
        let Some(src) = &self.src else { return };
        let p = ui.painter_at(s.rect);
        let loudest = src.peaks.iter().fold(1e-6f32, |m, v| m.max(v.1.max(-v.0)));
        let hover = ui.input(|i| i.pointer.hover_pos()).filter(|p| s.rect.contains(*p)).and_then(|p| self.hit(s, p)).and_then(|g| g.note());
        let visible: Vec<usize> = (0..self.song.notes.len())
            .filter(|&i| {
                let n = &self.song.notes[i];
                s.x(n.out.1) >= s.rect.left() && s.x(n.out.0) <= s.rect.right()
            })
            .collect();
        for &i in &visible {
            let n = &self.song.notes[i];
            let (r, selected) = (s.body(n), self.sel.contains(&i));
            let off = self.off_key(n);
            if n.mute {
                p.rect_stroke(r, 3.0, Stroke::new(1.0, t.fg_off), StrokeKind::Inside);
            } else if n.pitched {
                // an ivory key with the voice printed on it; off the key it turns orange
                p.rect(r, 3.0, mix(t.key, t.off, 0.22 * off), Stroke::new(1.5, t.ink), StrokeKind::Inside);
                // blue or orange, never a blend: halfway between them is the grey of a breath
                let voice = if off == 0.0 { t.wave } else { mix(t.key, t.off, 0.45 + 0.55 * off) };
                p.add(self.wave(s, n, r, src, loudest, voice));
            } else {
                p.rect_filled(r, 3.0, mix(t.bg0, t.line_ctl, 0.18));
                p.add(self.wave(s, n, r, src, loudest, mix(t.bg0, t.line_ctl, 0.8)));
                p.rect_stroke(r, 3.0, Stroke::new(1.0, t.line_ctl), StrokeKind::Inside);
            }
            if selected {
                p.rect_stroke(r, 3.0, Stroke::new(2.5, t.accent), StrokeKind::Outside);
            }
            if let Some(d) = &self.drag
                && selected
                && d.grab != Grab::Marquee
                && let Some(mut ghost) = d.song.notes.get(i).cloned()
            {
                // where the mouse has it while the note itself snaps; sideways, where it came from
                ghost.pitch += d.free.unwrap_or(0.0);
                if (ghost.out, ghost.pitch) != (n.out, n.pitch) {
                    p.rect_stroke(s.body(&ghost), 3.0, Stroke::new(1.0, t.fg2), StrokeKind::Inside);
                }
            }
            if n.fade_in > 0.0 {
                let x = s.x(n.out.0 + n.fade_in / 1000.0);
                p.line_segment([r.left_bottom(), pos2(x, r.top())], Stroke::new(2.0, t.ink));
            }
            if n.fade_out > 0.0 {
                let x = s.x(n.out.1 - n.fade_out / 1000.0);
                p.line_segment([pos2(x, r.top()), r.right_bottom()], Stroke::new(2.0, t.ink));
            }
            if self.tool == Tool::Handle {
                for h in &n.handles {
                    let x = s.x(n.out.0 + h.1 * n.len());
                    p.vline(x, r.top() - 5.0..=r.bottom() + 5.0, Stroke::new(2.0, t.accent));
                    p.circle_filled(pos2(x, r.top() - 5.0), 3.5, t.accent);
                }
            }
            if self.tool == Tool::Vibrato && n.vibrato.depth > 0.0 {
                let (a, b) = (s.x(n.out.0 + n.vibrato.from * n.len()), s.x(n.out.0 + n.vibrato.to * n.len()));
                p.hline(a..=b, r.bottom() + 5.0, Stroke::new(3.0, t.accent));
            }
            if matches!(self.tool, Tool::Main | Tool::Time | Tool::Cut) && !n.joined && i + 1 < self.song.notes.len() && self.song.notes[i + 1].out.0 - n.out.1 < 1e-6 {
                // a hard cut between notes that touch
                p.vline(r.right(), r.top() - 4.0..=r.bottom() + 4.0, Stroke::new(2.0, t.line_ctl));
            }
        }
        self.draw_curve(&p, s, t);
        let mut label_end = f32::MIN;
        for &i in &visible {
            let (n, r) = (&self.song.notes[i], s.body(&self.song.notes[i]));
            let (selected, strong) = (self.sel.contains(&i), self.sel.contains(&i) || hover == Some(i));
            let cents = (n.pitch - n.pitch.round()) * 100.0;
            let mut text = match (strong, n.pitched) {
                (true, _) => self.readout(n),
                (_, true) => note_name(n.pitch),
                _ => String::new(),
            };
            if n.mute {
                text = format!("Muted {text}");
            }
            if text.is_empty() {
                continue;
            }
            let (face, ink) = match (selected, n.pitched && !n.mute) {
                (true, _) => (t.accent, t.accent_fg),
                (_, true) => (mix(t.key, t.off, 0.22 * self.off_key(n)), t.ink),
                _ => (t.bg2, t.fg1),
            };
            let mut name = p.layout_no_wrap(text.clone(), bold(11.0), ink);
            let fits = |w: f32| w + 10.0 <= r.width();
            if !strong && !n.mute && cents.abs() >= 10.0 {
                let longer = p.layout_no_wrap(format!("{text} {cents:+.0}").replace('-', "\u{2212}"), bold(11.0), ink);
                name = if fits(longer.size().x) { longer } else { name };
            }
            // the name sits on a tab that makes the note the shape of a white key beside a black one
            let above = r.top() - TAB >= s.rect.top();
            let y = if above { r.top() - TAB } else { r.bottom() };
            let left = r.left().max(s.rect.left());
            let tab = Rect::from_min_size(pos2(left, y), vec2(name.size().x + 10.0, TAB));
            if !strong && (tab.left() < label_end || !fits(name.size().x)) {
                continue; // no room; hovering still shows it
            }
            let round = if above { egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 } } else { egui::CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 } };
            p.rect_filled(tab.expand2(vec2(0.0, 1.0)), round, face);
            label_end = tab.right();
            p.galley(tab.left_center() + vec2(5.0, -name.size().y / 2.0), name, ink);
        }
    }

    /// The waveform of a note, as it plays.
    fn wave(&self, s: Space, n: &Note, r: Rect, src: &crate::source::Source, loudest: f32, color: Color32) -> Shape {
        let per_s = src.sr as f64 / PEAK_BLOCK as f64;
        let (a, b) = (r.left().max(s.rect.left()), r.right().min(s.rect.right()));
        let columns = ((b - a) / 1.5).ceil().max(1.0) as usize;
        let mut mesh = Mesh::default();
        let gain = 10f32.powf(n.gain_db as f32 / 20.0) / loudest;
        let block = |x: f32| ((self.map.src(s.t(x)) * per_s) as usize).min(src.peaks.len() - 1);
        for c in 0..=columns {
            let x = a + (b - a) * c as f32 / columns as f32;
            let (i, j) = (block(x - 0.75), block(x + 0.75));
            let top = src.peaks[i..=j.max(i)].iter().fold(0f32, |m, v| m.max(v.1.max(-v.0)));
            let h = ((top * gain).sqrt().min(1.0) * 0.5 * (r.height() - 2.0)).max(0.5);
            mesh.colored_vertex(pos2(x, r.center().y - h), color);
            mesh.colored_vertex(pos2(x, r.center().y + h), color);
            if c > 0 {
                let k = 2 * c as u32;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k, k + 1);
            }
        }
        Shape::mesh(mesh)
    }

    /// Edited pitch in front, the sung one behind it where they differ.
    fn draw_curve(&self, p: &egui::Painter, s: Space, t: &Tokens) {
        let first = (s.x0 / FRAME) as usize;
        let last = ((s.t(s.rect.right()) / FRAME) as usize + 2).min(self.curve.len());
        if first >= last {
            return;
        }
        let step = (1.0 / (FRAME * s.sx)).ceil().max(1.0) as usize;
        let start = first - first % step; // keeps the same frames while scrolling
        let mut runs: Vec<(Vec<Pos2>, Vec<Pos2>, bool)> = vec![];
        let mut open = false;
        let mut last_midi = 0f32;
        for i in (start..last).step_by(step) {
            let c = &self.curve[i];
            if c.voiced {
                // a leap within one frame is the tracker changing its mind, not a glide
                if !open || (c.edited - last_midi).abs() > 1.5 * step as f32 {
                    runs.push((vec![], vec![], false));
                }
                let run = runs.last_mut().unwrap();
                let x = s.x(i as f64 * FRAME);
                run.0.push(pos2(x, s.y(c.edited as f64)));
                run.1.push(pos2(x, s.y(c.sung as f64)));
                run.2 |= (c.edited - c.sung).abs() > 0.02;
            }
            (open, last_midi) = (c.voiced, c.edited);
        }
        for (edited, sung, differ) in runs {
            if (edited.len() * step) as f64 * FRAME < 0.03 {
                continue; // a few stray frames say nothing about the melody
            }
            if differ {
                p.line(sung, Stroke::new(1.5, t.sung));
            }
            p.line(edited.clone(), Stroke::new(4.0, t.halo));
            p.line(edited, Stroke::new(1.75, t.curve));
        }
    }

    fn draw_top(&self, ui: &Ui, s: Space, ruler: Rect) {
        let t = self.theme();
        let p = ui.painter_at(s.rect);
        if let (Some(Drag { grab: Grab::Marquee, from, .. }), Some(to)) = (&self.drag, ui.input(|i| i.pointer.latest_pos())) {
            p.rect(Rect::from_two_pos(*from, to), 0.0, t.accent.gamma_multiply(0.15), Stroke::new(1.0, t.accent), StrokeKind::Inside);
        }
        if self.tool == Tool::Cut
            && let Some(at) = ui.input(|i| i.pointer.hover_pos())
            && let Some(i) = self.hit(s, at).and_then(|g| g.note())
        {
            let r = s.body(&self.song.notes[i]);
            p.vline(at.x, r.top() - 4.0..=r.bottom() + 4.0, Stroke::new(1.0, t.accent));
        }
        let r = ui.painter_at(ruler);
        if let Some((a, b)) = self.loop_range() {
            let (a, b) = (s.x(a), s.x(b));
            r.rect_filled(Rect::from_x_y_ranges(a..=b, ruler.top()..=ruler.top() + 4.0), 0.0, t.accent);
            for x in [a, b] {
                p.vline(x, s.rect.y_range(), Stroke::new(1.0, t.accent));
            }
        }
        let x = s.x(self.playhead());
        p.vline(x, s.rect.y_range(), Stroke::new(1.0, t.fg1));
        let (top, y) = (ruler.bottom() - 8.0, ruler.bottom());
        r.add(Shape::convex_polygon(vec![pos2(x - 5.0, top), pos2(x + 5.0, top), pos2(x, y)], t.fg1, Stroke::NONE));
    }

    /// The whole recording in one strip; drag to scroll.
    fn overview(&mut self, ui: &mut Ui, rect: Rect, s: Space) {
        let t = self.theme();
        let r = ui.interact(rect, ui.scope_id().with("overview"), POINT);
        if r.hovered() {
            self.hint = "The whole recording, with edited notes in blue. Drag to scroll. Ctrl+wheel zooms time, Alt+wheel zooms pitch, Z fits the selection.".into();
        }
        let (end, width) = (self.end(), rect.width() as f64);
        if let Some(p) = r.interact_pointer_pos() {
            let seen = s.rect.width() as f64 / s.sx;
            self.view.x0 = ((p.x - rect.left()) as f64 / width * end - seen / 2.0).max(0.0);
        }
        let Some(src) = &self.src else { return };
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, t.bg1);
        let per_s = src.sr as f64 / PEAK_BLOCK as f64;
        let loudest = src.peaks.iter().fold(1e-6f32, |m, v| m.max(v.1.max(-v.0)));
        let mut mesh = Mesh::default();
        for x in 0..rect.width() as usize {
            let at = |x: usize| ((self.map.src(x as f64 / width * end) * per_s) as usize).min(src.peaks.len() - 1);
            let (i, j) = (at(x), at(x + 1));
            let top = src.peaks[i..=j.max(i)].iter().fold(0f32, |m, v| m.max(v.1.max(-v.0))) / loudest;
            let over = x as f64 / width * end > self.map.end(); // only the backing track goes on there
            let h = if over { 0.0 } else { (top * 0.5 * (rect.height() - 6.0)).max(0.5) };
            let x = rect.left() + x as f32;
            mesh.add_colored_rect(Rect::from_min_max(pos2(x, rect.center().y - h), pos2(x + 1.0, rect.center().y + h)), mix(t.bg1, t.line_ctl, 0.55));
        }
        p.add(Shape::mesh(mesh));
        let pitches = || self.song.notes.iter().filter(|n| n.pitched).map(|n| n.pitch);
        let (low, high) = (pitches().fold(f64::MAX, f64::min), pitches().fold(f64::MIN, f64::max));
        for n in self.song.notes.iter().filter(|n| n.pitched) {
            let y = rect.bottom() - 6.0 - ((n.pitch - low) / (high - low).max(1.0)) as f32 * (rect.height() - 12.0);
            let x = |time: f64| rect.left() + (time / end * width) as f32;
            p.hline(x(n.out.0)..=x(n.out.1).max(x(n.out.0) + 1.5), y, Stroke::new(2.0, if n.edited() { t.accent } else { t.fg1 }));
        }
        let x = |time: f64| rect.left() + (time / end * width) as f32;
        let seen = Rect::from_x_y_ranges(x(s.x0)..=x(s.t(s.rect.right())).min(rect.right()), rect.y_range());
        p.rect(seen, 0.0, t.fg1.gamma_multiply(0.08), Stroke::new(1.0, t.fg2), StrokeKind::Inside);
        p.vline(x(self.playhead()), rect.y_range(), Stroke::new(1.0, t.fg1));
        p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, t.line));
    }

    /// The harmonic limiter of the selected note. Each dot is the ceiling of one harmonic of that note.
    pub fn limiter(&mut self, ui: &mut Ui) {
        let t = self.theme();
        let pitched = self.sel.iter().copied().find(|&i| self.song.notes[i].pitched);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Harmonic limiter").color(t.fg1));
            let Some(i) = pitched else { return };
            let n = &self.song.notes[i];
            let others = if self.sel.len() > 1 { format!(" and {} more", self.sel.len() - 1) } else { String::new() };
            ui.label(egui::RichText::new(format!("Note {}, {}{others}", i + 1, note_name(n.pitch))).color(t.fg2));
            if ui.add_enabled(n.ceilings.iter().any(|c| *c < 0.0), egui::Button::new("Reset")).clicked() {
                self.sel.iter().for_each(|&i| self.song.notes[i].ceilings = Default::default());
            }
            // the same by keyboard, and for exact values
            let count = self.levels.as_ref().map_or(1, |l| l.2.peaks.len().max(1));
            let mut h = self.harmonic.min(count - 1) + 1;
            let l = ui.label("Harmonic");
            ui.add(egui::DragValue::new(&mut h).update_while_editing(false).range(1..=count).speed(0.05)).labelled_by(l.id);
            self.harmonic = h - 1;
            let mut db = self.song.notes[i].ceilings[h - 1];
            let l = ui.label("Ceiling");
            let format = |v: f64, _: std::ops::RangeInclusive<usize>| format!("{v:.1}").replace('-', "\u{2212}");
            let parse = |s: &str| s.trim().trim_end_matches("dB").trim().replace('\u{2212}', "-").parse::<f64>().ok();
            let d = egui::DragValue::new(&mut db).update_while_editing(false).range(-60.0..=0.0).speed(0.2).suffix("\u{2009}dB");
            if ui.add(d.custom_formatter(format).custom_parser(parse)).labelled_by(l.id).changed() {
                set_ceiling(&mut self.song.notes, &self.sel, h - 1, db);
            }
        });
        let (rect, r) = ui.allocate_exact_size(ui.available_size(), POINT);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Harmonic limiter plot"));
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 2.0, t.bg0);
        let say = |text: &str| {
            p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.0), t.fg2);
        };
        let Some(i) = pitched else { return say("Select a note to limit its harmonics.") };
        let current = self.levels.as_ref().is_some_and(|l| (l.0, l.1) == (self.got, i));
        if let (false, false, Some(rendered)) = (current, self.rendering(), &self.rendered) {
            self.levels = Some((self.got, i, rendered.levels(&self.song.notes[i])));
        }
        // while a new render runs, the old picture of the same note stays up
        if self.levels.as_ref().is_none_or(|l| l.1 != i) {
            return say("Rendering\u{2026}");
        }
        let Some((_, _, levels)) = &self.levels else { return };
        if levels.peaks.is_empty() {
            return say("This note is too short to read its harmonics.");
        }
        let plot = Rect::from_min_max(rect.min + vec2(40.0, 10.0), rect.max - vec2(10.0, 18.0));
        let (f_lo, f_hi) = (levels.f0 * 0.6, levels.f0 * levels.peaks.len() as f64 * 1.15);
        let top = (levels.peaks.iter().copied().fold(-120.0, f64::max) / 10.0).ceil() * 10.0 + 5.0;
        let bottom = top - 75.0;
        let x = |f: f64| plot.left() + plot.width() * ((f / f_lo).ln() / (f_hi / f_lo).ln()) as f32;
        let y = |db: f64| plot.top() + plot.height() * ((top - db.clamp(bottom, top)) / (top - bottom)) as f32;
        let font = FontId::proportional(11.0);
        let mut db = (top / 20.0).floor() * 20.0;
        while db > bottom {
            p.hline(plot.x_range(), y(db), Stroke::new(1.0, t.grid_step));
            p.text(pos2(plot.left() - 6.0, y(db)), Align2::RIGHT_CENTER, format!("{db:.0}").replace('-', "\u{2212}"), font.clone(), t.fg3);
            db -= 20.0;
        }
        for f in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
            if f > f_lo && f < f_hi {
                p.vline(x(f), plot.y_range(), Stroke::new(1.0, t.grid_step));
                let text = if f >= 1000.0 { format!("{}k", f / 1000.0) } else { format!("{f}") };
                p.text(pos2(x(f), plot.bottom() + 4.0), Align2::CENTER_TOP, text, font.clone(), t.fg3);
            }
        }
        let line: Vec<Pos2> = levels.spectrum.iter().filter(|v| v.0 > f_lo && v.0 < f_hi).map(|v| pos2(x(v.0), y(v.1))).collect();
        p.line(line, Stroke::new(1.0, t.line_ctl));

        let dots: Vec<Pos2> = levels.peaks.iter().zip(1..).zip(self.song.notes[i].ceilings).map(|((l, h), c)| pos2(x(levels.f0 * h as f64), y(l + c))).collect();
        let id = r.id.with("harmonic");
        let held: Option<usize> = ui.data(|d| d.get_temp(id));
        let nearest = |at: Pos2| (0..dots.len()).min_by(|&a, &b| (dots[a].x - at.x).abs().total_cmp(&(dots[b].x - at.x).abs()));
        let pointed = held.or(r.hover_pos().and_then(nearest));
        for (h, (dot, level)) in dots.iter().zip(&levels.peaks).enumerate() {
            let c = self.song.notes[i].ceilings[h];
            let color = if c < 0.0 { t.accent } else { t.fg2 };
            p.line_segment([pos2(dot.x, y(*level)), *dot], Stroke::new(3.0, t.warn)); // what the limiter takes away
            p.line_segment([*dot, pos2(dot.x, plot.bottom())], Stroke::new(1.0, color));
            p.circle_filled(*dot, if pointed == Some(h) { 5.5 } else { 4.0 }, color);
            if pointed == Some(h) || c < 0.0 {
                let text = if c < 0.0 { format!("{}: {c:.1} dB", h + 1) } else { format!("{}: {}", h + 1, note_name(midi(levels.f0 * (h + 1) as f64))) };
                p.text(pos2(dot.x, y(*level) - 8.0), Align2::CENTER_BOTTOM, text.replace('-', "\u{2212}"), font.clone(), t.fg1);
            }
        }
        let per_px = (top - bottom) / plot.height() as f64;
        if let (true, Some(at)) = (r.drag_started(), ui.input(|i| i.pointer.press_origin())) {
            if let Some(h) = nearest(at) {
                ui.data_mut(|d| d.insert_temp(id, h));
                self.harmonic = h;
            }
        }
        if let (true, Some(h)) = (r.dragged(), held) {
            let c = self.song.notes[i].ceilings[h] + -r.drag_delta().y as f64 * per_px;
            set_ceiling(&mut self.song.notes, &self.sel, h, c.clamp(-60.0, 0.0));
        }
        if r.drag_stopped() {
            ui.data_mut(|d| d.remove::<usize>(id));
        }
        if let (true, Some(h)) = (r.double_clicked() || r.secondary_clicked(), pointed) {
            set_ceiling(&mut self.song.notes, &self.sel, h, 0.0);
        }
        if r.hovered() {
            self.hint = "Drag a harmonic down to limit it in the selected notes only. Double-click or right-click resets it.".into();
        }
    }
}

impl Grab {
    fn note(self) -> Option<usize> {
        match self {
            Grab::Body(i) | Grab::Left(i) | Grab::Right(i) | Grab::Handle(i, _) => Some(i),
            Grab::Marquee => None,
        }
    }
}
