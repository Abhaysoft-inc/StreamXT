//! Form controls: labels, text fields, switches, segmented choices and sliders.

use egui::{Align2, Color32, CornerRadius, Rect, Response, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};

use crate::gui::theme::{self, FAINT, FIELD, INK, MUTED};

pub fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::medium(14.0)).color(INK));
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::regular(12.5)).color(MUTED));
}

/// A full-width soft input.
pub fn text_field(ui: &mut Ui, value: &mut String, hint_text: &str, password: bool, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        TextEdit::singleline(value)
            .hint_text(RichText::new(hint_text).color(FAINT))
            .password(password)
            .font(theme::regular(14.5))
            .text_color(INK)
            .frame(theme::field_frame())
            .desired_width(f32::INFINITY),
    )
}

/// Text segments, one selected. Returns true when the selection changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)], enabled: bool) -> bool {
    let height = 36.0;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(10), FIELD);
    let seg_w = (width - 6.0) / options.len() as f32;
    let mut changed = false;
    for (i, (opt, text)) in options.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left() + 3.0 + i as f32 * seg_w, rect.top() + 3.0),
            vec2(seg_w, height - 6.0),
        );
        let id = ui.make_persistent_id(("seg", *text));
        let resp = ui.interact(r, id, if enabled { Sense::click() } else { Sense::hover() });
        let selected = *value == *opt;
        if selected {
            ui.painter().rect_filled(r.translate(vec2(0.0, 1.0)), CornerRadius::same(8), Color32::from_black_alpha(10));
            ui.painter().rect_filled(r, CornerRadius::same(8), Color32::WHITE);
        } else if resp.hovered() && enabled {
            ui.painter().rect_filled(r, CornerRadius::same(8), Color32::from_white_alpha(120));
        }
        let color = if selected {
            INK
        } else if enabled {
            MUTED
        } else {
            FAINT
        };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, *text, theme::medium(13.5), color);
        if resp.clicked() && !selected {
            *value = *opt;
            changed = true;
        }
    }
    changed
}

/// An on/off switch with a label to its right. Returns true when toggled.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str, enabled: bool) -> bool {
    let galley = ui.painter().layout_no_wrap(text.into(), theme::regular(14.0), if enabled { INK } else { FAINT });
    let size = vec2(36.0 + 10.0 + galley.size().x, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let toggled = enabled && resp.clicked();
    if toggled {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track = Rect::from_min_size(rect.left_top() + vec2(0.0, 1.0), vec2(36.0, 20.0));
    let p = ui.painter();
    let off = Color32::from_rgb(214, 218, 225);
    p.rect_filled(track, CornerRadius::same(10), lerp_color(off, INK, t));
    let x = egui::lerp(track.left() + 10.0..=track.right() - 10.0, t);
    p.circle_filled(pos2(x, track.center().y), 7.5, Color32::WHITE);
    p.galley(pos2(track.right() + 10.0, rect.center().y - galley.size().y / 2.0), galley, INK);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    toggled
}

pub(super) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// A compact volume slider (0–200 %).
pub fn volume(ui: &mut Ui, gain: &mut f32, width: f32) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = width;
        ui.spacing_mut().slider_rail_height = 4.0;
        let w = &mut ui.visuals_mut().widgets;
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active] {
            state.bg_fill = INK;
            state.fg_stroke = Stroke::new(2.0, Color32::WHITE);
            state.bg_stroke = Stroke::NONE;
        }
        ui.add(
            egui::Slider::new(gain, 0.0..=2.0)
                .show_value(false)
                .trailing_fill(true)
                .handle_shape(egui::style::HandleShape::Circle),
        )
        .on_hover_text(format!("Volume {:.0}%", *gain * 100.0))
    })
    .inner
}
