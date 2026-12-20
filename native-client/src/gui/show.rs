//! Starting and ending a show: going live, recording only, and where recordings go.

use crate::gui::prelude::*;

impl App {
    pub(crate) fn recording_path(&self) -> Option<PathBuf> {
        let dir = dirs::video_dir().or_else(dirs::home_dir)?.join("StreamXT");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir.join(format!("StreamXT {}.mp4", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"))))
    }

    pub(crate) fn go_live(&mut self, ctx: &egui::Context) {
        self.outcome = None;
        let _ = self.settings.save();
        self.pending_record = if self.settings.record_copy { self.recording_path() } else { None };
        let dests: Vec<SavedDestination> =
            self.settings.destinations.iter().filter(|d| !d.key.trim().is_empty()).cloned().collect();
        let quality = self.quality();
        if self.direct_mode {
            let d = &dests[0];
            let url = match d.kind.as_str() {
                "youtube" => format!("rtmp://a.rtmp.youtube.com/live2/{}", d.key.trim()),
                _ => format!("{}/{}", d.server.trim().trim_end_matches('/'), d.key.trim()),
            };
            self.start_task = Some(Task::spawn(&self.rt, ctx, async move { Ok((Output::Rtmp(url), None)) }));
            return;
        }
        let Some(mut creds) = self.creds.clone() else { return };
        let title = some(&self.settings.title).map(str::to_string);
        let targets: Vec<Target> = dests
            .iter()
            .map(|d| Target {
                destination: d.kind.clone(),
                stream_key: d.key.trim().to_string(),
                rtmp_url: (d.kind == "custom_rtmp").then(|| d.server.trim().trim_end_matches('/').to_string()),
            })
            .collect();
        self.start_task = Some(Task::spawn(&self.rt, ctx, async move {
            let s = api::create_session(&mut creds, &targets, quality, title.as_deref()).await?;
            log::log(format!("Session ready: {} destination(s)", s.target_count));
            Ok((Output::Ingest { url: s.ingest_url, ticket: s.ticket }, Some(creds)))
        }));
    }

    pub(crate) fn record_only(&mut self) {
        self.outcome = None;
        let _ = self.settings.save();
        match self.recording_path() {
            Some(path) => self.begin(Output::File(path), None, Run::Recording),
            None => self.outcome = Some((false, "Could not create the Videos\\StreamXT folder".into())),
        }
    }

    pub(crate) fn begin(&mut self, output: Output, record: Option<PathBuf>, run: Run) {
        let (Some(studio), Some(kind)) = (&self.studio, self.encoder) else { return };
        let Some(canvas) = studio.canvas() else { return };
        let display = Display { index: 0, width: canvas.width, height: canvas.height };
        let file = match &output {
            Output::File(p) => Some(p.clone()),
            _ => record.clone(),
        };
        let opts = LiveOptions {
            ffmpeg: studio.ffmpeg().clone(),
            source: Source::Studio {
                plan: VideoPlan::new(kind, display, self.quality(), None),
                hub: studio.hub.clone(),
            },
            output,
            record,
            max_latency: Duration::from_millis(self.settings.max_latency_ms as u64),
        };
        self.live = Some((session::start(opts, self.rt.handle()), run, file));
    }
}
