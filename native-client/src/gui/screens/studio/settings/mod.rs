//! The Settings window: everything you set once (keys, quality, devices, guest room).

mod devices;
mod guest;
mod streaming;

use egui::Margin;

use crate::gui::prelude::*;

impl App {
    pub(crate) fn open_settings(&mut self, tab: SettingsTab, note: Option<&str>) {
        self.settings_open = true;
        self.settings_tab = tab;
        self.settings_note = note.map(str::to_string);
    }

    pub(crate) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut done = false;
        let max_h = (ctx.content_rect().height() - 380.0).max(200.0);
        let modal = egui::Modal::new(egui::Id::unique("settings"))
            .frame(theme::card().inner_margin(Margin::same(26)))
            .backdrop_color(Color32::from_black_alpha(140));
        let resp = modal.show(ctx, |ui| {
            ui.set_width(600.0);
            ui.horizontal(|ui| {
                section_title(ui, "Settings");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "Close").clicked() {
                        done = true;
                    }
                });
            });
            if let Some(note) = &self.settings_note {
                ui.label(RichText::new(note).font(theme::medium(13.5)).color(WARN));
            }
            ui.add_space(10.0);
            let mut tab = self.settings_tab;
            segmented(
                ui,
                &mut tab,
                &[
                    (SettingsTab::Stream, "Streaming"),
                    (SettingsTab::Devices, "Cameras & sound"),
                    (SettingsTab::Guest, "Guest"),
                ],
                true,
            );
            self.settings_tab = tab;
            ui.add_space(18.0);
            egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 6.0);
                match tab {
                    SettingsTab::Stream => self.stream_settings(ui),
                    SettingsTab::Devices => self.device_settings(ui),
                    SettingsTab::Guest => self.guest_settings(ui),
                }
            });
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, "Done", 120.0, true).clicked() {
                    done = true;
                }
            });
        });
        if done || resp.should_close() {
            self.settings_open = false;
            self.settings_note = None;
            let _ = self.settings.save();
        }
    }
}
