//! Settings → Cameras & sound: choosing devices.

use crate::gui::prelude::*;

impl App {
    pub(crate) fn device_settings(&mut self, ui: &mut Ui) {
        self.cameras_card(ui);
        ui.add_space(8.0);
        switch(ui, &mut self.settings.show_names, "Show names on screen", true);

        let displays = self.env.as_ref().map(|e| e.displays.clone()).unwrap_or_default();
        if displays.len() > 1 {
            ui.add_space(14.0);
            label(ui, "Screen to share");
            let name = |i: usize| format!("Screen {} · {}×{}", i + 1, displays[i].width, displays[i].height);
            let mut pick = self.share_display.min(displays.len() - 1);
            ComboBox::from_id_salt("share-display").width(ui.available_width()).selected_text(name(pick)).show_ui(
                ui,
                |ui| {
                    for i in 0..displays.len() {
                        ui.selectable_value(&mut pick, i, name(i));
                    }
                },
            );
            self.share_display = pick;
            if self.sharing.is_some() {
                self.sharing = Some(pick);
            }
        }
        ui.add_space(22.0);
        self.sound_card(ui);
    }

    pub(crate) fn cameras_card(&mut self, ui: &mut Ui) {
        section_title(ui, "Cameras");
        let cameras = self.env.as_ref().map(|e| e.cameras.clone()).unwrap_or_default();
        if self.env.is_some() && cameras.is_empty() {
            hint(ui, "No camera found. Plug one in and reopen StreamXT, or invite a guest.");
        }
        for slot in 0..2 {
            ui.add_space(8.0);
            label(ui, &format!("Camera {}", slot + 1));
            let other = if slot == 0 { self.settings.cam2.clone() } else { self.settings.cam1.clone() };
            let status = self.studio.as_ref().and_then(|s| s.camera(slot)).map(|c| {
                let problem = c.problem.lock().unwrap_or_else(|e| e.into_inner()).clone();
                (c.fps.load(Ordering::Relaxed), problem)
            });
            let choice = if slot == 0 { &mut self.settings.cam1 } else { &mut self.settings.cam2 };
            ComboBox::from_id_salt(("cam", slot))
                .width(ui.available_width())
                .truncate()
                .selected_text(if choice.is_empty() { "Off".to_string() } else { choice.clone() })
                .show_ui(ui, |ui| {
                    ui.selectable_value(choice, String::new(), "Off");
                    for c in &cameras {
                        ui.add_enabled_ui(*c != other, |ui| {
                            ui.selectable_value(choice, c.clone(), c);
                        });
                    }
                });
            if !choice.is_empty() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let name = &mut self.settings.names[slot];
                    ui.scope(|ui| {
                        ui.set_max_width(ui.available_width() - 90.0);
                        text_field(ui, name, "Name on screen", false, true);
                    });
                    let switched_off = self.cam_off[slot];
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &status {
                        _ if switched_off => {
                            ui.label(RichText::new("Off").font(theme::regular(12.5)).color(LIVE));
                        }
                        Some((fps, _)) if *fps > 0 => {
                            ui.label(RichText::new(format!("{fps} fps")).font(theme::regular(12.5)).color(OK));
                        }
                        Some((_, Some(p))) => {
                            ui.label(RichText::new("Not working").font(theme::regular(12.5)).color(LIVE))
                                .on_hover_text(p);
                        }
                        _ => {
                            ui.label(RichText::new("Starting…").font(theme::regular(12.5)).color(MUTED));
                        }
                    });
                });
                if let Some((0, Some(p))) = &status {
                    hint(ui, p);
                }
            }
        }
    }

    pub(crate) fn sound_card(&mut self, ui: &mut Ui) {
        section_title(ui, "Sound");
        let (mics, speakers) = self.env.as_ref().map(|e| (e.mics.clone(), e.speakers.clone())).unwrap_or_default();
        let levels = self.levels.clone();
        let rows: [(&str, &'static str, &mut String, &mut f32, &[DeviceEntry]); 3] = [
            ("Microphone 1", "mic1", &mut self.settings.mic, &mut self.settings.mic_gain, &mics),
            ("Microphone 2", "mic2", &mut self.settings.mic2, &mut self.settings.mic2_gain, &mics),
            ("Computer sound", "desktop", &mut self.settings.desktop, &mut self.settings.desktop_gain, &speakers),
        ];
        for (idx, (title, role, choice, gain, devices)) in rows.into_iter().enumerate() {
            ui.add_space(8.0);
            label(ui, title);
            // A fixed-height row: a bare right-to-left layout would take all the height left.
            let row = vec2(ui.available_width(), 36.0);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                volume(ui, gain, 96.0);
                ComboBox::from_id_salt(("audio", idx))
                    .width((ui.available_width() - 36.0).max(80.0))
                    .truncate()
                    .selected_text(device_label(choice, devices))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(choice, "default".to_string(), device_label("default", devices));
                        for (name, _) in devices {
                            ui.selectable_value(choice, name.clone(), name);
                        }
                        ui.selectable_value(choice, "none".to_string(), "Off");
                    });
            });
            let muted = self.muted[idx];
            if muted && choice != "none" {
                ui.label(RichText::new("Muted").font(theme::regular(12.5)).color(LIVE));
            }
            level_meter(ui, if choice == "none" || muted { 0.0 } else { levels.get(role).copied().unwrap_or(0.0) });
        }
        ui.add_space(8.0);
        label(ui, "Guest");
        ui.horizontal(|ui| {
            let monitor = self.studio.as_ref().and_then(|s| s.audio.as_ref()).and_then(|a| a.monitor_device.clone());
            let text = monitor.map(|d| format!("You hear them on {d}")).unwrap_or_else(|| "Remote guest".into());
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - 120.0);
                ui.add(egui::Label::new(RichText::new(text).font(theme::regular(13.0)).color(MUTED)).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                volume(ui, &mut self.settings.guest_gain, 96.0);
            });
        });
        level_meter(ui, if self.muted[3] { 0.0 } else { levels.get("guest").copied().unwrap_or(0.0) });
        if self.settings.desktop != "none" && self.room_open {
            ui.add_space(4.0);
            hint(ui, "Computer sound also captures your guest's voice; turn it off unless you play clips.");
        }
        if let Some((_, msg)) = &self.audio_error {
            ui.add_space(4.0);
            ui.label(RichText::new(msg).font(theme::regular(12.5)).color(LIVE));
        }
    }
}
