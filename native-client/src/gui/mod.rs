//! The desktop app: a login screen and the podcast studio.
//!
//! The studio ([`studio_view`]) shows the program picture live (refreshed ~15 times a second,
//! which is plenty to frame a shot and costs little), the sources, the layouts and the
//! on/off controls, and goes live or records with one click. Keys, quality, devices and
//! servers live in its Settings window.

mod background;
mod helpers;
mod prelude;
mod screens;
mod show;
mod studio_sync;
mod tasks;
pub(crate) mod theme;
mod widgets;

use prelude::*;

pub(crate) const MAX_DESTINATIONS: usize = 5;

#[derive(PartialEq)]
pub(crate) enum Screen {
    Login,
    Studio,
}

pub(crate) struct Env {
    ffmpeg: PathBuf,
    cameras: Vec<String>,
    mics: Vec<DeviceEntry>,
    speakers: Vec<DeviceEntry>,
    /// Screens that can be shared.
    displays: Vec<Display>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Run {
    Stream,
    Recording,
}

pub struct App {
    rt: tokio::runtime::Runtime,
    settings: Settings,
    creds: Option<Credentials>,
    screen: Screen,
    direct_mode: bool,

    email: String,
    password: String,
    login_task: Option<Task<Result<Credentials>>>,
    login_error: Option<String>,
    editing_server: bool,

    env_task: Option<Task<Result<Env>>>,
    env: Option<Env>,
    env_error: Option<String>,

    studio: Option<Studio>,
    audio_task: Option<Task<(StudioAudioOptions, Result<StudioAudio>)>>,
    audio_error: Option<(StudioAudioOptions, String)>,
    levels: HashMap<&'static str, f32>,

    encoder_task: Option<Task<Result<PipelineKind>>>,
    encoder_for: Option<(Canvas, Quality)>,
    encoder: Option<PipelineKind>,
    encoder_error: Option<String>,

    start_task: Option<Task<Result<(Output, Option<Credentials>)>>>,
    pending_record: Option<PathBuf>,
    live: Option<(LiveHandle, Run, Option<PathBuf>)>,
    outcome: Option<(bool, String)>,
    last_file: Option<PathBuf>,
    show_key: [bool; MAX_DESTINATIONS],

    room_open: bool,
    guest_phase: GuestPhase,
    copied_at: Option<Instant>,
    /// Cameras switched off from the control bar (the device choice is kept).
    cam_off: [bool; 2],
    /// Sharing this screen (an index into the environment's displays).
    sharing: Option<usize>,
    /// The layout to go back to when sharing stops.
    layout_before_share: Option<StageLayout>,
    /// Muted from the control bar: mic 1, mic 2, computer sound, guest.
    muted: [bool; 4],
    /// The guest is connected but taken off stage.
    guest_hidden: bool,
    /// Which screen "Share" shares (an index into the environment's displays).
    share_display: usize,

    settings_open: bool,
    settings_tab: SettingsTab,
    /// Why the settings opened by themselves (e.g. "add a stream key first").
    settings_note: Option<String>,

    /// Small live pictures of each source for the rail, and when they were made.
    thumbs: [Option<egui::TextureHandle>; studio::SOURCES],
    thumbs_at: Option<Instant>,

    preview: Option<egui::TextureHandle>,
    preview_seq: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let rt =
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
        let settings = Settings::load();
        let creds = Credentials::load();
        let direct_mode = creds.is_none() && settings.direct_mode;
        let screen = if creds.is_some() || direct_mode { Screen::Studio } else { Screen::Login };
        Self {
            rt,
            email: creds.as_ref().map(|c| c.email.clone()).unwrap_or_default(),
            settings,
            creds,
            screen,
            direct_mode,
            password: String::new(),
            login_task: None,
            login_error: None,
            editing_server: false,
            env_task: None,
            env: None,
            env_error: None,
            studio: None,
            audio_task: None,
            audio_error: None,
            levels: HashMap::new(),
            encoder_task: None,
            encoder_for: None,
            encoder: None,
            encoder_error: None,
            start_task: None,
            pending_record: None,
            live: None,
            outcome: None,
            last_file: None,
            show_key: [false; MAX_DESTINATIONS],
            room_open: false,
            guest_phase: GuestPhase::Opening,
            copied_at: None,
            cam_off: [false; 2],
            sharing: None,
            layout_before_share: None,
            muted: [false; 4],
            guest_hidden: false,
            share_display: 0,
            settings_open: false,
            settings_tab: SettingsTab::default(),
            settings_note: None,
            thumbs: Default::default(),
            thumbs_at: None,
            preview: None,
            preview_seq: 0,
        }
    }

    fn quality(&self) -> Quality {
        Quality::parse(&self.settings.quality).unwrap_or(Quality::P720_30)
    }

    fn running(&self) -> Option<Run> {
        if self.start_task.is_some() {
            return Some(Run::Stream);
        }
        self.live.as_ref().filter(|(l, ..)| !l.is_finished()).map(|(_, r, _)| *r)
    }

    fn name_of(&self, id: SourceId) -> String {
        let typed = self.settings.names.get(id.index()).and_then(|n| some(n)).map(str::to_string);
        let guest = || self.studio.as_ref()?.guest.as_ref()?.state().name;
        match id {
            SourceId::Guest => typed.or_else(guest).unwrap_or_else(|| "Guest".into()),
            _ => typed.unwrap_or_else(|| id.label().into()),
        }
    }

    // ---------------------------------------------------------------- background work

    // ---------------------------------------------------------------- login screen

    // ---------------------------------------------------------------- studio screen
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_tasks(&ctx);
        let fill = if self.screen == Screen::Studio { theme::S_BG } else { theme::BG };
        egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(fill)).show(ui, |ui| match self.screen {
            Screen::Login => self.login_screen(ui),
            Screen::Studio => self.studio_screen(ui),
        });

        // The preview refreshes ~15 times a second; otherwise repaint only when needed.
        if self.screen == Screen::Studio && self.studio.is_some() {
            ctx.request_repaint_after(Duration::from_millis(66));
        } else if self.login_task.is_some() || self.env_task.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.settings.save();
        if let Some((live, ..)) = self.live.take() {
            // Closing the window mid-show ends it cleanly (server told, recording finalised).
            live.stop();
            let _ = self.rt.block_on(tokio::time::timeout(Duration::from_secs(4), live.wait()));
        }
        self.studio = None;
    }
}
