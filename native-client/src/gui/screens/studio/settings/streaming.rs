//! Settings → Streaming: destinations, keys and quality.

use crate::gui::prelude::*;

impl App {
    pub(crate) fn stream_settings(&mut self, ui: &mut Ui) {
        let locked = self.running().is_some();
        ui.horizontal(|ui| {
            label(ui, "Where the show goes");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(kind) = self.encoder {
                    chip(ui, &format!("Encoder · {}", encoder_name(kind)), if kind.is_software() { WARN } else { OK });
                } else if let Some(e) = &self.encoder_error {
                    chip(ui, "No encoder", LIVE).on_hover_text(e);
                } else {
                    chip(ui, "Checking encoder…", MUTED);
                }
            });
        });
        hint(
            ui,
            if self.direct_mode {
                "Without an account the show goes straight from this PC to one destination."
            } else {
                "Send once; StreamXT fans out to every destination, so extra ones cost you no upload."
            },
        );
        ui.add_space(8.0);
        let max = if self.direct_mode { 1 } else { MAX_DESTINATIONS };
        let mut remove = None;
        let count = self.settings.destinations.len();
        for (i, d) in self.settings.destinations.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ComboBox::from_id_salt(("kind", i))
                    .width(132.0)
                    .selected_text(if d.kind == "youtube" { "YouTube" } else { "Custom RTMP" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut d.kind, "youtube".to_string(), "YouTube");
                        ui.selectable_value(&mut d.kind, "custom_rtmp".to_string(), "Custom RTMP");
                    });
                let eye = if self.show_key[i] { "Hide" } else { "Show" };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if count > 1 && link(ui, "Remove").clicked() {
                        remove = Some(i);
                    }
                    if link(ui, eye).clicked() {
                        self.show_key[i] = !self.show_key[i];
                    }
                    text_field(ui, &mut d.key, "Stream key", !self.show_key[i], !locked);
                });
            });
            if d.kind == "custom_rtmp" {
                text_field(ui, &mut d.server, "rtmp://live.twitch.tv/app", false, !locked);
            }
            ui.add_space(4.0);
        }
        if let Some(i) = remove {
            self.settings.destinations.remove(i);
        }
        if !locked && self.settings.destinations.len() < max && link(ui, "+ Add destination").clicked() {
            self.settings.destinations.push(SavedDestination {
                kind: "youtube".into(),
                server: String::new(),
                key: String::new(),
            });
        }

        ui.add_space(14.0);
        label(ui, "Episode title");
        text_field(
            ui,
            &mut self.settings.title,
            "Shown in the studio; sent with the stream when signed in",
            false,
            true,
        );

        ui.add_space(14.0);
        label(ui, "Quality");
        let mut q = self.quality();
        if segmented(
            ui,
            &mut q,
            &[(Quality::P720_30, "720p · 30"), (Quality::P720_60, "720p · 60"), (Quality::P1080_30, "1080p · 30")],
            !locked,
        ) {
            self.settings.quality = q.as_str().into();
        }
        hint(
            ui,
            if locked {
                "Quality can change after the show."
            } else {
                "720p · 30 suits most connections and older PCs."
            },
        );

        ui.add_space(14.0);
        switch(ui, &mut self.settings.record_copy, "Also save a recording on this PC when going live", true);
        hint(ui, "Recordings go to Videos\\StreamXT.");
    }
}
