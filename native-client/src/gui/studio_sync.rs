//! Keeping the running studio (cameras, screen, guest room, audio, scene) in step with the UI's choices.

use crate::gui::prelude::*;

impl App {
    /// Pushes the settings into the running studio and keeps its audio open.
    pub(crate) fn sync_studio(&mut self, ctx: &egui::Context) {
        // A screen layout saved from an earlier session, with nothing shared now.
        if self.sharing.is_none()
            && matches!(self.settings.layout, StageLayout::Pip(SourceId::Screen) | StageLayout::Solo(SourceId::Screen))
        {
            self.settings.layout = StageLayout::Grid;
        }
        // The shared screen gets no name tag.
        let names = SourceId::ALL.map(|id| if id == SourceId::Screen { String::new() } else { self.name_of(id) });
        let share = self.sharing.and_then(|i| self.env.as_ref()?.displays.get(i).copied());
        let live = self.running().is_some();
        let canvas = canvas_for(self.quality());
        let Some(studio) = &mut self.studio else { return };

        if !live {
            studio.set_canvas(canvas);
        }
        // A camera switched off is released, so its light goes out too.
        studio.set_camera(0, some(&self.settings.cam1).filter(|_| !self.cam_off[0]));
        studio.set_camera(1, some(&self.settings.cam2).filter(|_| !self.cam_off[1]));
        studio.set_screen(share);

        if self.room_open {
            if self.settings.room_id.is_empty() {
                self.settings.room_id = new_room_id();
            }
            let host = some(&self.settings.names[0]).unwrap_or("Host").to_string();
            studio.open_room(&self.settings.signal_url, &self.settings.room_id, &host);
        } else if studio.guest.is_some() {
            studio.close_room();
        }
        let phase = studio.guest.as_ref().map(|g| g.state().phase).unwrap_or_default();
        if phase == GuestPhase::Connected && self.guest_phase != GuestPhase::Connected {
            // The guest just arrived: put them on screen.
            if matches!(self.settings.layout, StageLayout::Solo(_)) {
                self.settings.layout = StageLayout::Grid;
            }
        }
        self.guest_phase = phase;

        let s = &self.settings;
        let (cam_off, muted) = (self.cam_off, self.muted);
        let guest_on = phase == GuestPhase::Connected && !self.guest_hidden;
        studio.hub.update_scene(|sc| {
            sc.present[0] = !s.cam1.is_empty() && !cam_off[0];
            sc.present[1] = !s.cam2.is_empty() && !cam_off[1];
            sc.present[SourceId::Screen.index()] = share.is_some();
            sc.present[SourceId::Guest.index()] = guest_on;
            sc.names = names;
            sc.show_names = s.show_names;
            sc.layout = s.layout;
        });
        let g = &studio.hub.gains;
        let gain = |i: usize, v: f32| if muted[i] { 0.0 } else { v };
        g.set(Channel::Mic1, gain(0, s.mic_gain));
        g.set(Channel::Mic2, gain(1, s.mic2_gain));
        g.set(Channel::Desktop, gain(2, s.desktop_gain));
        g.set(Channel::Guest, gain(3, s.guest_gain));

        // Audio devices: reopen when the choice changes (in the background; it can be slow).
        if let Some((opts, result)) = Task::poll(&mut self.audio_task) {
            match result {
                Ok(engine) => {
                    studio.audio = Some(engine);
                    self.audio_error = None;
                }
                Err(e) => self.audio_error = Some((opts, format!("{e:#}"))),
            }
        }
        let want = StudioAudioOptions { mic1: s.mic.clone(), mic2: s.mic2.clone(), desktop: s.desktop.clone() };
        let current = studio.audio.as_ref().is_some_and(|a| a.options == want);
        let failed = self.audio_error.as_ref().is_some_and(|(o, _)| *o == want);
        if !current && !failed && self.audio_task.is_none() {
            studio.audio = None; // release the devices before reopening
            let hub = studio.hub.clone();
            self.audio_task = Some(Task::spawn(&self.rt, ctx, async move {
                let o = want.clone();
                let r = tokio::task::spawn_blocking(move || StudioAudio::start(o, hub))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|r| r);
                (want, r)
            }));
        }
        if let Some(a) = &studio.audio {
            for src in &a.sources {
                let peak = f32::from_bits(src.level.swap(0, Ordering::Relaxed));
                let l = self.levels.entry(src.role).or_insert(0.0);
                *l = peak.max(*l * 0.8);
            }
        }
    }
}
