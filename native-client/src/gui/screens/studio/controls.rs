//! The round control row: mic, camera, screen share and settings.

use crate::gui::prelude::*;

impl App {
    /// Round buttons for everything you switch during a show.
    /// Ctrl+E is camera 1 and Ctrl+D microphone 1, as in most call apps.
    pub(crate) fn controls(&mut self, ui: &mut Ui) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        if ui.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, Key::E)))
            && !self.settings.cam1.is_empty()
        {
            self.cam_off[0] = !self.cam_off[0];
        }
        if ui.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, Key::D)))
            && self.settings.mic != "none"
        {
            self.muted[0] = !self.muted[0];
        }

        pub(crate) enum Action {
            Mute(usize),
            Camera(usize),
            Share,
            Settings,
        }
        let level = |role: &str| self.levels.get(role).copied().unwrap_or(0.0);
        let two_mics = self.settings.mic != "none" && self.settings.mic2 != "none";
        let two_cams = !self.settings.cam1.is_empty() && !self.settings.cam2.is_empty();
        let guest_here = self.guest_phase == GuestPhase::Connected;
        let can_share = self.env.as_ref().is_some_and(|e| !e.displays.is_empty());
        let state = |off: bool| if off { RoundState::Off } else { RoundState::Normal };

        // (glyph, state, caption, tooltip, level, action)
        let mut buttons: Vec<(Glyph, RoundState, String, String, f32, Action)> = Vec::new();
        let mics = [(0, self.settings.mic != "none", "mic1"), (1, self.settings.mic2 != "none", "mic2")];
        for (i, used, role) in mics {
            if used {
                let caption = if two_mics { format!("Mic {}", i + 1) } else { "Mic".into() };
                let tip = format!(
                    "{}{}",
                    if self.muted[i] { "Unmute" } else { "Mute" },
                    if i == 0 { "  (Ctrl+D)" } else { "" }
                );
                buttons.push((
                    Glyph::Mic,
                    state(self.muted[i]),
                    caption,
                    tip,
                    if self.muted[i] { 0.0 } else { level(role) },
                    Action::Mute(i),
                ));
            }
        }
        for slot in 0..2 {
            let device = if slot == 0 { &self.settings.cam1 } else { &self.settings.cam2 };
            if !device.is_empty() {
                let caption = if two_cams { format!("Camera {}", slot + 1) } else { "Camera".into() };
                let tip = format!(
                    "{} {}{}",
                    if self.cam_off[slot] { "Turn on" } else { "Turn off" },
                    short(device),
                    if slot == 0 { "  (Ctrl+E)" } else { "" }
                );
                buttons.push((Glyph::Camera, state(self.cam_off[slot]), caption, tip, 0.0, Action::Camera(slot)));
            }
        }
        if self.settings.desktop != "none" {
            let tip = if self.muted[2] { "Unmute computer sound" } else { "Mute computer sound" };
            buttons.push((
                Glyph::Speaker,
                state(self.muted[2]),
                "PC sound".into(),
                tip.into(),
                if self.muted[2] { 0.0 } else { level("desktop") },
                Action::Mute(2),
            ));
        }
        if guest_here {
            let tip =
                if self.muted[3] { "Unmute your guest" } else { "Mute your guest (in the show and your headphones)" };
            buttons.push((
                Glyph::Person,
                state(self.muted[3]),
                "Guest".into(),
                tip.into(),
                if self.muted[3] { 0.0 } else { level("guest") },
                Action::Mute(3),
            ));
        }
        if can_share {
            let sharing = self.sharing.is_some();
            let (st, caption, tip) = if sharing {
                (RoundState::Active, "Stop share", "Take your screen off the show")
            } else {
                (RoundState::Normal, "Share", "Show your screen in the show and to your guest")
            };
            buttons.push((Glyph::Share, st, caption.into(), tip.into(), 0.0, Action::Share));
        }
        buttons.push((
            Glyph::Gear,
            RoundState::Normal,
            "Settings".into(),
            "Stream keys, quality, devices, guest server".into(),
            0.0,
            Action::Settings,
        ));

        let gap = 6.0;
        let row_w = buttons.len() as f32 * (66.0 + gap) - gap;
        let mut clicked = None;
        ui.allocate_ui_with_layout(vec2(row_w, 72.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (glyph, st, caption, tip, lvl, action) in buttons {
                if round_button(ui, glyph, st, &caption, lvl).on_hover_text(tip).clicked() {
                    clicked = Some(action);
                }
            }
        });
        match clicked {
            Some(Action::Mute(i)) => self.muted[i] = !self.muted[i],
            Some(Action::Camera(slot)) => self.cam_off[slot] = !self.cam_off[slot],
            Some(Action::Share) => self.toggle_share(),
            Some(Action::Settings) => self.open_settings(self.settings_tab, None),
            None => {}
        }

        // Say so when screen sharing does not work.
        if self.sharing.is_some()
            && let Some((0, Some(p))) =
                self.studio.as_ref().and_then(|s| s.screen()).map(|f| {
                    (f.fps.load(Ordering::Relaxed), f.problem.lock().unwrap_or_else(|e| e.into_inner()).clone())
                })
        {
            ui.label(
                RichText::new(format!("Screen sharing is not working: {p}")).font(theme::regular(12.5)).color(LIVE),
            );
        }
    }

    /// Starts or stops sharing. Starting puts the screen centre stage (people beside it);
    /// stopping brings back the layout from before.
    pub(crate) fn toggle_share(&mut self) {
        if self.sharing.take().is_some() {
            let shows_screen = matches!(
                self.settings.layout,
                StageLayout::Pip(SourceId::Screen) | StageLayout::Solo(SourceId::Screen)
            );
            let before = self.layout_before_share.take();
            if shows_screen {
                self.settings.layout = before.unwrap_or(StageLayout::Grid);
            }
        } else {
            let screens = self.env.as_ref().map_or(1, |e| e.displays.len().max(1));
            self.sharing = Some(self.share_display.min(screens - 1));
            self.layout_before_share = Some(self.settings.layout);
            self.settings.layout = StageLayout::Pip(SourceId::Screen);
        }
    }
}
