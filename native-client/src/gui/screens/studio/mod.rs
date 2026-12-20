//! The studio screen, laid out like a broadcast control room:
//!
//! ```text
//!  logo · episode                               health · 12:04 · LIVE   [Record] [Go live]
//!  ┌ rail ──────┐   ┌──────────────── stage (program preview) ────────────────┐
//!  │ + Invite   │   │                                                          │
//!  │ [Camera 1] │   └──────────────────────────────────────────────────────────┘
//!  │ [Guest]    │            ▭ ▭ ▭ ▭   layouts
//!  │ [Screen]   │        (mic) (cam) (share) (settings)
//!  └────────────┘
//! ```
//!
//! Everything you set once (keys, quality, devices, servers) lives in the Settings window,

mod controls;
mod rail;
mod settings;
mod stage;
mod thumbnails;
mod top_bar;

use egui::{Margin, Sense};

use crate::gui::prelude::*;

/// Which page of the Settings window is showing.
#[derive(Clone, Copy, PartialEq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    Stream,
    Devices,
    Guest,
}

impl App {
    pub(crate) fn studio_screen(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.refresh_thumbnails(&ctx);
        egui::Frame::new().fill(S_BG).inner_margin(Margin::symmetric(22, 14)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.top_bar(ui);
            ui.add_space(10.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(r, 0.0, S_LINE);
            ui.add_space(16.0);

            if let Some(err) = &self.env_error {
                ui.label(RichText::new("FFmpeg is missing").font(theme::serif(24.0)).color(S_TEXT));
                ui.label(RichText::new(err).color(LIVE));
                ui.label(
                    RichText::new("Put ffmpeg.exe next to StreamXT, or set FFMPEG_PATH, then restart.").color(S_MUTED),
                );
                return;
            }

            let total = ui.available_width();
            let height = ui.available_height();
            let rail_w = 228.0;
            let center_w = total - rail_w - 28.0;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(vec2(rail_w, height), Layout::top_down(Align::Min), |ui| {
                    egui::ScrollArea::vertical().id_salt("rail").auto_shrink([false, false]).show(ui, |ui| {
                        ui.set_width(rail_w);
                        self.rail(ui);
                    });
                });
                ui.add_space(28.0);
                ui.allocate_ui_with_layout(vec2(center_w, height), Layout::top_down(Align::Center), |ui| {
                    ui.set_width(center_w);
                    self.center(ui, center_w, height);
                });
            });
        });
        self.settings_window(&ctx);
    }
}
