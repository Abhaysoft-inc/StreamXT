//! Look and feel. Sign-in and settings: a quiet light theme (off-white canvas, white cards
//! with a hairline border, serif headings, soft grey fields, near-black pill buttons). The
//! studio itself: a dark indigo room with a violet accent.

mod palette;

pub use palette::*;

use std::sync::Arc;

use egui::epaint::Shadow;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Stroke, TextStyle, Vec2,
};

pub const SERIF: &str = "serif";
pub const MEDIUM: &str = "medium";
pub const SEMIBOLD: &str = "semibold";

pub fn serif(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SERIF.into()))
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut fonts, "figtree-400", include_bytes!("../../../assets/fonts/figtree-400.ttf"));
    add(&mut fonts, "figtree-500", include_bytes!("../../../assets/fonts/figtree-500.ttf"));
    add(&mut fonts, "figtree-600", include_bytes!("../../../assets/fonts/figtree-600.ttf"));
    add(&mut fonts, "garamond-500", include_bytes!("../../../assets/fonts/eb-garamond-500.ttf"));

    let family = |primary: &str| {
        let mut v = vec![primary.to_string()];
        v.extend(fallbacks.iter().cloned()); // symbols and emoji come from egui's own fonts
        v
    };
    fonts.families.insert(FontFamily::Proportional, family("figtree-400"));
    fonts.families.insert(FontFamily::Name(MEDIUM.into()), family("figtree-500"));
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), family("figtree-600"));
    fonts.families.insert(FontFamily::Name(SERIF.into()), family("garamond-500"));
    ctx.set_fonts(fonts);

    // Always light, whatever the Windows theme is.
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.set_visuals_of(egui::Theme::Light, visuals());
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.text_styles = [
            (TextStyle::Heading, serif(28.0)),
            (TextStyle::Body, regular(14.5)),
            (TextStyle::Button, medium(14.5)),
            (TextStyle::Small, regular(12.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(14.0, 8.0);
        style.spacing.interact_size = Vec2::new(40.0, 34.0);
        style.spacing.combo_height = 260.0;
        style.spacing.slider_rail_height = 4.0;
    });
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(14);
    v.window_shadow = soft_shadow();
    v.popup_shadow = soft_shadow();
    v.menu_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = FIELD;
    v.text_edit_bg_color = Some(FIELD);
    v.faint_bg_color = FIELD;
    v.override_text_color = None;
    v.hyperlink_color = INK;
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(31, 36, 48, 40);
    v.selection.stroke = Stroke::new(1.5, INK);
    v.text_cursor.stroke = Stroke::new(1.5, INK);

    let radius = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    w.noninteractive.corner_radius = radius;
    for (state, fill) in
        [(&mut w.inactive, FIELD), (&mut w.hovered, FIELD_HOVER), (&mut w.active, FIELD_HOVER), (&mut w.open, FIELD)]
    {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.5, INK);
        state.corner_radius = radius;
        state.expansion = 0.0;
    }
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(220, 223, 228));
    v
}

pub fn soft_shadow() -> Shadow {
    Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(10) }
}

/// The white card everything sits on.
pub fn card() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(28))
        .shadow(soft_shadow())
}

/// A soft grey input well.
pub fn field_frame() -> Frame {
    Frame::new().fill(FIELD).corner_radius(CornerRadius::same(10)).inner_margin(Margin::symmetric(12, 10))
}
