//! One live stream (or recording) from start to stop. The GUI and the CLI both drive this.
//!
//! ```text
//!  screen:  WASAPI mic + loopback ──► mixer ──► ffmpeg stdin (f32 PCM)
//!           Desktop Duplication ──► GPU scale ──► HW encoder ─┐
//!  studio:  compositor frames ──► ffmpeg stdin (RGBA)          │
//!           studio mix ──► named pipe (f32 PCM) ──► encoder ───┤
//!                                     ffmpeg stdout (FLV) ─────┴► tag parser ──► send queue ──► WebSocket
//! ```

mod run;
mod studio_feed;
mod uplink;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::activity;
use crate::audio::AudioOptions;
use crate::broadcast::encoder::VideoPlan;
use crate::broadcast::transport::QueueStats;
use crate::platform::ffmpeg::Progress;

#[derive(Clone, Debug)]
pub enum Output {
    /// Through a StreamXT ingest server, which fans out to every destination.
    Ingest { url: String, ticket: String },
    /// Straight from this PC to one RTMP server.
    Rtmp(String),
    /// Local recording (useful to check quality without going live).
    File(PathBuf),
}

/// What gets encoded.
#[derive(Clone)]
pub enum Source {
    /// A screen, with the client capturing microphone and desktop sound itself.
    Screen { plan: VideoPlan, audio: AudioOptions },
    /// The podcast studio's program picture and mix.
    Studio { plan: VideoPlan, hub: Arc<crate::studio::Hub> },
}

impl Source {
    pub fn plan(&self) -> &VideoPlan {
        match self {
            Source::Screen { plan, .. } | Source::Studio { plan, .. } => plan,
        }
    }
}

#[derive(Clone)]
pub struct LiveOptions {
    pub ffmpeg: PathBuf,
    pub source: Source,
    pub output: Output,
    /// Also save the same encode to this .mp4 (no second encode).
    pub record: Option<PathBuf>,
    pub max_latency: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Starting,
    Connecting,
    Live,
    Reconnecting,
    Stopping,
    Ended,
    Failed,
}

impl Phase {
    pub fn is_active(self) -> bool {
        !matches!(self, Phase::Ended | Phase::Failed)
    }
}

#[derive(Clone, Debug)]
pub struct AudioMeter {
    pub role: &'static str,
    pub device: String,
    pub level: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LiveStatus {
    pub phase: Phase,
    pub live_since: Option<Instant>,
    pub encoder: Progress,
    pub queue: QueueStats,
    pub send_kbps: f32,
    pub sent_bytes: u64,
    pub server_fps: u32,
    pub server_kbps: u32,
    pub reconnects: u32,
    pub audio: Vec<AudioMeter>,
    pub message: Option<String>,
}

impl LiveStatus {
    pub fn uptime(&self) -> Duration {
        self.live_since.map(|t| t.elapsed()).unwrap_or_default()
    }
}

pub struct LiveHandle {
    status: Arc<Mutex<LiveStatus>>,
    stop_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl LiveHandle {
    pub fn status(&self) -> LiveStatus {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }

    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    pub async fn wait(self) {
        let _ = self.task.await;
    }
}

/// Starts streaming on the current tokio runtime.
pub fn start(opts: LiveOptions, rt: &tokio::runtime::Handle) -> LiveHandle {
    let status = Arc::new(Mutex::new(LiveStatus::default()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let st = status.clone();
    let task = rt.spawn(async move {
        let result = run::run(opts, st.clone(), stop_rx).await;
        let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(()) => {
                s.phase = Phase::Ended;
            }
            Err(e) => {
                s.phase = Phase::Failed;
                s.message = Some(format!("{e:#}"));
                activity::warn(format!("{e:#}"));
            }
        }
    });
    LiveHandle { status, stop_tx, task }
}

pub(super) fn set<F: FnOnce(&mut LiveStatus)>(status: &Arc<Mutex<LiveStatus>>, f: F) {
    f(&mut status.lock().unwrap_or_else(|e| e.into_inner()));
}
