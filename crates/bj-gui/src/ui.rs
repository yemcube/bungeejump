//! Look and feel ("Paper Field"): a light paper ground, one field of the brand teal that changes
//! colour with the app's state, Instrument Sans (embedded) for text, Cascadia Mono for small
//! labels and numbers, Segoe Fluent Icons for glyphs.
//!
//! Every widget here animates through `motion` springs: hover lifts a pixel, press sinks and
//! springs back, indicators slide with a small overshoot, new things rise into place. All keys are
//! bounded (slots, not ever-growing ids), so a long session never accumulates animation state.

use crate::motion::{self, Feel};
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};
use std::sync::Arc;

/// Segoe Fluent Icons code points. Where that font is missing (macOS) [`glyph`] draws these
/// as vector shapes instead.
pub mod icon {
    pub const EXPAND: char = '\u{E740}';
    pub const SEND: char = '\u{E724}';
    pub const MINIMIZE: char = '\u{E921}';
    pub const MAXIMIZE: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const CLOSE: char = '\u{E8BB}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const CHECK: char = '\u{E73E}';
    pub const FORWARD: char = '\u{E72A}';
}

#[derive(Clone)]
pub struct Theme {
    pub ground: Color32,
    pub sheet: Color32,
    pub tint: Color32,
    pub line: Color32,
    pub line2: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub teal: Color32,
    pub teal_ink: Color32,
    pub mint: Color32,
    pub amber: Color32,
    pub amber_ink: Color32,
    pub coral: Color32,
    pub red_ink: Color32,
    pub slate: Color32,
    pub paper_on_ink: Color32,
}

impl Theme {
    pub fn paper() -> Theme {
        Theme {
            ground: Color32::from_rgb(244, 246, 245),
            sheet: Color32::WHITE,
            tint: Color32::from_rgb(232, 237, 235),
            line: Color32::from_rgb(226, 232, 230),
            line2: Color32::from_rgb(211, 220, 217),
            ink: Color32::from_rgb(14, 21, 19),
            muted: Color32::from_rgb(86, 101, 95),
            faint: Color32::from_rgb(140, 153, 148),
            teal: Color32::from_rgb(56, 214, 190),
            teal_ink: Color32::from_rgb(10, 122, 105),
            mint: Color32::from_rgb(226, 248, 243),
            amber: Color32::from_rgb(244, 193, 82),
            amber_ink: Color32::from_rgb(150, 98, 0),
            coral: Color32::from_rgb(242, 140, 116),
            red_ink: Color32::from_rgb(190, 62, 42),
            slate: Color32::from_rgb(203, 213, 210),
            paper_on_ink: Color32::from_rgb(244, 246, 245),
        }
    }
}

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}
pub fn mono() -> FontFamily {
    FontFamily::Name("mono".into())
}
fn icons() -> FontFamily {
    FontFamily::Name("icons".into())
}
pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn semi(size: f32) -> FontId {
    FontId::new(size, semibold())
}
pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, mono())
}

static INSTRUMENT: &[u8] = include_bytes!("../assets/fonts/InstrumentSans.ttf");

/// Fonts, light visuals and spacing.
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let weight = |w: f32| {
        let mut d = egui::FontData::from_static(INSTRUMENT);
        d.tweak.coords = egui::epaint::text::VariationCoords::new([("wght", w)]);
        Arc::new(d)
    };
    fonts.font_data.insert("instrument".into(), weight(420.0));
    fonts.font_data.insert("instrument-sb".into(), weight(600.0));
    let dirs: Vec<std::path::PathBuf> = if cfg!(target_os = "macos") {
        ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"].iter().map(std::path::PathBuf::from).collect()
    } else {
        vec![std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts")]
    };
    let mut load = |name: &str, files: &[&str]| -> bool {
        for d in &dirs {
            for f in files {
                if let Ok(b) = std::fs::read(d.join(f)) {
                    fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(b)));
                    return true;
                }
            }
        }
        false
    };
    // Fallbacks for scripts Instrument Sans lacks (Devanagari for Hindi captions, symbols): the
    // Windows fonts, or their macOS counterparts (San Francisco, Kohinoor Devanagari, SF Mono).
    let segoe = load("segoe", &["segoeui.ttf", "SFNS.ttf", "Helvetica.ttc"]);
    let nirmala = load("nirmala", &["Nirmala.ttc", "Nirmala.ttf", "Kohinoor.ttc", "DevanagariMT.ttc"]);
    let symbols = cfg!(target_os = "macos") && load("symbols", &["Apple Symbols.ttf"]);
    let icon_font = load("icons", &["SegoeIcons.ttf", "segmdl2.ttf"]);
    ICON_FONT.store(icon_font, std::sync::atomic::Ordering::Relaxed);
    let mono_font = load("cascadia", &["CascadiaMono.ttf", "consola.ttf", "SFNSMono.ttf", "Menlo.ttc"]);
    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let tail = |first: &str| {
        let mut v = vec![first.to_string()];
        if segoe {
            v.push("segoe".into());
        }
        if nirmala {
            v.push("nirmala".into());
        }
        if symbols {
            v.push("symbols".into());
        }
        v.extend(defaults.iter().cloned());
        if icon_font {
            v.push("icons".into());
        }
        v
    };
    fonts.families.insert(FontFamily::Proportional, tail("instrument"));
    fonts.families.insert(semibold(), tail("instrument-sb"));
    let mut m = if mono_font { vec!["cascadia".to_string()] } else { vec![] };
    m.extend(fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default());
    fonts.families.insert(mono(), m);
    fonts.families.insert(icons(), if icon_font { vec!["icons".into()] } else { tail("instrument") });
    ctx.set_fonts(fonts);

    let t = Theme::paper();
    let mut v = egui::Visuals::light();
    v.panel_fill = t.ground;
    v.window_fill = t.sheet;
    v.extreme_bg_color = t.sheet;
    v.faint_bg_color = t.ground;
    v.override_text_color = None;
    v.selection.bg_fill = t.teal.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, t.teal_ink);
    v.hyperlink_color = t.teal_ink;
    v.text_cursor.stroke = Stroke::new(2.0, t.ink);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(12);
    v.window_stroke = Stroke::new(1.0, t.line2);
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(28) };
    for (w, fill) in [
        (&mut v.widgets.noninteractive, t.sheet),
        (&mut v.widgets.inactive, t.sheet),
        (&mut v.widgets.hovered, t.ground),
        (&mut v.widgets.active, t.tint),
        (&mut v.widgets.open, t.ground),
    ] {
        w.corner_radius = CornerRadius::same(9);
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.fg_stroke = Stroke::new(1.0, t.ink);
        w.bg_stroke = Stroke::new(1.0, t.line2);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.muted);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.faint);
    v.widgets.hovered.expansion = 0.0;
    v.widgets.active.expansion = 0.0;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.slider_width = 180.0;
        s.animation_time = 0.14;
        s.text_styles.insert(egui::TextStyle::Body, body(14.0));
        s.text_styles.insert(egui::TextStyle::Button, body(14.0));
        s.text_styles.insert(egui::TextStyle::Small, body(12.0));
    });
    motion::read_system_setting(ctx);
}

pub fn mix(a: Color32, b: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_srgba_unmultiplied();
    let [br, bg, bb, ba] = b.to_srgba_unmultiplied();
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_unmultiplied(l(ar, br), l(ag, bg), l(ab, bb), l(aa, ba))
}

pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a.clamp(0.0, 1.0))
}

/// Perceived lightness 0..1 (to pick ink or paper text on a coloured ground).
pub fn luma(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// True when the Segoe icon font was found (Windows).
static ICON_FONT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn glyph(p: &egui::Painter, c: Pos2, g: char, size: f32, color: Color32) {
    if ICON_FONT.load(std::sync::atomic::Ordering::Relaxed) || !vector_glyph(p, c, g, size, color) {
        p.text(c, egui::Align2::CENTER_CENTER, g, FontId::new(size, icons()), color);
    }
}

/// The app's icons as strokes, for systems without Segoe Fluent Icons. False for unknown glyphs.
fn vector_glyph(p: &egui::Painter, c: Pos2, g: char, size: f32, color: Color32) -> bool {
    let s = size * 0.5; // half extent
    let w = (size * 0.09).max(1.0);
    let st = Stroke::new(w, color);
    let pt = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    let line = |pts: &[(f32, f32)]| p.add(egui::Shape::line(pts.iter().map(|&(x, y)| pt(x, y)).collect(), st));
    match g {
        icon::MINIMIZE => {
            line(&[(-0.75, 0.0), (0.75, 0.0)]);
        }
        icon::MAXIMIZE => {
            p.rect_stroke(Rect::from_min_max(pt(-0.7, -0.7), pt(0.7, 0.7)), CornerRadius::same((size * 0.08) as u8), st, egui::StrokeKind::Middle);
        }
        icon::RESTORE => {
            p.rect_stroke(Rect::from_min_max(pt(-0.7, -0.4), pt(0.4, 0.7)), CornerRadius::same((size * 0.06) as u8), st, egui::StrokeKind::Middle);
            line(&[(-0.4, -0.4), (-0.4, -0.7), (0.7, -0.7), (0.7, 0.4), (0.4, 0.4)]);
        }
        icon::CLOSE => {
            line(&[(-0.7, -0.7), (0.7, 0.7)]);
            line(&[(0.7, -0.7), (-0.7, 0.7)]);
        }
        icon::CHECK => {
            line(&[(-0.75, 0.05), (-0.25, 0.55), (0.75, -0.55)]);
        }
        icon::FORWARD => {
            line(&[(-0.75, 0.0), (0.75, 0.0)]);
            line(&[(0.2, -0.55), (0.75, 0.0), (0.2, 0.55)]);
        }
        icon::SEND => {
            // A paper plane pointing right.
            p.add(egui::Shape::closed_line(vec![pt(-0.8, -0.75), pt(0.85, 0.0), pt(-0.8, 0.75), pt(-0.45, 0.0)], st));
            line(&[(-0.45, 0.0), (0.2, 0.0)]);
        }
        icon::EXPAND => {
            // Two diagonal arrows pointing to opposite corners.
            line(&[(0.15, -0.75), (0.75, -0.75), (0.75, -0.15)]);
            line(&[(0.75, -0.75), (0.2, -0.2)]);
            line(&[(-0.15, 0.75), (-0.75, 0.75), (-0.75, 0.15)]);
            line(&[(-0.75, 0.75), (-0.2, 0.2)]);
        }
        icon::KEYBOARD => {
            p.rect_stroke(Rect::from_min_max(pt(-0.9, -0.55), pt(0.9, 0.55)), CornerRadius::same((size * 0.1) as u8), st, egui::StrokeKind::Middle);
            let r = w * 0.6;
            for y in [-0.2, 0.1] {
                for i in 0..5 {
                    p.circle_filled(pt(-0.56 + 0.28 * i as f32, y), r, color);
                }
            }
            line(&[(-0.35, 0.35), (0.35, 0.35)]);
        }
        _ => return false,
    }
    true
}

/// A microphone drawn with strokes (any OS); `off` adds a slash.
pub fn mic(p: &egui::Painter, c: Pos2, size: f32, color: Color32, off: bool) {
    let s = size * 0.5;
    let w = (size * 0.1).max(1.2);
    let st = Stroke::new(w, color);
    let body = Rect::from_center_size(c + Vec2::new(0.0, -0.22 * s), Vec2::new(0.62 * s, 1.1 * s));
    p.rect_stroke(body, CornerRadius::same((0.31 * s) as u8), st, egui::StrokeKind::Middle);
    let n = 14;
    let arc: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / n as f32);
            c + Vec2::new(-(0.62 * s) * a.cos(), 0.05 * s + 0.5 * s * a.sin())
        })
        .collect();
    p.add(egui::Shape::line(arc, st));
    p.line_segment([c + Vec2::new(0.0, 0.55 * s), c + Vec2::new(0.0, 0.85 * s)], st);
    p.line_segment([c + Vec2::new(-0.35 * s, 0.85 * s), c + Vec2::new(0.35 * s, 0.85 * s)], st);
    if off {
        p.line_segment([c + Vec2::new(-0.8 * s, -0.85 * s), c + Vec2::new(0.8 * s, 0.85 * s)], Stroke::new(w * 1.2, color));
    }
}

/// Sound waves either side of a dot: "always listening" (hands-free).
pub fn waves(p: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let s = size * 0.5;
    let w = (size * 0.1).max(1.2);
    let st = Stroke::new(w, color);
    p.circle_filled(c, 0.2 * s, color);
    for (r, side) in [(0.5, 1.0), (0.5, -1.0), (0.9, 1.0), (0.9, -1.0)] {
        let n = 10;
        let arc: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = -0.9 + 1.8 * i as f32 / n as f32;
                c + Vec2::new(side * r * s * a.cos(), r * s * a.sin())
            })
            .collect();
        p.add(egui::Shape::line(arc, st));
    }
}

/// Width of `switch_at` for these options.
pub fn switch_w(ui: &egui::Ui, options: &[&str]) -> f32 {
    let font = semi(13.0);
    options.iter().map(|o| ui.painter().layout_no_wrap(o.to_string(), font.clone(), Color32::WHITE).size().x + 24.0).sum::<f32>() + 6.0
}

/// A segmented switch drawn on a coloured field (the window's top band): a white chip slides to
/// the chosen option. Returns its rect and whether the value changed.
pub fn switch_at(ui: &mut egui::Ui, pos: Pos2, value: &mut u8, options: &[&str], ink: Color32, t: &Theme, key: &str, a: f32) -> (Rect, bool) {
    let font = semi(13.0);
    let widths: Vec<f32> = options.iter().map(|o| ui.painter().layout_no_wrap(o.to_string(), font.clone(), ink).size().x + 24.0).collect();
    let rect = Rect::from_min_size(pos, Vec2::new(widths.iter().sum::<f32>() + 6.0, 32.0));
    let id = egui::Id::unique(("switch", key));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut x = rect.left() + 3.0;
    let cells: Vec<Rect> = widths
        .iter()
        .map(|w| {
            let c = Rect::from_min_size(Pos2::new(x, rect.top() + 3.0), Vec2::new(*w, rect.height() - 6.0));
            x += w;
            c
        })
        .collect();
    let mut changed = false;
    if resp.clicked() {
        if let Some(i) = resp.interact_pointer_pos().and_then(|p| cells.iter().position(|c| p.x >= c.left() && p.x < c.right())) {
            if *value as usize != i {
                *value = i as u8;
                changed = true;
            }
        }
    }
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(16), alpha(ink, 0.07 * a), Stroke::new(1.0, alpha(ink, 0.22 * a)), egui::StrokeKind::Inside);
    let sel = cells[(*value as usize).min(cells.len() - 1)];
    let ctx = ui.ctx();
    let l = motion::animate(ctx, id.with("l"), sel.left(), Feel::SMOOTH);
    let r = motion::animate(ctx, id.with("r"), sel.right(), Feel::BOUNCY);
    let chip = Rect::from_min_max(Pos2::new(l, sel.top()), Pos2::new(r.max(l + 8.0), sel.bottom()));
    p.rect_filled(chip, CornerRadius::same(13), alpha(Color32::WHITE, a));
    let hover = resp.hover_pos();
    for (i, (c, o)) in cells.iter().zip(options).enumerate() {
        let on = i == *value as usize;
        let hot = hover.is_some_and(|h| c.contains(h));
        let col = if on { t.ink } else if hot { ink } else { alpha(ink, 0.75) };
        p.text(c.center(), egui::Align2::CENTER_CENTER, *o, if on { font.clone() } else { body(13.0) }, alpha(col, a));
    }
    (rect, changed)
}

/// Hover (0..1, springy) and press (0..1) state of a response, for lift and sink.
pub fn hover_press(ctx: &egui::Context, id: egui::Id, resp: &Response) -> (f32, f32) {
    let h = motion::animate(ctx, id.with("h"), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
    let p = motion::animate(ctx, id.with("p"), if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 }, Feel::BOUNCY);
    (h, p)
}

/// Windows-style caption button (46 x 40) in the field; glyph in the field's text colour.
pub fn caption_button(ui: &mut egui::Ui, rect: Rect, g: char, danger: bool, ink: Color32, k: &str) -> Response {
    let id = egui::Id::unique(("caption", k));
    let resp = ui.interact(rect, id, Sense::click());
    let (h, p) = hover_press(ui.ctx(), id, &resp);
    let painter = ui.painter();
    if h > 0.01 {
        let bg = if danger { Color32::from_rgb(196, 43, 28) } else { alpha(ink, 0.08 + 0.05 * p) };
        painter.rect_filled(rect, CornerRadius::ZERO, alpha(bg, h));
    }
    let col = if danger { mix(ink, Color32::WHITE, h) } else { ink };
    glyph(painter, rect.center(), g, 10.0, alpha(col, 0.85 + 0.15 * h));
    resp
}

#[derive(Clone, Copy, PartialEq)]
pub enum Btn {
    /// Outline on paper.
    Ghost,
    /// Teal fill (on an ink ground).
    Teal,
    /// Outline in the field's text colour (on any coloured ground).
    OnField(Color32),
}

/// A capsule button at a fixed rect. `appear` (0..1) scales it in from 85 % with a fade.
pub fn button_at(ui: &mut egui::Ui, rect: Rect, text: &str, style: Btn, t: &Theme, k: &str, appear: f32) -> Response {
    let id = egui::Id::unique(("btn", k));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    // Named for screen readers and UI Automation.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), text));
    let (h, p) = hover_press(ui.ctx(), id, &resp);
    let s = (0.85 + 0.15 * appear) * (1.0 - 0.03 * p);
    let r = Rect::from_center_size(rect.center() + Vec2::new(0.0, -1.0 * h + 1.0 * p), rect.size() * s);
    let a = motion::clamp01(appear * 1.3);
    let painter = ui.painter();
    let radius = CornerRadius::same((r.height() / 2.0) as u8);
    let (fill, stroke, fg) = match style {
        Btn::Teal => (mix(t.teal, Color32::from_rgb(120, 232, 214), h * 0.5), Stroke::NONE, t.ink),
        Btn::Ghost => (mix(t.sheet, t.ground, h), Stroke::new(1.0, mix(t.line2, t.faint, h)), t.ink),
        Btn::OnField(ink) => (alpha(ink, 0.06 * h), Stroke::new(1.0, alpha(ink, 0.32 + 0.3 * h)), ink),
    };
    painter.rect(r, radius, alpha(fill, a), Stroke::new(stroke.width, alpha(stroke.color, a)), egui::StrokeKind::Inside);
    painter.text(r.center(), egui::Align2::CENTER_CENTER, text, semi(13.5 * s), alpha(fg, a));
    resp
}

/// Width a capsule button needs for `text`.
pub fn button_w(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter().layout_no_wrap(text.into(), semi(13.5), Color32::BLACK).size().x + 30.0
}

/// A capsule button in the layout.
pub fn button(ui: &mut egui::Ui, text: &str, style: Btn, t: &Theme) -> Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(button_w(ui, text), 34.0), Sense::hover());
    let k = format!("{:?}-{text}", ui.scope_id());
    button_at(ui, rect, text, style, t, &k, 1.0)
}

/// Text link whose underline draws from the left on hover.
pub fn link(ui: &mut egui::Ui, text: &str, t: &Theme) -> Response {
    let g = ui.painter().layout_no_wrap(text.into(), body(13.0), t.muted);
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(0.0, 4.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = motion::animate(ui.ctx(), resp.id.with("u"), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
    let col = mix(t.muted, t.ink, h);
    ui.painter().galley(rect.min, g, col);
    if h > 0.01 {
        ui.painter().hline(rect.left()..=rect.left() + rect.width() * h, rect.bottom() - 1.0, Stroke::new(1.0, col));
    }
    resp
}

/// A tab row; the active tab's underline slides (with a little overshoot) to the chosen one.
/// Returns the clicked tab.
pub fn tabs(ui: &mut egui::Ui, left_mid: Pos2, labels: &[&str], selected: usize, ink: Color32) -> Option<usize> {
    let font = body(13.5);
    let mut x = left_mid.x;
    let mut cells = vec![];
    for l in labels {
        let w = ui.painter().layout_no_wrap(l.to_string(), font.clone(), ink).size().x;
        cells.push(Rect::from_min_max(Pos2::new(x - 8.0, left_mid.y - 16.0), Pos2::new(x + w + 8.0, left_mid.y + 16.0)));
        x += w + 26.0;
    }
    let mut clicked = None;
    let base = egui::Id::unique("tabs");
    for (i, (c, l)) in cells.iter().zip(labels).enumerate() {
        let resp = ui.interact(*c, base.with(i), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            clicked = Some(i);
        }
        let on = motion::animate(ui.ctx(), base.with(("on", i)), if i == selected { 1.0 } else { 0.0 }, Feel::SMOOTH);
        let h = motion::animate(ui.ctx(), base.with(("h", i)), if resp.hovered() { 1.0 } else { 0.0 }, Feel::SNAPPY);
        let a = 0.58 + 0.42 * on.max(h * 0.8);
        ui.painter().text(Pos2::new(c.left() + 8.0, left_mid.y - 0.5 * h * (1.0 - on)), egui::Align2::LEFT_CENTER, *l, font.clone(), alpha(ink, a));
    }
    // Underline: left and right edges on separate springs, so it stretches as it travels.
    let sel = cells[selected.min(cells.len() - 1)].shrink2(Vec2::new(8.0, 0.0));
    let going_right = motion::animate(ui.ctx(), base.with("ul"), sel.left(), Feel::SMOOTH) < sel.left();
    let (lf, rf) = if going_right { (Feel::SMOOTH, Feel::BOUNCY) } else { (Feel::BOUNCY, Feel::SMOOTH) };
    let l = motion::animate(ui.ctx(), base.with("l"), sel.left(), lf);
    let r = motion::animate(ui.ctx(), base.with("r"), sel.right(), rf);
    let y = left_mid.y + 13.0;
    ui.painter().rect_filled(Rect::from_min_max(Pos2::new(l, y - 1.0), Pos2::new(r.max(l + 2.0), y + 1.0)), CornerRadius::same(1), ink);
    clicked
}

/// Switch: the knob slides with a small overshoot and stretches while pressed.
pub fn toggle(ui: &mut egui::Ui, on: &mut bool, t: &Theme) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(40.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let ctx = ui.ctx();
    let k = motion::animate(ctx, resp.id.with("k"), if *on { 1.0 } else { 0.0 }, Feel::BOUNCY);
    let c = motion::animate(ctx, resp.id.with("c"), if *on { 1.0 } else { 0.0 }, Feel::SMOOTH);
    let (h, p) = hover_press(ctx, resp.id, &resp);
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), mix(mix(t.line2, t.faint, h * 0.35), t.ink, c));
    let stretch = 5.0 * p;
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, k);
    let knob = Rect::from_center_size(Pos2::new(x + if *on { -stretch / 2.0 } else { stretch / 2.0 }, rect.center().y), Vec2::new(18.0 + stretch, 18.0));
    painter.rect_filled(knob.translate(Vec2::new(0.0, 1.0)), CornerRadius::same(9), Color32::from_black_alpha(22));
    painter.rect_filled(knob, CornerRadius::same(9), Color32::WHITE);
    resp
}

/// Segmented control: a white chip slides (and stretches) to the chosen option.
pub fn segmented(ui: &mut egui::Ui, value: &mut u8, options: &[&str], t: &Theme) -> Response {
    let font = body(13.0);
    let widths: Vec<f32> = options.iter().map(|o| ui.painter().layout_no_wrap(o.to_string(), font.clone(), t.ink).size().x + 24.0).collect();
    let total: f32 = widths.iter().sum::<f32>() + 6.0;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(total, 32.0), Sense::click());
    let mut x = rect.left() + 3.0;
    let cells: Vec<Rect> = widths
        .iter()
        .map(|w| {
            let c = Rect::from_min_size(Pos2::new(x, rect.top() + 3.0), Vec2::new(*w, rect.height() - 6.0));
            x += w;
            c
        })
        .collect();
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if let Some(i) = cells.iter().position(|c| pos.x >= c.left() && pos.x < c.right()) {
                if *value as usize != i {
                    *value = i as u8;
                    resp.mark_changed();
                }
            }
        }
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::same(10), t.tint);
    let sel = cells[(*value as usize).min(cells.len() - 1)];
    let ctx = ui.ctx();
    let cur = motion::animate(ctx, resp.id.with("m"), sel.left(), Feel::SMOOTH);
    let (lf, rf) = if cur < sel.left() { (Feel::SMOOTH, Feel::BOUNCY) } else { (Feel::BOUNCY, Feel::SMOOTH) };
    let l = motion::animate(ctx, resp.id.with("l"), sel.left(), lf);
    let r = motion::animate(ctx, resp.id.with("r"), sel.right(), rf);
    let chip = Rect::from_min_max(Pos2::new(l, sel.top()), Pos2::new(r.max(l + 8.0), sel.bottom()));
    p.rect_filled(chip.translate(Vec2::new(0.0, 1.0)), CornerRadius::same(8), Color32::from_black_alpha(14));
    p.rect_filled(chip, CornerRadius::same(8), Color32::WHITE);
    let hover = resp.hover_pos();
    for (i, (c, o)) in cells.iter().zip(options).enumerate() {
        let on = motion::animate(ctx, resp.id.with(("on", i)), if i == *value as usize { 1.0 } else { 0.0 }, Feel::SMOOTH);
        let hot = hover.is_some_and(|h| c.contains(h));
        let col = mix(if hot { mix(t.muted, t.ink, 0.6) } else { t.muted }, t.ink, on);
        p.text(c.center(), egui::Align2::CENTER_CENTER, *o, if on > 0.5 { semi(13.0) } else { font.clone() }, col);
    }
    resp
}

/// A white sheet with a hairline border.
pub fn sheet<R>(ui: &mut egui::Ui, t: &Theme, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(t.sheet)
        .stroke(Stroke::new(1.0, t.line))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(22, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Small spaced uppercase label (mono).
pub fn label_caps(ui: &mut egui::Ui, text: &str, t: &Theme) {
    ui.label(egui::RichText::new(text.to_uppercase()).font(mono_font(11.0)).color(t.faint).extra_letter_spacing(0.9));
}

pub fn divider(ui: &mut egui::Ui, t: &Theme) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, t.line));
}

/// A settings row: title and explanation on the left, a control on the right.
pub fn row(ui: &mut egui::Ui, title: &str, sub: &str, t: &Theme, control: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(54.0);
        ui.vertical(|ui| {
            ui.add_space(9.0);
            ui.label(egui::RichText::new(title).font(semi(14.0)).color(t.ink));
            if !sub.is_empty() {
                ui.label(egui::RichText::new(sub).size(12.5).color(t.muted));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}

pub fn kv(ui: &mut egui::Ui, k: &str, v: &str, t: &Theme) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::new(140.0, 24.0), Sense::hover());
        ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, k, body(13.0), t.muted);
        ui.label(egui::RichText::new(v).size(13.0).color(t.ink));
    });
}

/// The typed-command field: a capsule; focus draws a teal ring, the send button pops in when there
/// is text. Returns true when the user submits.
pub fn command_box(ui: &mut egui::Ui, text: &mut String, busy: bool, t: &Theme) -> bool {
    let h = 46.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    let edit_id = egui::Id::unique("cmd-edit");
    let ctx = ui.ctx().clone();
    let focused = ui.memory(|m| m.has_focus(edit_id));
    let f = motion::animate(&ctx, edit_id.with("f"), if focused { 1.0 } else { 0.0 }, Feel::SMOOTH);
    let p = ui.painter().clone();
    let radius = CornerRadius::same(23);
    if f > 0.01 {
        p.rect_filled(rect.expand(3.5 * f), CornerRadius::same(26), alpha(t.teal, 0.28 * f));
    }
    p.rect(rect, radius, t.sheet, Stroke::new(1.0, mix(t.line2, t.teal_ink, f)), egui::StrokeKind::Inside);
    glyph(&p, Pos2::new(rect.left() + 22.0, rect.center().y), icon::KEYBOARD, 15.0, mix(t.faint, t.ink, f));
    let send = Rect::from_center_size(Pos2::new(rect.right() - 24.0, rect.center().y), Vec2::splat(34.0));
    let edit_rect = Rect::from_min_max(Pos2::new(rect.left() + 42.0, rect.top() + 4.0), Pos2::new(send.left() - 8.0, rect.bottom() - 4.0));
    let resp = ui.put(
        edit_rect,
        egui::TextEdit::singleline(text)
            .id(edit_id)
            .frame(egui::Frame::NONE)
            .hint_text(egui::RichText::new("Type a command, or just talk").color(t.faint))
            .font(body(15.0))
            .text_color(t.ink)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(edit_rect.width()),
    );
    let mut submit = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if submit {
        resp.request_focus();
    }
    let can = !busy && !text.trim().is_empty();
    let sresp = ui.interact(send, edit_id.with("send"), if can { Sense::click() } else { Sense::hover() });
    let show = motion::animate(&ctx, edit_id.with("show"), if can { 1.0 } else { 0.0 }, Feel::BOUNCY);
    let (hh, pp) = hover_press(&ctx, edit_id.with("sb"), &sresp);
    if show > 0.01 {
        let r = 17.0 * show.max(0.0) * (1.0 - 0.06 * pp);
        p.circle_filled(send.center(), r, t.ink);
        glyph(&p, send.center() + Vec2::new(2.0 * hh, -2.0 * hh), icon::SEND, 13.0 * show.clamp(0.0, 1.2), alpha(t.paper_on_ink, show));
    }
    if sresp.clicked() {
        submit = true;
    }
    if sresp.hovered() && can {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    submit && can
}

/// Track identity in a bounded slot: returns true when `ident` differs from what the slot held.
pub fn slot_changed(ctx: &egui::Context, id: egui::Id, ident: u64) -> bool {
    let before = ctx.data(|d| d.get_temp::<u64>(id));
    if before != Some(ident) {
        ctx.data_mut(|d| d.insert_temp(id, ident));
        return true;
    }
    false
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Words that rise into place one by one as they arrive (live captions), wrapping within
/// `max_w`. Only the last `max_lines` lines are kept (the newest words stay visible). Words glide
/// when the wrap changes. Returns the size used.
#[allow(clippy::too_many_arguments)]
pub fn rising_words(ui: &egui::Ui, surface: &str, origin: Pos2, max_w: f32, text: &str, font: &FontId, tracking: f32, color: Color32, max_lines: usize) -> Vec2 {
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    let line_h = font.size * 1.12;
    // The font's own space (with tracking), so word-by-word layout matches whole-line layout.
    let measure = |t: &str| {
        let mut job = egui::text::LayoutJob::default();
        job.append(t, 0.0, egui::TextFormat { font_id: font.clone(), extra_letter_spacing: tracking, ..Default::default() });
        p.layout_job(job).size().x
    };
    let space = measure("n n") - measure("nn");
    let galleys: Vec<_> = text
        .split_whitespace()
        .take(64)
        .map(|w| {
            let mut job = egui::text::LayoutJob::default();
            job.append(w, 0.0, egui::TextFormat { font_id: font.clone(), color, extra_letter_spacing: tracking, ..Default::default() });
            (w, p.layout_job(job))
        })
        .collect();
    // Wrap.
    let mut lines: Vec<Vec<usize>> = vec![vec![]];
    let mut x = 0.0;
    for (i, (_, g)) in galleys.iter().enumerate() {
        let w = g.size().x;
        if x > 0.0 && x + w > max_w {
            lines.push(vec![]);
            x = 0.0;
        }
        lines.last_mut().unwrap().push(i);
        x += w + space;
    }
    let skip = lines.len().saturating_sub(max_lines);
    let mut used = Vec2::ZERO;
    let base = egui::Id::unique(("words", surface));
    for (li, line) in lines.iter().skip(skip).enumerate() {
        let mut x = 0.0;
        for &i in line {
            let (w, g) = &galleys[i];
            let slot = base.with(i);
            // Springs hold the offset from `origin`, so moving the whole block never trails.
            let target = Pos2::new(x, li as f32 * line_h);
            // A new word in this slot rises in at its place; the same word moved by a re-wrap glides.
            if slot_changed(&ctx, slot.with("w"), hash_str(w)) {
                motion::set(&ctx, slot.with("in"), 0.0);
                motion::set(&ctx, slot.with("x"), target.x);
                motion::set(&ctx, slot.with("y"), target.y);
            }
            let k = motion::animate(&ctx, slot.with("in"), 1.0, Feel::BOUNCY);
            let px = motion::animate(&ctx, slot.with("x"), target.x, Feel::SMOOTH);
            let py = motion::animate(&ctx, slot.with("y"), target.y, Feel::SMOOTH);
            let rise = (1.0 - k) * font.size * 0.42;
            let a = motion::clamp01(k * 1.6);
            p.galley_with_override_text_color(Pos2::new(origin.x + px, origin.y + py + rise), g.clone(), alpha(color, a));
            x += g.size().x + space;
            used.x = used.x.max(x - space);
        }
        used.y = (li + 1) as f32 * line_h;
    }
    used
}

/// A number that counts up (springs) to `value` each time `restart` is true.
pub fn count(ctx: &egui::Context, id: egui::Id, value: f32, restart: bool) -> f32 {
    if restart {
        motion::set(ctx, id, 0.0);
    }
    motion::animate(ctx, id, value, Feel::GENTLE)
}

/// 14-day bar chart. Bars grow in one after another (with a little bounce) each time the page
/// opens; hovering a day lifts its bar and shows its numbers.
pub fn bar_chart(ui: &mut egui::Ui, data: &[(u64, f64)], t: &Theme, restart: bool, tip: impl Fn(usize, &(u64, f64)) -> String) {
    let h = 140.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h + 24.0), Sense::hover());
    let plot = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + h));
    let p = ui.painter().clone();
    let ctx = ui.ctx().clone();
    let max = data.iter().map(|d| d.0).max().unwrap_or(0).max(1) as f32;
    p.hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, t.line));
    let n = data.len().max(1) as f32;
    let slot = plot.width() / n;
    let bw = (slot * 0.62).min(30.0);
    let base = egui::Id::unique("chart");
    let now = ctx.input(|i| i.time);
    if restart {
        ctx.data_mut(|d| d.insert_temp(base.with("t0"), now));
    }
    let t0 = ctx.data(|d| d.get_temp::<f64>(base.with("t0"))).unwrap_or(now - 10.0);
    let mut hovered = None;
    for (i, d) in data.iter().enumerate() {
        let cx = plot.left() + slot * (i as f32 + 0.5);
        let col_rect = Rect::from_center_size(Pos2::new(cx, plot.center().y), Vec2::new(slot, plot.height()));
        let hot = resp.hover_pos().is_some_and(|hp| col_rect.contains(hp));
        if hot {
            hovered = Some(i);
        }
        // Staggered entrance: each bar starts 35 ms after the one before.
        let started = now - t0 > i as f64 * 0.035;
        let id = base.with(i);
        if restart {
            motion::set(&ctx, id, 0.0);
        }
        let target = if started { d.0 as f32 / max } else { 0.0 };
        if !started {
            ctx.request_repaint();
        }
        let g = motion::animate(&ctx, id, target, Feel::BOUNCY);
        let lift = motion::animate(&ctx, id.with("h"), if hot { 1.0 } else { 0.0 }, Feel::SNAPPY);
        let bh = if d.0 == 0 { 3.0 } else { ((plot.height() - 10.0) * g).max(0.0) + 3.0 + 4.0 * lift };
        let w = bw + 4.0 * lift;
        let bar = Rect::from_min_max(Pos2::new(cx - w / 2.0, plot.bottom() - bh), Pos2::new(cx + w / 2.0, plot.bottom()));
        let today = i + 1 == data.len();
        let col = if d.0 == 0 { t.line } else { mix(if today { t.teal } else { mix(t.mint, t.teal, 0.55) }, t.teal_ink, lift * 0.5) };
        p.rect_filled(bar, CornerRadius { nw: 5, ne: 5, sw: 1, se: 1 }, col);
        if i % 2 == 1 || today {
            let lbl = if today { "today".to_string() } else { format!("-{}d", data.len() - 1 - i) };
            p.text(Pos2::new(cx, plot.bottom() + 13.0), egui::Align2::CENTER_CENTER, lbl, mono_font(10.5), t.faint);
        }
    }
    if let Some(i) = hovered {
        resp.on_hover_text_at_pointer(tip(i, &data[i]));
    }
}

/// A rounded text field with a teal focus ring. `password` hides what is typed.
pub fn text_field(ui: &mut egui::Ui, text: &mut String, hint: &str, password: bool, k: &str, t: &Theme) -> Response {
    let h = 42.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    let id = egui::Id::unique(("field", k));
    let ctx = ui.ctx().clone();
    let focused = ui.memory(|m| m.has_focus(id));
    let f = motion::animate(&ctx, id.with("f"), if focused { 1.0 } else { 0.0 }, Feel::SMOOTH);
    let p = ui.painter().clone();
    if f > 0.01 {
        p.rect_filled(rect.expand(3.5 * f), CornerRadius::same(15), alpha(t.teal, 0.28 * f));
    }
    p.rect(rect, CornerRadius::same(12), t.sheet, Stroke::new(1.0, mix(t.line2, t.teal_ink, f)), egui::StrokeKind::Inside);
    let inner = rect.shrink2(Vec2::new(14.0, 4.0));
    let font = if password && !text.is_empty() { mono_font(14.0) } else { body(14.5) };
    ui.put(
        inner,
        egui::TextEdit::singleline(text)
            .id(id)
            .password(password)
            .frame(egui::Frame::NONE)
            .hint_text(egui::RichText::new(hint).color(t.faint))
            .font(font)
            .text_color(t.ink)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    )
}

/// A selectable card: title, a line of text and an optional badge. Lifts on hover; the
/// selected one gets an ink outline that draws in.
pub fn choice_card(ui: &mut egui::Ui, rect: Rect, title: &str, blurb: &str, badge: &str, selected: bool, t: &Theme, k: &str) -> Response {
    let ctx = ui.ctx().clone();
    let id = egui::Id::unique(("card", k));
    let resp = ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let (h, pr) = hover_press(&ctx, id.with("hp"), &resp);
    let s = motion::animate(&ctx, id.with("sel"), if selected { 1.0 } else { 0.0 }, Feel::BOUNCY);
    let r = rect.translate(Vec2::new(0.0, -2.0 * h + 1.0 * pr)).shrink(pr * 1.5);
    let p = ui.painter().clone();
    if h > 0.01 {
        p.rect_filled(r.translate(Vec2::new(0.0, 3.0)), CornerRadius::same(14), alpha(t.ink, 0.05 * h));
    }
    p.rect(r, CornerRadius::same(14), mix(t.sheet, t.mint, s * 0.6), Stroke::new(1.0 + 1.0 * s.clamp(0.0, 1.0), mix(t.line, t.ink, s.clamp(0.0, 1.0))), egui::StrokeKind::Inside);
    let clip = p.with_clip_rect(r.shrink(2.0));
    let title_g = clip.text(r.left_top() + Vec2::new(16.0, 14.0), egui::Align2::LEFT_TOP, title, semi(15.0), t.ink);
    if !badge.is_empty() {
        let g = clip.layout_no_wrap(badge.to_string(), mono_font(10.0), t.teal_ink);
        let b = Rect::from_min_size(Pos2::new(title_g.right() + 8.0, title_g.center().y - 9.0), g.size() + Vec2::new(12.0, 6.0));
        clip.rect_filled(b, CornerRadius::same(9), t.mint);
        clip.galley(b.center() - g.size() / 2.0, g, t.teal_ink);
    }
    let g = clip.layout(blurb.to_string(), body(12.5), t.muted, r.width() - 32.0);
    clip.galley(Pos2::new(r.left() + 16.0, title_g.bottom() + 5.0), g, t.muted);
    // The check that pops in on the selected card.
    if s > 0.02 {
        let c = Pos2::new(r.right() - 20.0, r.top() + 21.0);
        clip.circle_filled(c, 9.0 * s, t.ink);
        glyph(&clip, c + Vec2::new(0.0, 0.5), icon::CHECK, 10.0 * s.clamp(0.0, 1.2), alpha(t.paper_on_ink, s.clamp(0.0, 1.0)));
    }
    resp
}

/// Step dots; the current one stretches into a pill (springs, so it slides between steps).
pub fn progress_dots(ui: &egui::Ui, center: Pos2, n: usize, current: usize, color: Color32) {
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    let (dot, gap, wide) = (7.0, 8.0, 24.0);
    let total = dot * (n as f32 - 1.0) + wide + gap * (n as f32 - 1.0);
    let mut x = center.x - total / 2.0;
    for i in 0..n {
        let w = motion::animate(&ctx, egui::Id::unique(("dot", i)), if i == current { wide } else { dot }, Feel::BOUNCY).max(dot * 0.6);
        let a = if i == current { 1.0 } else if i < current { 0.55 } else { 0.25 };
        p.rect_filled(Rect::from_min_size(Pos2::new(x, center.y - dot / 2.0), Vec2::new(w, dot)), CornerRadius::same(4), alpha(color, a));
        x += w + gap;
    }
}

/// Three dots that bob in turn: "working on it".
pub fn busy_dots(ui: &egui::Ui, left_mid: Pos2, color: Color32) {
    let now = ui.input(|i| i.time);
    for i in 0..3 {
        let ph = (now * 7.0 - i as f64 * 0.7).sin() as f32;
        ui.painter().circle_filled(left_mid + Vec2::new(i as f32 * 9.0 + 3.0, -2.5 * ph.max(0.0)), 3.0, alpha(color, 0.45 + 0.4 * ph.max(0.0)));
    }
    ui.ctx().request_repaint();
}

/// A keyboard keycap showing `label` (the talk key). While `listening` for a new key it
/// breathes with a teal ring and reads "Press a key…".
pub fn keycap(ui: &mut egui::Ui, label: &str, listening: bool, t: &Theme) -> Response {
    let ctx = ui.ctx().clone();
    let text = if listening { "Press a key…" } else { label };
    let g = ui.painter().layout_no_wrap(text.to_string(), mono_font(13.0), t.ink);
    let size = Vec2::new((g.size().x + 30.0).max(64.0), 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let id = resp.id;
    let (h, pr) = hover_press(&ctx, id, &resp);
    let l = motion::animate(&ctx, id.with("listen"), if listening { 1.0 } else { 0.0 }, Feel::SMOOTH);
    let p = ui.painter();
    // The key sinks when pressed: the lip under it gets thinner.
    let lip = 4.0 - 2.5 * pr;
    let top = Rect::from_min_size(rect.min + Vec2::new(0.0, 4.0 - lip), rect.size() - Vec2::new(0.0, 4.0));
    if l > 0.01 {
        let breathe = if motion::reduced(&ctx) { 0.6 } else { 0.5 + 0.5 * (ctx.input(|i| i.time) as f32 * 3.2).sin() };
        p.rect_filled(top.expand(3.0 + 3.0 * breathe * l), CornerRadius::same(12), alpha(t.teal, (0.16 + 0.22 * breathe) * l));
        ctx.request_repaint();
    }
    p.rect_filled(top.translate(Vec2::new(0.0, lip)), CornerRadius::same(9), mix(t.line2, t.faint, 0.35));
    p.rect(top, CornerRadius::same(9), mix(t.sheet, t.ground, h * 0.6), Stroke::new(1.0, mix(mix(t.line2, t.faint, h), t.teal_ink, l)), egui::StrokeKind::Inside);
    // A soft highlight on the top edge, like light on a real key.
    p.line_segment([top.left_top() + Vec2::new(8.0, 1.5), top.right_top() + Vec2::new(-8.0, 1.5)], Stroke::new(1.0, alpha(Color32::WHITE, 0.8)));
    p.text(top.center(), egui::Align2::CENTER_CENTER, text, mono_font(13.0), mix(t.ink, t.teal_ink, l));
    resp
}
