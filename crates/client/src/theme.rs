//! Visual system: one warm hue for every neutral, a single ember accent, status
//! colours from the same palette, Segoe UI loaded from Windows at runtime.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect,
    Shadow, Stroke, StrokeKind, TextStyle, Vec2, pos2, vec2,
};

/// The space rail, one step darker than the sidebar.
pub const RAIL: Color32 = Color32::from_rgb(0x0F, 0x0D, 0x0B);
pub const BG0: Color32 = Color32::from_rgb(0x14, 0x11, 0x0F);
pub const BG1: Color32 = Color32::from_rgb(0x1A, 0x16, 0x14);
pub const BG2: Color32 = Color32::from_rgb(0x24, 0x1F, 0x1C);
pub const BG3: Color32 = Color32::from_rgb(0x2E, 0x28, 0x24);
pub const BORDER: Color32 = Color32::from_rgb(0x35, 0x2E, 0x29);
pub const TEXT: Color32 = Color32::from_rgb(0xED, 0xE6, 0xE0);
pub const MUTED: Color32 = Color32::from_rgb(0xA8, 0x9D, 0x94);
pub const FAINT: Color32 = Color32::from_rgb(0x8C, 0x81, 0x78);
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x74, 0x3B);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xF0, 0x8A, 0x52);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x1F, 0x13, 0x0C);
pub const GREEN: Color32 = Color32::from_rgb(0x7F, 0xB0, 0x69);
pub const BRICK: Color32 = Color32::from_rgb(0xD9, 0x59, 0x4C);
/// Shadows are a deep version of the surface hue, never neutral grey.
pub const SHADOW: Color32 = Color32::from_rgba_premultiplied(0x08, 0x04, 0x02, 150);

const AVATAR: [Color32; 6] = [
    Color32::from_rgb(0xC8, 0x80, 0x5A),
    Color32::from_rgb(0x95, 0xA8, 0x72),
    Color32::from_rgb(0x7E, 0x9F, 0xAE),
    Color32::from_rgb(0xB8, 0x8A, 0xA0),
    Color32::from_rgb(0xC9, 0xA7, 0x5E),
    Color32::from_rgb(0x8E, 0x95, 0xC0),
];

pub fn avatar_color(id: i64) -> Color32 {
    AVATAR[(id.unsigned_abs() as usize * 2654435761usize) % AVATAR.len()]
}

/// Line stroke; a function so float literals stay `f32`.
pub fn stroke(width: f32, color: Color32) -> Stroke {
    Stroke { width, color }
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

fn load_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let mut load = |key: &str, file: &str| -> bool {
        match std::fs::read(format!("{dir}\\Fonts\\{file}")) {
            Ok(bytes) => {
                fonts
                    .font_data
                    .insert(key.into(), Arc::new(FontData::from_owned(bytes)));
                true
            }
            Err(_) => false,
        }
    };
    let ui = load("ui", "segoeui.ttf");
    let semi = load("semibold", "seguisb.ttf");
    let bold = load("bold", "segoeuib.ttf");
    // Monochrome symbols and emoji that egui's bundled emoji font lacks.
    let symbols = load("symbols", "seguisym.ttf");

    let defaults = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let family = |primary: Option<&str>| {
        let mut list: Vec<String> = primary.map(|p| vec![p.to_string()]).unwrap_or_default();
        if ui {
            list.push("ui".into());
        }
        list.extend(defaults.iter().cloned());
        if symbols {
            list.push("symbols".into());
        }
        list.dedup();
        list
    };
    let proportional = family(None);
    let semibold = family(semi.then_some("semibold").or(bold.then_some("bold")));
    let boldf = family(bold.then_some("bold").or(semi.then_some("semibold")));
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), semibold);
    fonts
        .families
        .insert(FontFamily::Name("bold".into()), boldf);
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(load_fonts());
    ctx.style_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, regular(12.5)),
            (TextStyle::Body, regular(14.5)),
            (TextStyle::Button, regular(14.5)),
            (TextStyle::Heading, bold(24.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(14.0, 7.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.slider_width = 260.0;
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_width = 6.0;

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.override_text_color = None;
        v.panel_fill = BG1;
        v.window_fill = BG2;
        v.window_stroke = stroke(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.window_shadow = Shadow {
            offset: [0, 16],
            blur: 40,
            spread: 0,
            color: SHADOW,
        };
        v.popup_shadow = Shadow {
            offset: [0, 8],
            blur: 20,
            spread: 0,
            color: SHADOW,
        };
        v.extreme_bg_color = BG0;
        v.faint_bg_color = BG2;
        v.code_bg_color = BG0;
        v.hyperlink_color = ACCENT_HI;
        v.selection.bg_fill = Color32::from_rgb(0x6A, 0x3A, 0x22);
        v.selection.stroke = stroke(1.5, ACCENT);
        v.text_cursor.stroke = stroke(2.0, ACCENT);
        v.slider_trailing_fill = true;

        let r = CornerRadius::same(8);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = BG1;
        w.noninteractive.weak_bg_fill = BG1;
        w.noninteractive.bg_stroke = stroke(1.0, BORDER);
        w.noninteractive.fg_stroke = stroke(1.0, TEXT);
        w.noninteractive.corner_radius = r;
        w.inactive.bg_fill = BG3;
        w.inactive.weak_bg_fill = BG2;
        w.inactive.bg_stroke = Stroke::NONE;
        w.inactive.fg_stroke = stroke(1.0, TEXT);
        w.inactive.corner_radius = r;
        w.hovered.bg_fill = BG3;
        w.hovered.weak_bg_fill = BG3;
        w.hovered.bg_stroke = stroke(1.0, BORDER);
        w.hovered.fg_stroke = stroke(1.5, TEXT);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        w.active.bg_fill = BG3;
        w.active.weak_bg_fill = BG3;
        w.active.bg_stroke = stroke(1.5, ACCENT);
        w.active.fg_stroke = stroke(1.5, TEXT);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open = w.active;
    });
}

pub fn card(fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .stroke(stroke(1.0, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(24))
        .shadow(Shadow {
            offset: [0, 18],
            blur: 48,
            spread: 0,
            color: SHADOW,
        })
}

/// Primary call to action: ember fill, dark label, never wraps.
pub fn primary_button(ui: &mut egui::Ui, label: &str, width: f32, enabled: bool) -> egui::Response {
    let text = egui::RichText::new(label)
        .font(semibold(14.5))
        .color(ON_ACCENT);
    let btn = egui::Button::new(text)
        .wrap_mode(egui::TextWrapMode::Extend)
        .fill(if enabled {
            ACCENT
        } else {
            Color32::from_rgb(0x7A, 0x4A, 0x30)
        })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
        .min_size(vec2(width, 40.0));
    let resp = ui.add_enabled(enabled, btn);
    if resp.hovered() && enabled {
        ui.painter().rect_filled(
            resp.rect,
            CornerRadius::same(8),
            Color32::from_white_alpha(10),
        );
    }
    resp
}

pub fn avatar(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    id: i64,
    name: &str,
    speaking: bool,
) {
    if speaking {
        painter.circle_stroke(center, radius + 2.5, stroke(2.0, GREEN));
    }
    painter.circle_filled(center, radius, avatar_color(id));
    let initial: String = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        initial,
        avatar_font(radius),
        ON_ACCENT,
    );
}

// ---- Icons, drawn with the painter so they match the palette at any scale ----

pub fn icon_speaker(p: &egui::Painter, c: Pos2, color: Color32) {
    let body = vec![
        pos2(c.x - 6.0, c.y - 2.5),
        pos2(c.x - 3.0, c.y - 2.5),
        pos2(c.x + 1.0, c.y - 6.0),
        pos2(c.x + 1.0, c.y + 6.0),
        pos2(c.x - 3.0, c.y + 2.5),
        pos2(c.x - 6.0, c.y + 2.5),
    ];
    p.add(egui::Shape::convex_polygon(body, color, Stroke::NONE));
    arc(p, pos2(c.x + 1.0, c.y), 4.0, -0.9, 0.9, stroke(1.5, color));
    arc(p, pos2(c.x + 1.0, c.y), 7.0, -0.9, 0.9, stroke(1.5, color));
}

pub fn icon_mic(p: &egui::Painter, c: Pos2, color: Color32, crossed: bool) {
    let capsule = Rect::from_center_size(pos2(c.x, c.y - 2.5), vec2(6.0, 10.0));
    p.rect_filled(capsule, CornerRadius::same(3), color);
    arc(
        p,
        pos2(c.x, c.y - 1.5),
        6.0,
        0.15 * std::f32::consts::PI,
        0.85 * std::f32::consts::PI,
        stroke(1.5, color),
    );
    p.line_segment(
        [pos2(c.x, c.y + 4.5), pos2(c.x, c.y + 7.5)],
        stroke(1.5, color),
    );
    if crossed {
        slash(p, c);
    }
}

pub fn icon_headphones(p: &egui::Painter, c: Pos2, color: Color32, crossed: bool) {
    arc(
        p,
        pos2(c.x, c.y + 1.0),
        7.0,
        std::f32::consts::PI,
        2.0 * std::f32::consts::PI,
        stroke(1.6, color),
    );
    p.rect_filled(
        Rect::from_min_size(pos2(c.x - 8.0, c.y), vec2(4.0, 7.0)),
        CornerRadius::same(2),
        color,
    );
    p.rect_filled(
        Rect::from_min_size(pos2(c.x + 4.0, c.y), vec2(4.0, 7.0)),
        CornerRadius::same(2),
        color,
    );
    if crossed {
        slash(p, c);
    }
}

pub fn icon_gear(p: &egui::Painter, c: Pos2, color: Color32) {
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::TAU / 8.0;
        let d = Vec2::angled(a);
        p.line_segment([c + d * 5.0, c + d * 8.0], stroke(2.6, color));
    }
    p.circle_stroke(c, 5.0, stroke(2.0, color));
}

pub fn icon_people(p: &egui::Painter, c: Pos2, color: Color32) {
    p.circle_filled(pos2(c.x - 3.0, c.y - 3.0), 3.0, color);
    arc(
        p,
        pos2(c.x - 3.0, c.y + 6.0),
        5.0,
        std::f32::consts::PI,
        2.0 * std::f32::consts::PI,
        stroke(1.8, color),
    );
    p.circle_filled(pos2(c.x + 5.0, c.y - 2.0), 2.4, color);
    arc(
        p,
        pos2(c.x + 5.5, c.y + 6.0),
        4.0,
        1.25 * std::f32::consts::PI,
        2.0 * std::f32::consts::PI,
        stroke(1.6, color),
    );
}

fn slash(p: &egui::Painter, c: Pos2) {
    p.line_segment(
        [pos2(c.x - 8.0, c.y + 8.0), pos2(c.x + 8.0, c.y - 8.0)],
        stroke(4.0, BG0),
    );
    p.line_segment(
        [pos2(c.x - 8.0, c.y + 8.0), pos2(c.x + 8.0, c.y - 8.0)],
        stroke(1.8, BRICK),
    );
}

fn arc(p: &egui::Painter, center: Pos2, r: f32, from: f32, to: f32, stroke: Stroke) {
    let n = 16;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = from + (to - from) * i as f32 / n as f32;
            center + Vec2::angled(a) * r
        })
        .collect();
    p.add(egui::Shape::line(pts, stroke));
}

/// Square button that holds a painted icon. Returns the click response.
pub fn icon_button(
    ui: &mut egui::Ui,
    tooltip: &str,
    active: bool,
    draw: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), egui::Sense::click());
    let p = ui.painter();
    if resp.hovered() || active {
        p.rect_filled(rect, CornerRadius::same(8), BG3);
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            CornerRadius::same(8),
            stroke(1.5, ACCENT),
            StrokeKind::Inside,
        );
    }
    let color = if resp.hovered() { TEXT } else { MUTED };
    draw(p, rect.center(), color);
    resp.on_hover_text(tooltip)
}

/// 64×64 window icon: an ember glow in a dark ring.
pub fn window_icon() -> egui::IconData {
    let size = 64u32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - 32.0;
            let dy = y as f32 + 0.5 - 32.0;
            let d = (dx * dx + dy * dy).sqrt();
            let (r, g, b, a) = if d < 14.0 {
                let t = d / 14.0;
                (240.0 - 20.0 * t, 150.0 - 40.0 * t, 80.0 - 30.0 * t, 255.0)
            } else if d < 22.0 {
                (0x24 as f32, 0x1F as f32, 0x1C as f32, 255.0)
            } else if d < 30.0 {
                (232.0, 116.0, 59.0, 255.0)
            } else if d < 31.0 {
                (232.0, 116.0, 59.0, 255.0 * (31.0 - d))
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            rgba.extend([r as u8, g as u8, b as u8, a as u8]);
        }
    }
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Avatar initials reuse the type scale: every distinct font size costs glyph-atlas memory.
fn avatar_font(radius: f32) -> FontId {
    if radius <= 13.0 {
        semibold(12.5)
    } else if radius <= 20.0 {
        semibold(16.0)
    } else {
        bold(24.0)
    }
}
