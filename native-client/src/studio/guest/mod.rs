//! The remote guest, over WebRTC. The app joins the StreamXT signalling room as the host,
//! exactly like the web studio does, so the existing guest page (`/guest/<room>`) works
//! unchanged: the guest opens the link in any browser, no install.
//!
//! ```text
//!  guest browser ══ WebRTC ══► RTP ─► ffmpeg (H.264 / Opus decode) ─► guest tile + mixer
//!  local cameras ─► return picture ─► ffmpeg x264 ─► RTP ═╗
//!  local mics (mix-minus) ─────────► ffmpeg Opus ─► RTP ══╩═ WebRTC ══► guest browser
//! ```
//!
//! Decoding and encoding run in FFmpeg child processes fed over loopback UDP, the same proven
//! path the server's compositor uses, so a codec problem can never take the studio down.

mod call;
mod media;
mod peer;
mod return_feed;
mod room;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::studio::{Hub, lock};

/// Size the guest's video is decoded to (cover-cropped to 16:9).

pub(super) const GUEST_W: u32 = 1280;
pub(super) const GUEST_H: u32 = 720;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GuestPhase {
    /// Connecting to the signalling server.
    #[default]
    Opening,
    /// The room is open; nobody has joined.
    Waiting,
    /// The guest is in the room; media is connecting.
    Joining,
    Connected,
}

#[derive(Clone, Debug, Default)]
pub struct GuestState {
    pub phase: GuestPhase,
    pub name: Option<String>,
    pub mic_on: bool,
    pub cam_on: bool,
    /// Something the host should know (server unreachable, room full, …).
    pub message: Option<String>,
}

pub struct GuestRoom {
    pub room_id: String,
    pub signal_url: String,
    state: Arc<Mutex<GuestState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for GuestRoom {
    fn drop(&mut self) {
        // Dropping the task drops the socket (the server sees the host leave) and the call.
        self.task.abort();
    }
}

impl GuestRoom {
    pub fn start(
        ff: PathBuf,
        signal_url: String,
        room_id: String,
        host_name: String,
        hub: Arc<Hub>,
        rt: &tokio::runtime::Handle,
    ) -> Self {
        let state = Arc::new(Mutex::new(GuestState::default()));
        let task =
            rt.spawn(room::run(ff, signal_url.clone(), room_id.clone(), host_name, hub, state.clone(), rt.clone()));
        Self { room_id, signal_url, state, task }
    }

    pub fn state(&self) -> GuestState {
        lock(&self.state).clone()
    }
}

pub(super) fn update(state: &Mutex<GuestState>, f: impl FnOnce(&mut GuestState)) {
    f(&mut lock(state));
}
