//! The studio's shared state: the newest frame of each source, the scene, the volumes and the
//! taps the stream and the guest call attach to.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::compositor::{ProgramTap, Scene};
use super::mixer::{Channel, Gains};

/// An RGBA picture. Sources and the program are all this, shared behind `Arc`.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The newest frame from one source.
pub type Slot = Mutex<Option<Arc<Frame>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceId {
    Cam1,
    Cam2,
    Guest,
    /// A shared screen. Drawn whole (letterboxed), never cropped.
    Screen,
}

/// How many sources there are: the size of per-source arrays.
pub const SOURCES: usize = 4;

impl SourceId {
    pub const ALL: [SourceId; SOURCES] = [SourceId::Cam1, SourceId::Cam2, SourceId::Guest, SourceId::Screen];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cam1 => "Camera 1",
            Self::Cam2 => "Camera 2",
            Self::Guest => "Guest",
            Self::Screen => "Screen",
        }
    }
}

/// A program frame and its position on the output timeline (one step per frame interval).
pub type ProgramFrame = (u64, Arc<Frame>);

#[derive(Default)]
pub struct VideoTaps {
    pub(crate) program: Mutex<Option<ProgramTap>>,
    pub(crate) ret: Mutex<Option<mpsc::Sender<Arc<Frame>>>>,
    /// The newest program frame and a counter that changes with it, for the on-screen preview.
    pub(crate) preview: Mutex<(u64, Option<Arc<Frame>>)>,
}

#[derive(Default)]
pub struct AudioTaps {
    pub(crate) program: Mutex<Option<mpsc::UnboundedSender<Bytes>>>,
    pub(crate) ret: Mutex<Option<mpsc::UnboundedSender<Bytes>>>,
}

pub struct Hub {
    pub frames: [Slot; SOURCES],
    pub scene: Mutex<Scene>,
    pub gains: Gains,
    /// Where the guest's decoded audio goes (48 kHz interleaved stereo); replaced whenever
    /// the audio engine restarts.
    pub guest_audio: Mutex<Option<rtrb::Producer<f32>>>,
    pub(crate) audio_taps: AudioTaps,
    pub(crate) video_taps: VideoTaps,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    pub fn new() -> Arc<Self> {
        let hub = Self {
            frames: Default::default(),
            scene: Mutex::new(Scene::default()),
            gains: Gains::default(),
            guest_audio: Mutex::new(None),
            audio_taps: AudioTaps::default(),
            video_taps: VideoTaps::default(),
        };
        for ch in [Channel::Mic1, Channel::Mic2, Channel::Desktop, Channel::Guest] {
            hub.gains.set(ch, 1.0);
        }
        Arc::new(hub)
    }

    pub fn frame(&self, id: SourceId) -> Option<Arc<Frame>> {
        lock(&self.frames[id.index()]).clone()
    }

    pub fn set_frame(&self, id: SourceId, frame: Option<Arc<Frame>>) -> Option<Arc<Frame>> {
        std::mem::replace(&mut *lock(&self.frames[id.index()]), frame)
    }

    pub fn scene(&self) -> Scene {
        lock(&self.scene).clone()
    }

    pub fn update_scene(&self, f: impl FnOnce(&mut Scene)) {
        f(&mut lock(&self.scene));
    }

    /// The newest program picture and a counter that changes whenever it does.
    pub fn preview(&self) -> (u64, Option<Arc<Frame>>) {
        lock(&self.video_taps.preview).clone()
    }

    /// Program video for the encoder: one item per frame interval, counted from 0.
    pub fn attach_program_video(&self, depth: usize) -> mpsc::Receiver<ProgramFrame> {
        let (tx, rx) = mpsc::channel(depth);
        *lock(&self.video_taps.program) = Some(ProgramTap { tx, next_seq: 0 });
        rx
    }

    /// Program audio (48 kHz stereo f32le) from the next mixer tick on.
    pub fn attach_program_audio(&self) -> mpsc::UnboundedReceiver<Bytes> {
        let (tx, rx) = mpsc::unbounded_channel();
        *lock(&self.audio_taps.program) = Some(tx);
        rx
    }

    pub fn detach_program(&self) {
        *lock(&self.video_taps.program) = None;
        *lock(&self.audio_taps.program) = None;
    }

    /// What the guest sees and hears: the local cameras, the shared screen and the
    /// microphones, never themselves.
    pub(crate) fn attach_return(&self) -> (mpsc::Receiver<Arc<Frame>>, mpsc::UnboundedReceiver<Bytes>) {
        let (vtx, vrx) = mpsc::channel(4);
        let (atx, arx) = mpsc::unbounded_channel();
        *lock(&self.video_taps.ret) = Some(vtx);
        *lock(&self.audio_taps.ret) = Some(atx);
        (vrx, arx)
    }

    pub(crate) fn detach_return(&self) {
        *lock(&self.video_taps.ret) = None;
        *lock(&self.audio_taps.ret) = None;
    }
}

/// Output picture size and rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}
