//! Buttons and links, light and dark.

use egui::{Align2, Color32, CornerRadius, Response, RichText, Sense, Stroke, Ui, pos2, vec2};

use super::icons::{Glyph, draw_glyph};
use super::inputs::lerp_color;
use crate::gui::theme::{
    self, ACCENT, ACCENT_HOVER, BORDER, FAINT, INK, INK_HOVER, LIVE, MUTED, ON_AIR, S_LINE, S_MUTED, S_PANEL,
    S_PANEL_HOVER, S_TEXT,
};

fn pill(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    hover: Color32,
    fg: Color32,
    border: Option<Color32>,
    width: f32,
    enabled: bool,
) -> Response {
    let height = 42.0;
    let (rect, resp) =
        ui.allocate_exact_size(vec2(width, height), if enabled { Sense::click() } else { Sense::hover() });
    let fill = if !enabled {
        if fill == Color32::WHITE {
            fill
        } else if fill == INK {
            Color32::from_rgb(203, 207, 214)
        } else {
            fill.gamma_multiply(0.45) // the studio's dark buttons just dim
        }
    } else if resp.is_pointer_button_down_on() || resp.hovered() {
        hover
    } else {
        fill
    };
    let p = ui.painter();
    if fill != Color32::WHITE {
        p.rect_filled(
            rect.translate(vec2(0.0, 1.5)),
            CornerRadius::same(21),
            Color32::from_black_alpha(if enabled { 14 } else { 0 }),
        );
    }
    p.rect_filled(rect, CornerRadius::same(21), fill);
    if let Some(b) = border {
        p.rect_stroke(rect, CornerRadius::same(21), Stroke::new(1.0, b), egui::StrokeKind::Inside);
    }
    let fg = if enabled {
        fg
    } else if fg == Color32::WHITE {
        Color32::WHITE
    } else {
        FAINT
    };
    p.text(rect.center(), Align2::CENTER_CENTER, text, theme::semibold(14.5), fg);
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}

pub fn primary_button(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    pill(ui, text, INK, INK_HOVER, Color32::WHITE, None, width, enabled)
}

pub fn secondary_button(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    pill(ui, text, Color32::WHITE, Color32::from_rgb(249, 250, 251), INK, Some(BORDER), width, enabled)
}

pub fn danger_button(ui: &mut Ui, text: &str, width: f32) -> Response {
    pill(ui, text, LIVE, Color32::from_rgb(205, 56, 62), Color32::WHITE, None, width, true)
}

/// The studio's main call to action (Go live).
pub fn accent_button(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    pill(ui, text, ACCENT, ACCENT_HOVER, Color32::WHITE, None, width, enabled)
}

/// A quiet button on the dark studio.
pub fn ghost_button(ui: &mut Ui, text: &str, width: f32, enabled: bool) -> Response {
    pill(ui, text, S_PANEL, S_PANEL_HOVER, S_TEXT, Some(S_LINE), width, enabled)
}

/// A text link on the dark studio.
pub fn dark_link(ui: &mut Ui, text: &str) -> Response {
    let resp =
        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.0)).color(S_MUTED)).sense(Sense::click()));
    if resp.hovered() {
        let r = resp.rect;
        ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, S_MUTED));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Underline-on-hover text link.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    let resp =
        ui.add(egui::Label::new(RichText::new(text).font(theme::medium(13.5)).color(MUTED)).sense(Sense::click()));
    if resp.hovered() {
        let r = resp.rect;
        ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, MUTED));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// How a [`round_button`] looks.
#[derive(Clone, Copy, PartialEq)]
pub enum RoundState {
    /// On and working.
    Normal,
    /// Switched off or muted: red, struck through.
    Off,
    /// Doing something special right now (sharing the screen).
    Active,
}

/// A round icon button with a caption under it, for the studio's control row.
/// `level` (0..1) tints the icon green while the source makes sound.
pub fn round_button(ui: &mut Ui, glyph: Glyph, state: RoundState, text: &str, level: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(66.0, 72.0), Sense::click());
    let c = pos2(rect.center().x, rect.top() + 25.0);
    let hovered = resp.hovered();
    let (bg, fg) = match state {
        RoundState::Normal => (if hovered { S_PANEL_HOVER } else { S_PANEL }, S_TEXT),
        RoundState::Off => (if hovered { Color32::from_rgb(214, 60, 66) } else { LIVE }, Color32::WHITE),
        RoundState::Active => (if hovered { ACCENT_HOVER } else { ACCENT }, Color32::WHITE),
    };
    let p = ui.painter();
    p.circle_filled(c, 24.0, bg);
    if state == RoundState::Normal {
        p.circle_stroke(c, 24.0, Stroke::new(1.0, S_LINE));
    }
    let icon = if state == RoundState::Normal { lerp_color(fg, ON_AIR, (level * 4.0).clamp(0.0, 1.0)) } else { fg };
    draw_glyph(p, glyph, c, icon);
    if state == RoundState::Off {
        let (a, b) = (c + vec2(-9.0, -9.0), c + vec2(9.0, 9.0));
        p.line_segment([a, b], Stroke::new(5.0, bg));
        p.line_segment([a, b], Stroke::new(2.0, fg));
    }
    p.text(pos2(rect.center().x, rect.bottom() - 9.0), Align2::CENTER_CENTER, text, theme::medium(12.0), S_MUTED);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A full-width "+ text" button for the studio's side rail.
pub fn rail_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), 44.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let bg = if resp.hovered() && enabled { S_PANEL_HOVER } else { S_PANEL };
    p.rect_filled(rect, CornerRadius::same(22), bg);
    let galley = p.layout_no_wrap(text.into(), theme::semibold(14.0), S_TEXT);
    let total = 14.0 + 8.0 + galley.size().x;
    let left = rect.center().x - total / 2.0;
    draw_glyph(p, Glyph::Plus, pos2(left + 7.0, rect.center().y), S_TEXT);
    p.galley(
        pos2(left + 22.0, rect.center().y - galley.size().y / 2.0),
        galley,
        if enabled { S_TEXT } else { S_MUTED },
    );
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}
