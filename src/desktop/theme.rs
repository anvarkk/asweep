//! Visual language for `asweep-desktop`: a quiet graphite workshop with one warm amber
//! accent. Every color comes from one neutral ramp, spacing sits on a 4px scale, and the
//! only decorative mark is the three-stroke sweep glyph.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Margin, Painter, Pos2,
    Rect, Response, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};

// --- Surfaces (graphite ramp) ---
pub const BG: Color32 = Color32::from_rgb(0x14, 0x14, 0x15);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x0f, 0x0f, 0x10);
pub const SURFACE: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1c);
pub const HOVER: Color32 = Color32::from_rgb(0x20, 0x20, 0x23);
pub const RAISED: Color32 = Color32::from_rgb(0x23, 0x23, 0x26);
pub const RAISED_HOVER: Color32 = Color32::from_rgb(0x2b, 0x2b, 0x2f);
pub const INPUT: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x1f);
pub const HAIRLINE: Color32 = Color32::from_rgb(0x2a, 0x2a, 0x2e);
pub const HAIRLINE_STRONG: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x40);

// --- Text roles ---
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xee);
pub const TEXT2: Color32 = Color32::from_rgb(0xa7, 0xa7, 0xae);
pub const MUTED: Color32 = Color32::from_rgb(0x83, 0x83, 0x8c);

// --- Accent and semantic tones ---
pub const ACCENT: Color32 = Color32::from_rgb(0xe3, 0xa7, 0x5f);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xf0, 0xb8, 0x74);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x1a, 0x13, 0x08);
pub const ON_PRIMARY: Color32 = Color32::from_rgb(0x15, 0x15, 0x16);
pub const OK: Color32 = Color32::from_rgb(0x63, 0xb5, 0x8c);
pub const WARN: Color32 = Color32::from_rgb(0xd9, 0xa2, 0x4a);
pub const ERR: Color32 = Color32::from_rgb(0xe0, 0x68, 0x6c);
pub const DANGER_BG: Color32 = Color32::from_rgb(0x32, 0x20, 0x23);
pub const DANGER_BG_HOVER: Color32 = Color32::from_rgb(0x3e, 0x25, 0x29);
pub const DANGER_STROKE: Color32 = Color32::from_rgb(0x5a, 0x2a, 0x2e);
pub const DANGER_TEXT: Color32 = Color32::from_rgb(0xf0, 0x8a, 0x8d);

// --- Metrics ---
pub const SIDEBAR_W: f32 = 248.0;
pub const PAGE_PAD: i8 = 32;
pub const ROW_H: f32 = 56.0;

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Medium weight family (IBM Plex Sans Medium) for titles, labels and primary text.
pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Install bundled fonts (SIL OFL, see `fonts/OFL.txt`), type scale, spacing and the dark
/// graphite theme.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("plex-sans".into(), Arc::new(FontData::from_static(include_bytes!("fonts/IBMPlexSans-Regular.ttf"))));
    fonts.font_data.insert(
        "plex-sans-medium".into(),
        Arc::new(FontData::from_static(include_bytes!("fonts/IBMPlexSans-Medium.ttf"))),
    );
    fonts
        .font_data
        .insert("plex-mono".into(), Arc::new(FontData::from_static(include_bytes!("fonts/IBMPlexMono-Regular.ttf"))));
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "plex-sans".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "plex-mono".into());
    fonts.families.insert(
        FontFamily::Name("medium".into()),
        vec!["plex-sans-medium".into(), "plex-sans".into(), "plex-mono".into()],
    );
    ctx.set_fonts(fonts);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Small, font(12.0)),
        (TextStyle::Body, font(14.0)),
        (TextStyle::Button, font_medium(14.0)),
        (TextStyle::Heading, font_medium(22.0)),
        (TextStyle::Monospace, mono(12.0)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(36.0, 32.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.menu_margin = Margin::same(8);
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 8.0,
        floating_width: 6.0,
        bar_inner_margin: 4.0,
        bar_outer_margin: 4.0,
        handle_min_length: 24.0,
        ..Default::default()
    };

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0_f32, HAIRLINE_STRONG);
    v.window_corner_radius = CornerRadius::same(12);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 150),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
    };
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = INPUT;
    v.faint_bg_color = SURFACE;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(0xe3, 0xa7, 0x5f, 56);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERR;

    v.widgets.noninteractive = egui::style::WidgetVisuals {
        bg_fill: SURFACE,
        weak_bg_fill: SURFACE,
        bg_stroke: Stroke::new(1.0_f32, HAIRLINE),
        corner_radius: CornerRadius::same(8),
        fg_stroke: Stroke::new(1.0_f32, TEXT2),
        expansion: 0.0,
    };
    v.widgets.inactive = egui::style::WidgetVisuals {
        bg_fill: INPUT,
        weak_bg_fill: RAISED,
        bg_stroke: Stroke::new(1.0_f32, HAIRLINE),
        corner_radius: CornerRadius::same(8),
        fg_stroke: Stroke::new(1.0_f32, TEXT),
        expansion: 0.0,
    };
    v.widgets.hovered = egui::style::WidgetVisuals {
        bg_fill: RAISED,
        weak_bg_fill: RAISED_HOVER,
        bg_stroke: Stroke::new(1.0_f32, HAIRLINE_STRONG),
        corner_radius: CornerRadius::same(8),
        fg_stroke: Stroke::new(1.0_f32, TEXT),
        expansion: 0.0,
    };
    v.widgets.active = egui::style::WidgetVisuals {
        bg_fill: RAISED_HOVER,
        weak_bg_fill: RAISED_HOVER,
        bg_stroke: Stroke::new(1.0_f32, ACCENT),
        corner_radius: CornerRadius::same(8),
        fg_stroke: Stroke::new(1.0_f32, TEXT),
        expansion: 0.0,
    };
    v.widgets.open = v.widgets.active;
    style.visuals = v;
    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Painting helpers
// ---------------------------------------------------------------------------

/// Flat three-stroke sweep mark (the one signature glyph).
pub fn paint_mark(painter: &Painter, rect: Rect, color: Color32, accent: Color32) {
    let w = rect.width();
    let h = rect.height();
    let stroke = |c: Color32, y: f32, x0: f32, x1: f32| {
        let a = Pos2::new(rect.left() + w * x0, rect.top() + h * y);
        let b = Pos2::new(rect.left() + w * x1, rect.top() + h * y);
        painter.line_segment([a, b], Stroke::new(2.0_f32, c));
        painter.circle_filled(a, 1.0, c);
        painter.circle_filled(b, 1.0, c);
    };
    stroke(color, 0.24, 0.30, 0.86);
    stroke(accent, 0.50, 0.08, 0.92);
    stroke(color, 0.76, 0.36, 0.72);
}

/// Small status dot; returns the rect it occupied.
pub fn paint_dot(painter: &Painter, center: Pos2, diameter: f32, color: Color32) {
    painter.circle_filled(center, diameter / 2.0, color);
}

/// Single-line text at `pos` (top-left). Returns the painted size.
pub fn text(painter: &Painter, pos: Pos2, value: &str, font_id: FontId, color: Color32) -> Vec2 {
    let galley = painter.layout_no_wrap(value.to_owned(), font_id, color);
    let size = galley.size();
    painter.galley(pos, galley, color);
    size
}

/// Single-line text truncated to `max_width` with an ellipsis. Returns the painted size.
pub fn text_truncated(
    painter: &Painter,
    pos: Pos2,
    value: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> Vec2 {
    let galley = painter.layout_no_wrap(value.to_owned(), font_id.clone(), color);
    if galley.size().x <= max_width || max_width <= 0.0 {
        let size = galley.size();
        painter.galley(pos, galley, color);
        return size;
    }
    let chars: Vec<char> = value.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    let mut best: Option<Arc<egui::Galley>> = None;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let g = painter.layout_no_wrap(candidate, font_id.clone(), color);
        if g.size().x <= max_width {
            lo = mid;
            best = Some(g);
        } else {
            hi = mid - 1;
        }
    }
    let g = best.unwrap_or_else(|| painter.layout_no_wrap("…".to_owned(), font_id, color));
    let size = g.size();
    painter.galley(pos, g, color);
    size
}

/// Right-aligned single-line text whose right edge sits at `right_x`.
pub fn text_right(painter: &Painter, right_x: f32, y: f32, value: &str, font_id: FontId, color: Color32) -> Vec2 {
    let galley = painter.layout_no_wrap(value.to_owned(), font_id, color);
    let size = galley.size();
    painter.galley(Pos2::new(right_x - size.x, y), galley, color);
    size
}

/// Full-width 1px hairline inside the current layout (consumes 1px + item spacing).
pub fn hairline(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, HAIRLINE);
}

/// Paint a themed checkbox into `rect`.
pub fn paint_checkbox(painter: &Painter, rect: Rect, checked: bool, hovered: bool, enabled: bool) {
    let radius = CornerRadius::same(4);
    if checked {
        let fill = if !enabled {
            MUTED
        } else if hovered {
            ACCENT_HOVER
        } else {
            ACCENT
        };
        painter.rect_filled(rect, radius, fill);
        let stroke = Stroke::new(1.8_f32, ON_ACCENT);
        let p1 = Pos2::new(rect.left() + rect.width() * 0.24, rect.top() + rect.height() * 0.52);
        let p2 = Pos2::new(rect.left() + rect.width() * 0.43, rect.top() + rect.height() * 0.72);
        let p3 = Pos2::new(rect.left() + rect.width() * 0.78, rect.top() + rect.height() * 0.30);
        painter.line_segment([p1, p2], stroke);
        painter.line_segment([p2, p3], stroke);
    } else {
        if hovered && enabled {
            painter.rect_filled(rect, radius, HOVER);
        }
        let border = if !enabled {
            HAIRLINE
        } else if hovered {
            TEXT2
        } else {
            HAIRLINE_STRONG
        };
        painter.rect_stroke(rect, radius, Stroke::new(1.25_f32, border), StrokeKind::Inside);
    }
}

/// Checkbox with its label as one clickable target (toolbar toggle).
pub fn check_label(ui: &mut Ui, checked: bool, label: &str, enabled: bool) -> Response {
    let font_id = font(14.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font_id, Color32::PLACEHOLDER);
    let width = 16.0 + 8.0 + galley.size().x;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 24.0), sense);
    let hovered = enabled && response.hovered();
    let cb = Rect::from_center_size(Pos2::new(rect.left() + 8.0, rect.center().y), Vec2::splat(16.0));
    let painter = ui.painter();
    paint_checkbox(painter, cb, checked, hovered, enabled);
    let color = if !enabled {
        MUTED
    } else if hovered {
        TEXT
    } else {
        TEXT2
    };
    let pos = Pos2::new(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0);
    painter.galley(pos, galley, color);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Small keycap for a keyboard shortcut.
pub fn keycap(ui: &mut Ui, label: &str) {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), mono(11.0), TEXT2);
    let size = Vec2::new(galley.size().x + 12.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), RAISED);
    painter.rect_stroke(rect, CornerRadius::same(4), Stroke::new(1.0_f32, HAIRLINE_STRONG), StrokeKind::Inside);
    painter.galley(rect.center() - galley.size() / 2.0, galley, TEXT2);
}

/// Button role in the desktop chrome.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// Off-white fill with dark text: the one primary action on a screen.
    Primary,
    /// Raised surface with a hairline.
    Secondary,
    /// Text-only action for low-emphasis controls.
    Ghost,
    /// Destructive action in a toned-down red surface.
    Danger,
}

/// Themed button. Disabled buttons do not sense clicks.
pub fn button(ui: &mut Ui, label: &str, kind: Btn, enabled: bool) -> Response {
    let font_id = font_medium(14.0);
    let measure = ui.painter().layout_no_wrap(label.to_owned(), font_id.clone(), Color32::PLACEHOLDER);
    let pad_x = if kind == Btn::Ghost { 12.0 } else { 16.0 };
    let width = (measure.size().x + pad_x * 2.0).max(34.0);
    let height = 34.0;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    let (fill, stroke, fg) = if !enabled {
        match kind {
            Btn::Primary => (RAISED, Stroke::NONE, MUTED),
            Btn::Secondary => (SURFACE, Stroke::new(1.0_f32, HAIRLINE), MUTED),
            Btn::Ghost => (Color32::TRANSPARENT, Stroke::NONE, MUTED),
            Btn::Danger => (SURFACE, Stroke::new(1.0_f32, HAIRLINE), MUTED),
        }
    } else {
        match kind {
            Btn::Primary => {
                let fill = if pressed {
                    Color32::from_rgb(0xd2, 0xd2, 0xd6)
                } else if hovered {
                    Color32::from_rgb(0xff, 0xff, 0xff)
                } else {
                    TEXT
                };
                (fill, Stroke::NONE, ON_PRIMARY)
            }
            Btn::Secondary => {
                let (fill, stroke) = if hovered || pressed {
                    (RAISED_HOVER, Color32::from_rgb(0x4a, 0x4a, 0x52))
                } else {
                    (RAISED, HAIRLINE_STRONG)
                };
                (fill, Stroke::new(1.0_f32, stroke), TEXT)
            }
            Btn::Ghost => {
                let fill = if hovered || pressed { RAISED } else { Color32::TRANSPARENT };
                (fill, Stroke::NONE, if hovered { TEXT } else { TEXT2 })
            }
            Btn::Danger => {
                let fill = if hovered || pressed { DANGER_BG_HOVER } else { DANGER_BG };
                (fill, Stroke::new(1.0_f32, DANGER_STROKE), DANGER_TEXT)
            }
        }
    };

    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(8), fill);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, CornerRadius::same(8), stroke, StrokeKind::Inside);
    }
    let galley = painter.layout_no_wrap(label.to_owned(), font_id, Color32::PLACEHOLDER);
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Card surface frame (12px radius, hairline, 16px padding).
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
}

/// Inset code strip (command example).
pub fn code_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SIDEBAR)
        .stroke(Stroke::new(1.0_f32, HAIRLINE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_keeps_text_roles_distinct() {
        assert_ne!(TEXT, TEXT2);
        assert_ne!(TEXT2, MUTED);
        assert_ne!(ACCENT, ON_ACCENT);
        assert_eq!(PAGE_PAD % 4, 0);
        assert_eq!(SIDEBAR_W as u32 % 4, 0);
    }
}
