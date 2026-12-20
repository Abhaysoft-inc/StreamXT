//! Collecting the results of background work (login, FFmpeg lookup, audio start, live status).

use crate::gui::prelude::*;

impl App {
    pub(crate) fn poll_tasks(&mut self, ctx: &egui::Context) {
        if let Some(result) = Task::poll(&mut self.login_task) {
            match result {
                Ok(creds) => {
                    let _ = creds.save();
                    self.settings.api_url = creds.api_url.clone();
                    self.creds = Some(creds);
                    self.password.clear();
                    self.login_error = None;
                    self.direct_mode = false;
                    self.settings.direct_mode = false;
                    self.screen = Screen::Studio;
                }
                Err(e) => self.login_error = Some(format!("{e:#}")),
            }
        }
        if self.screen != Screen::Studio {
            return;
        }

        if self.env.is_none() && self.env_task.is_none() && self.env_error.is_none() {
            self.env_task = Some(Task::spawn(&self.rt, ctx, async {
                let ff = ffmpeg::locate(None)?;
                let (cameras, devices, displays) = tokio::join!(
                    studio::list_cameras(&ff),
                    tokio::task::spawn_blocking(audio::list_devices),
                    display::list_displays(&ff)
                );
                let (mics, speakers) = devices?;
                Ok(Env { ffmpeg: ff, cameras, mics, speakers, displays })
            }));
        }
        if let Some(result) = Task::poll(&mut self.env_task) {
            match result {
                Ok(env) => {
                    // A camera that is gone (unplugged since last time) is switched off.
                    for cam in [&mut self.settings.cam1, &mut self.settings.cam2] {
                        if !cam.is_empty() && !env.cameras.contains(cam) {
                            cam.clear();
                        }
                    }
                    // First time in the studio: start with the first camera on.
                    if !self.settings.studio_seen {
                        self.settings.studio_seen = true;
                        if let Some(c) = env.cameras.first() {
                            self.settings.cam1 = c.clone();
                        }
                    }
                    self.studio =
                        Some(Studio::new(env.ffmpeg.clone(), canvas_for(self.quality()), self.rt.handle().clone()));
                    self.env = Some(env);
                }
                Err(e) => self.env_error = Some(format!("{e:#}")),
            }
        }

        // (Re)pick the encoder when the output size changes. Cached after the first run.
        if let Some(env) = &self.env {
            let want = (canvas_for(self.quality()), self.quality());
            if self.encoder_for != Some(want) && self.encoder_task.is_none() && self.running().is_none() {
                self.encoder_for = Some(want);
                self.encoder = None;
                self.encoder_error = None;
                let ff = env.ffmpeg.clone();
                self.encoder_task = Some(Task::spawn(&self.rt, ctx, async move {
                    probe::select_encoder(&ff, want.0.width, want.0.height, want.1, false, |_, _| {}).await
                }));
            }
        }
        if let Some(result) = Task::poll(&mut self.encoder_task) {
            match result {
                Ok(kind) => self.encoder = Some(kind),
                Err(e) => self.encoder_error = Some(format!("{e:#}")),
            }
        }

        if let Some(result) = Task::poll(&mut self.start_task) {
            match result {
                Ok((output, creds)) => {
                    if let Some(c) = creds {
                        self.creds = Some(c);
                    }
                    let record = self.pending_record.take();
                    self.begin(output, record, Run::Stream);
                }
                Err(e) => self.outcome = Some((false, format!("{e:#}"))),
            }
        }

        if let Some((live, run, file)) = &self.live
            && live.is_finished()
        {
            let s = live.status();
            let took = log::clock(s.uptime().as_secs());
            self.last_file = file.clone().filter(|f| f.exists());
            self.outcome = Some(match (s.phase, run) {
                (Phase::Failed, _) => (false, s.message.unwrap_or_else(|| "The stream stopped".into())),
                (_, Run::Recording) => (true, format!("Recorded {took}")),
                _ => (true, format!("Show ended after {took}")),
            });
            self.live = None;
        }

        self.sync_studio(ctx);
    }
}
