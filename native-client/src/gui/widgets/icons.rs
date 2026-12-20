//! Hand-drawn icons for the studio controls and the layout picker.

use egui::{Color32, CornerRadius, Pos2, Rect, Response, Sense, Stroke, Ui, vec2};

use crate::gui::theme::{ACCENT, S_PANEL, S_PANEL_HOVER};

/// What a [`media_toggle`] shows.
#[derive(Clone, Copy)]
pub enum Glyph {
    Camera,
    Mic,
    Speaker,
    Share,
    Person,
    Gear,
    Plus,
}

pub(super) fn draw_glyph(p: &egui::Painter, glyph: Glyph, c: Pos2, color: Color32) {
    use egui::{Shape, StrokeKind};
    let stroke = Stroke::new(1.8, color);
    let arc = |center: Pos2, r: f32, from: f32, to: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|i| {
                let a = from + (to - from) * i as f32 / 16.0;
                center + vec2(a.cos(), a.sin()) * r
            })
            .collect()
    };
    match glyph {
        Glyph::Camera => {
            let body = Rect::from_min_max(c + vec2(-9.0, -6.0), c + vec2(3.5, 6.0));
            p.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Middle);
            p.add(Shape::convex_polygon(
                vec![c + vec2(4.5, -1.5), c + vec2(9.5, -5.0), c + vec2(9.5, 5.0), c + vec2(4.5, 1.5)],
                color,
                Stroke::NONE,
            ));
        }
        Glyph::Mic => {
            let capsule = Rect::from_min_max(c + vec2(-3.5, -9.5), c + vec2(3.5, 2.5));
            p.rect_filled(capsule, CornerRadius::same(4), color);
            p.add(Shape::line(arc(c + vec2(0.0, -1.5), 6.5, 0.0, std::f32::consts::PI), stroke));
            p.line_segment([c + vec2(0.0, 5.0), c + vec2(0.0, 9.0)], stroke);
            p.line_segment([c + vec2(-3.5, 9.0), c + vec2(3.5, 9.0)], stroke);
        }
        Glyph::Speaker => {
            p.add(Shape::convex_polygon(
                vec![
                    c + vec2(-9.0, -3.0),
                    c + vec2(-5.5, -3.0),
                    c + vec2(0.0, -8.0),
                    c + vec2(0.0, 8.0),
                    c + vec2(-5.5, 3.0),
                    c + vec2(-9.0, 3.0),
                ],
                color,
                Stroke::NONE,
            ));
            let q = std::f32::consts::FRAC_PI_4;
            p.add(Shape::line(arc(c, 4.5, -q, q), stroke));
            p.add(Shape::line(arc(c, 8.5, -q, q), stroke));
        }
        Glyph::Share => {
            let screen = Rect::from_min_max(c + vec2(-9.5, -7.5), c + vec2(9.5, 5.5));
            p.rect_stroke(screen, CornerRadius::same(2), stroke, StrokeKind::Middle);
            p.line_segment([c + vec2(-4.5, 9.0), c + vec2(4.5, 9.0)], stroke);
            // An arrow up out of the screen.
            p.line_segment([c + vec2(0.0, 2.5), c + vec2(0.0, -4.0)], stroke);
            p.add(Shape::line(vec![c + vec2(-3.5, -1.0), c + vec2(0.0, -4.5), c + vec2(3.5, -1.0)], stroke));
        }
        Glyph::Gear => {
            for k in 0..8 {
                let d = vec2(
                    (k as f32 * std::f32::consts::FRAC_PI_4).cos(),
                    (k as f32 * std::f32::consts::FRAC_PI_4).sin(),
                );
                p.line_segment([c + d * 6.0, c + d * 9.0], Stroke::new(3.0, color));
            }
            p.circle_stroke(c, 5.5, Stroke::new(2.4, color));
        }
        Glyph::Plus => {
            p.line_segment([c + vec2(-6.0, 0.0), c + vec2(6.0, 0.0)], Stroke::new(2.0, color));
            p.line_segment([c + vec2(0.0, -6.0), c + vec2(0.0, 6.0)], Stroke::new(2.0, color));
        }
        Glyph::Person => {
            p.circle_filled(c + vec2(0.0, -4.5), 4.0, color);
            let mut body = arc(c + vec2(0.0, 9.5), 7.5, std::f32::consts::PI, std::f32::consts::TAU);
            body.reverse();
            p.add(Shape::convex_polygon(body, color, Stroke::NONE));
        }
    }
}

/// A layout choice drawn as a small picture of the layout (`tiles` in a 160×90 space).
pub fn layout_icon(ui: &mut Ui, tiles: &[(f32, f32, f32, f32)], selected: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(64.0, 42.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    let bg = if selected || (resp.hovered() && enabled) { S_PANEL_HOVER } else { S_PANEL };
    p.rect_filled(rect, CornerRadius::same(9), bg);
    if selected {
        p.rect_stroke(rect, CornerRadius::same(9), Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
    }
    let thumb = Rect::from_center_size(rect.center(), vec2(46.0, 25.9));
    p.rect_filled(thumb, CornerRadius::same(3), Color32::from_rgb(20, 18, 36));
    let fill = if selected { Color32::from_rgb(236, 234, 248) } else { Color32::from_rgb(128, 123, 170) };
    let (sx, sy) = (thumb.width() / 160.0, thumb.height() / 90.0);
    for (x, y, w, h) in tiles {
        let r = Rect::from_min_size(thumb.left_top() + vec2(x * sx, y * sy), vec2(w * sx, h * sy)).shrink(0.6);
        p.rect_filled(r, CornerRadius::same(1), fill);
    }
    if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp }
}
