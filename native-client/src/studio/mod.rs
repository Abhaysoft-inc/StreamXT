//! The podcast studio: up to two local cameras, a shared screen and one remote guest, laid out into one
//! program picture, with a mix of every microphone.
//!
//! ```text
//!  camera 1 ─ ffmpeg (dshow) ─┐
//!  camera 2 ─ ffmpeg (dshow) ─┤
//!  screen ─ ffmpeg (ddagrab) ─┼─► compositor ─► program frames ─► encoder ─► live / recording
//!  guest ─ WebRTC ─ ffmpeg ───┘        └──────► return frames ─► x264 ─► WebRTC ─► guest
//! ```
//!
//! Everything long-lived sits in the [`Hub`]: the newest frame of each source, the scene, the
//! volumes, and the taps that the stream and the guest call attach to. Cameras, the

pub mod compositor;
pub mod guest;
mod hub;
pub mod mixer;
pub mod sources;

use std::path::PathBuf;
use std::sync::Arc;

pub use compositor::{Compositor, Layout, Scene};
pub use guest::{GuestPhase, GuestRoom, GuestState};
pub(crate) use hub::lock;
pub use hub::{AudioTaps, Canvas, Frame, Hub, ProgramFrame, SOURCES, Slot, SourceId, VideoTaps};
pub use mixer::{Channel, Gains, StudioAudio, StudioAudioOptions};
pub use sources::{CameraFeed, ScreenFeed, list_cameras};

/// The studio as the app drives it: which cameras run, the compositor, the guest room.
/// Audio opens devices (slow), so the app starts [`StudioAudio`] itself in the background.
pub struct Studio {
    pub hub: Arc<Hub>,
    ffmpeg: PathBuf,
    rt: tokio::runtime::Handle,
    cams: [Option<CameraFeed>; 2],
    screen: Option<ScreenFeed>,
    compositor: Option<Compositor>,
    pub audio: Option<StudioAudio>,
    pub guest: Option<GuestRoom>,
}

impl Studio {
    pub fn new(ffmpeg: PathBuf, canvas: Canvas, rt: tokio::runtime::Handle) -> Self {
        let hub = Hub::new();
        let compositor = Compositor::start(hub.clone(), canvas);
        Self {
            hub,
            ffmpeg,
            rt,
            cams: [None, None],
            screen: None,
            compositor: Some(compositor),
            audio: None,
            guest: None,
        }
    }

    pub fn canvas(&self) -> Option<Canvas> {
        self.compositor.as_ref().map(|c| c.canvas)
    }

    pub fn set_canvas(&mut self, canvas: Canvas) {
        if self.canvas() == Some(canvas) {
            return;
        }
        self.compositor = None; // joins the old thread before the new one starts
        self.compositor = Some(Compositor::start(self.hub.clone(), canvas));
        // The screen is captured at canvas size: restart it at the new one.
        if let Some(display) = self.screen.take().map(|s| s.display) {
            self.set_screen(Some(display));
        }
    }

    /// Shares `display`, or stops sharing for `None`.
    pub fn set_screen(&mut self, display: Option<crate::platform::display::Display>) {
        if self.screen.as_ref().map(|s| s.display) == display {
            return;
        }
        self.screen = None;
        self.hub.set_frame(SourceId::Screen, None);
        if let (Some(d), Some(c)) = (display, self.canvas()) {
            self.screen = Some(ScreenFeed::start(&self.ffmpeg, d, (c.width, c.height), self.hub.clone(), &self.rt));
        }
    }

    pub fn screen(&self) -> Option<&ScreenFeed> {
        self.screen.as_ref()
    }

    /// Runs camera `slot` (0 or 1) from `device`, or stops it for `None`.
    pub fn set_camera(&mut self, slot: usize, device: Option<&str>) {
        let id = if slot == 0 { SourceId::Cam1 } else { SourceId::Cam2 };
        let current = self.cams[slot].as_ref().map(|c| c.device.as_str());
        if current == device {
            return;
        }
        self.cams[slot] = None;
        self.hub.set_frame(id, None);
        if let Some(dev) = device {
            self.cams[slot] = Some(CameraFeed::start(&self.ffmpeg, dev, self.hub.clone(), id, &self.rt));
        }
    }

    pub fn camera(&self, slot: usize) -> Option<&CameraFeed> {
        self.cams[slot].as_ref()
    }

    pub fn open_room(&mut self, signal_url: &str, room_id: &str, host_name: &str) {
        if self.guest.as_ref().is_some_and(|g| g.room_id == room_id && g.signal_url == signal_url) {
            return;
        }
        self.guest = None;
        self.guest = Some(GuestRoom::start(
            self.ffmpeg.clone(),
            signal_url.to_string(),
            room_id.to_string(),
            host_name.to_string(),
            self.hub.clone(),
            &self.rt,
        ));
    }

    pub fn close_room(&mut self) {
        self.guest = None;
        self.hub.set_frame(SourceId::Guest, None);
    }

    pub fn ffmpeg(&self) -> &PathBuf {
        &self.ffmpeg
    }
}
