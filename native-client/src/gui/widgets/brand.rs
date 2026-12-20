//! The StreamXT mark and wordmark.

use egui::{Color32, Pos2, Sense, Stroke, Ui, pos2, vec2};

use crate::gui::theme::{self, INK};

/// The StreamXT mark: a dot broadcasting two arcs each way, then the serif wordmark.
pub fn logo(ui: &mut Ui, size: f32) {
    logo_in(ui, size, INK);
}

/// The logo in `ink` (white on the dark studio).
pub fn logo_in(ui: &mut Ui, size: f32, ink: Color32) {
    let mark = size * 0.9;
    let text_galley = ui.painter().layout_no_wrap("StreamXT".into(), theme::serif(size), ink);
    let total = vec2(mark + size * 0.35 + text_galley.size().x, size * 1.2);
    let (rect, _) = ui.allocate_exact_size(total, Sense::hover());
    let p = ui.painter();
    let c = pos2(rect.left() + mark / 2.0, rect.center().y);
    p.circle_filled(c, mark * 0.13, ink);
    for (i, r) in [mark * 0.28, mark * 0.45].into_iter().enumerate() {
        let stroke = Stroke::new(mark * 0.075, if i == 0 { ink } else { ink.gamma_multiply(0.55) });
        for side in [-1.0f32, 1.0] {
            let pts: Vec<Pos2> = (0..=12)
                .map(|k| {
                    let a = (-50.0 + 100.0 * k as f32 / 12.0).to_radians();
                    pos2(c.x + side * r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, stroke));
        }
    }
    p.galley(pos2(c.x + mark / 2.0 + size * 0.35, rect.center().y - text_galley.size().y / 2.0), text_galley, ink);
}
