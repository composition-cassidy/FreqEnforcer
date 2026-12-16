//! Colours and text. Everything comes from the icon: ivory keys, ink edges, one blue. Nothing else in the interface
//! names a colour.
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals, style::WidgetVisuals};

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Theme {
    Dark,
    Light,
    Contrast,
}

pub struct Tokens {
    /// Canvas, rows of the scale.
    pub bg0: Color32,
    /// Canvas, rows outside it.
    pub row_off: Color32,
    /// Panels.
    pub bg1: Color32,
    /// Controls.
    pub bg2: Color32,
    /// Hover and open.
    pub bg3: Color32,
    pub line: Color32,
    pub line_ctl: Color32,
    /// Outline of buttons and fields.
    pub edge: Color32,
    pub fg1: Color32,
    pub fg2: Color32,
    pub fg3: Color32,
    pub fg_off: Color32,
    /// The blue of the icon: selection, what is switched on, and the Enforce button.
    pub accent: Color32,
    pub accent_fg: Color32,
    /// Value fill of number boxes.
    pub fill: Color32,
    pub grid_bar: Color32,
    pub grid_beat: Color32,
    pub grid_step: Color32,
    pub warn: Color32,
    pub err: Color32,
    /// Notes and white keys.
    pub key: Color32,
    /// Text and edges on them, and black keys.
    pub ink: Color32,
    /// Waveform inside a note on the scale, and a quarter tone off it.
    pub wave: Color32,
    pub off: Color32,
    /// Edited pitch, and the halo that keeps it readable on notes and canvas alike.
    pub curve: Color32,
    pub halo: Color32,
    /// Sung pitch.
    pub sung: Color32,
}

const fn c(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

static DARK: Tokens = Tokens {
    bg0: c(0x111a20),
    row_off: c(0x0a1014),
    bg1: c(0x162027),
    bg2: c(0x1f2b33),
    bg3: c(0x2b3a44),
    line: c(0x2b3841),
    line_ctl: c(0x6f808c),
    edge: c(0x5f6f7b),
    fg1: c(0xe8eef2),
    fg2: c(0xadbac3),
    fg3: c(0x8d9ca7),
    fg_off: c(0x566570),
    accent: c(0x5f9edd),
    accent_fg: c(0x001b26),
    fill: c(0x33485a),
    grid_bar: c(0x5d6e7a),
    grid_beat: c(0x35444e),
    grid_step: c(0x212d35),
    warn: c(0xe0a93f),
    err: c(0xf08a7d),
    key: c(0xd9e1e6),
    ink: c(0x001b26),
    wave: c(0x86b1dc),
    off: c(0xd8602a),
    curve: c(0xffffff),
    halo: c(0x001b26),
    sung: c(0x8494a0),
};

static LIGHT: Tokens = Tokens {
    bg0: c(0xf4f7f9),
    row_off: c(0xe1e8ed),
    bg1: c(0xe9eef2),
    bg2: c(0xffffff),
    bg3: c(0xd9e2e9),
    line: c(0xc3ced6),
    line_ctl: c(0x788996),
    edge: c(0x788996),
    fg1: c(0x001b26),
    fg2: c(0x3b4f5d),
    fg3: c(0x556875),
    fg_off: c(0x98a7b1),
    accent: c(0x2b66a5),
    accent_fg: c(0xffffff),
    fill: c(0xc9dcee),
    grid_bar: c(0x7d8e9a),
    grid_beat: c(0xb0bec8),
    grid_step: c(0xcfd9e0),
    warn: c(0x8a5a00),
    err: c(0xb23a2c),
    key: c(0xffffff),
    ink: c(0x001f31),
    wave: c(0x85b3e2),
    off: c(0xd8602a),
    curve: c(0x001b26),
    halo: c(0xffffff),
    sung: c(0x6d7f8b),
};

static CONTRAST: Tokens = Tokens {
    bg0: c(0x000000),
    row_off: c(0x1c1c1c),
    bg1: c(0x0b0b0b),
    bg2: c(0x181818),
    bg3: c(0x303030),
    line: c(0x6a6a6a),
    line_ctl: c(0xb8b8b8),
    edge: c(0x8a8a8a),
    fg1: c(0xffffff),
    fg2: c(0xe4e4e4),
    fg3: c(0xc6c6c6),
    fg_off: c(0x7c7c7c),
    accent: c(0x7cc4ff),
    accent_fg: c(0x000000),
    fill: c(0x3a5c78),
    grid_bar: c(0xa0a0a0),
    grid_beat: c(0x606060),
    grid_step: c(0x363636),
    warn: c(0xffc24a),
    err: c(0xff9a8f),
    key: c(0xffffff),
    ink: c(0x000000),
    wave: c(0x4a94dc),
    off: c(0xe0571a),
    curve: c(0xffffff),
    halo: c(0x000000),
    sung: c(0xa0a0a0),
};

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

impl Theme {
    pub const ALL: [(Theme, &str); 3] = [(Theme::Dark, "Ebony (dark)"), (Theme::Light, "Ivory (light)"), (Theme::Contrast, "High contrast")];

    pub fn tokens(self) -> &'static Tokens {
        match self {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
            Theme::Contrast => &CONTRAST,
        }
    }

    pub fn apply(self, ctx: &egui::Context) {
        let t = self.tokens();
        let mut v = if self == Theme::Light { Visuals::light() } else { Visuals::dark() };
        let widget = |bg: Color32, edge: Color32, fg: Color32| WidgetVisuals {
            bg_fill: bg,
            weak_bg_fill: bg,
            bg_stroke: Stroke::new(1.0, edge),
            corner_radius: CornerRadius::same(2),
            fg_stroke: Stroke::new(1.0, fg),
            expansion: 0.0,
        };
        v.widgets.noninteractive = widget(t.bg1, t.line, t.fg2);
        v.widgets.inactive = widget(t.bg2, t.edge, t.fg1);
        v.widgets.hovered = widget(t.bg3, t.line_ctl, t.fg1);
        v.widgets.active = widget(t.bg3, t.accent, t.fg1);
        v.widgets.open = widget(t.bg3, t.line_ctl, t.fg1);
        v.selection.bg_fill = t.accent;
        v.selection.stroke = Stroke::new(1.0, t.accent_fg);
        v.panel_fill = t.bg1;
        v.window_fill = t.bg1;
        v.window_stroke = Stroke::new(1.0, t.line_ctl);
        v.window_corner_radius = CornerRadius::same(4);
        v.menu_corner_radius = CornerRadius::same(4);
        v.window_shadow = egui::Shadow::NONE;
        v.popup_shadow = egui::Shadow::NONE;
        v.extreme_bg_color = t.bg0;
        v.override_text_color = None;
        ctx.set_theme(if self == Theme::Light { egui::Theme::Light } else { egui::Theme::Dark });
        ctx.all_styles_mut(|s| {
            s.visuals = v.clone();
            s.animation_time = 0.0;
            s.spacing.item_spacing = egui::vec2(4.0, 4.0);
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
            s.spacing.interact_size = egui::vec2(24.0, 24.0);
            let size = |n: f32| FontId::new(n, FontFamily::Proportional);
            s.text_styles = [
                (TextStyle::Small, size(11.0)),
                (TextStyle::Body, size(12.0)),
                (TextStyle::Button, size(12.0)),
                (TextStyle::Heading, size(16.0)),
                (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
            ]
            .into();
        });
    }
}

/// Bold text: the wordmark, headings and note names.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// Segoe UI where Windows has it (tabular figures, covers the symbols used here); egui's own font otherwise.
pub fn install_font(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let mut heavy = f.families[&FontFamily::Proportional].clone();
    for (name, file) in [("segoe", "segoeui.ttf"), ("segoe bold", "segoeuib.ttf")] {
        if let Ok(bytes) = std::fs::read(format!("C:/Windows/Fonts/{file}")) {
            f.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            let family = if name == "segoe" { f.families.get_mut(&FontFamily::Proportional).unwrap() } else { &mut heavy };
            family.insert(0, name.into());
        }
    }
    f.families.insert(FontFamily::Name("bold".into()), heavy);
    ctx.set_fonts(f);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_readable_in_every_theme() {
        let light = |c: Color32| {
            let l = |v: u8| if v < 11 { v as f64 / 255.0 / 12.92 } else { ((v as f64 / 255.0 + 0.055) / 1.055).powf(2.4) };
            0.2126 * l(c.r()) + 0.7152 * l(c.g()) + 0.0722 * l(c.b())
        };
        let ratio = |a, b| (light(a).max(light(b)) + 0.05) / (light(a).min(light(b)) + 0.05);
        for (theme, name) in Theme::ALL {
            let t = theme.tokens();
            for (what, a, b, least) in [
                ("text", t.fg1, t.bg3, 4.5),
                ("labels", t.fg2, t.bg1, 4.5),
                ("small text", t.fg3, t.bg1, 4.5),
                ("values", t.fg1, t.fill, 4.5),
                ("enforce button", t.accent_fg, t.accent, 4.5),
                ("switched on", t.accent, t.bg2, 4.5),
                ("errors", t.err, t.bg1, 4.5),
                ("warnings", t.warn, t.bg1, 4.5),
                ("note names", t.ink, t.key, 4.5),
                ("pitch curve", t.curve, t.halo, 4.5),
                ("bar lines", t.grid_bar, t.bg0, 3.0),
                ("beat lines", t.grid_beat, t.bg0, 1.5),
                ("grid lines", t.grid_step, t.bg0, 1.2),
                ("grid lines on dark rows", t.grid_step, t.row_off, 1.15),
                ("control edges", t.edge, t.bg1, 3.0),
                ("close button", t.bg1, t.err, 4.5),
            ] {
                assert!(ratio(a, b) >= least, "{name}: {what} {:.2}", ratio(a, b));
            }
        }
    }
}
