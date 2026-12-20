//! Small read-outs: level meters, chips and section headings.

use egui::{Align2, Color32, CornerRadius, Response, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::gui::theme::{self, BORDER, FAINT, FIELD, INK, LIVE, OK};

/// A horizontal peak meter, green → amber → red.
pub fn level_meter(ui: &mut Ui, level: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), FIELD);
    if level <= 0.0005 {
        return;
    }
    let db = 20.0 * level.log10();
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let color = if db > -3.0 {
        LIVE
    } else if db > -12.0 {
        theme::WARN
    } else {
        OK
    };
    let mut r = rect;
    r.set_width(rect.width() * frac);
    p.rect_filled(r, CornerRadius::same(3), color);
}

/// A small rounded status chip with a dot.
pub fn chip(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.into(), theme::medium(12.5), color);
    let size = vec2(galley.size().x + 28.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(12), color.gamma_multiply(0.1));
    p.circle_filled(pos2(rect.left() + 12.0, rect.center().y), 3.5, color);
    p.galley(pos2(rect.left() + 20.0, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// A thin "or" divider like the reference login card.
pub fn or_divider(ui: &mut Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    let p = ui.painter();
    let y = rect.center().y;
    p.hline(rect.left()..=rect.center().x - 18.0, y, Stroke::new(1.0, BORDER));
    p.hline(rect.center().x + 18.0..=rect.right(), y, Stroke::new(1.0, BORDER));
    p.text(rect.center(), Align2::CENTER_CENTER, "or", theme::regular(13.0), FAINT);
}

/// Section title inside a card.
pub fn section_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::serif(24.0)).color(INK));
}
