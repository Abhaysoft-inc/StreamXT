//! One WebRTC call with the guest: negotiation, tracks and teardown.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;

use crate::activity;
use crate::backend::socketio;
use crate::studio::{Hub, SourceId};

use super::media::receive;
use super::peer::{h264, new_peer_connection, opus};
use super::return_feed::ReturnFeed;
use super::room::{CallEvent, apply_peer_info};
/// Size the guest's video is decoded to (cover-cropped to 16:9).
use super::{GuestPhase, GuestState, update};

/// One WebRTC connection to the guest, plus its decoders and the return feed.
pub(super) struct Call {
    pub(super) peer_id: String,
    pub(super) info: Value,
    pub(super) pc: Arc<RTCPeerConnection>,
    pub(super) remote_set: bool,
    pub(super) pending: Vec<RTCIceCandidateInit>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) hub: Arc<Hub>,
    pub(super) rt: tokio::runtime::Handle,
    pub(super) ff: std::path::PathBuf,
    pub(super) tracks: (Arc<TrackLocalStaticRTP>, Arc<TrackLocalStaticRTP>),
    /// What the guest sees and hears. Started once the call is up, so nothing is
    /// encoded while the guest is still connecting.
    pub(super) ret: Option<ReturnFeed>,
}

impl Drop for Call {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.hub.update_scene(|sc| sc.present[SourceId::Guest.index()] = false);
        self.hub.set_frame(SourceId::Guest, None);
        let pc = self.pc.clone();
        self.rt.spawn(async move {
            let _ = pc.close().await;
        });
    }
}

impl Call {
    pub(super) async fn start(
        ff: &Path,
        hub: &Arc<Hub>,
        info: &Value,
        sig: &socketio::Sender,
        events: &mpsc::UnboundedSender<CallEvent>,
        state: &Arc<Mutex<GuestState>>,
        rt: &tokio::runtime::Handle,
    ) -> Result<Self> {
        let peer_id = info.get("peerId").and_then(Value::as_str).unwrap_or_default().to_string();
        update(state, |s| {
            s.phase = GuestPhase::Joining;
            s.message = None;
        });
        apply_peer_info(state, info);

        let pc = Arc::new(new_peer_connection().await?);
        let stop = Arc::new(AtomicBool::new(false));

        // Audio first so it gets mid 0 and the camera mid 1, as the guest page expects.
        let audio = Arc::new(TrackLocalStaticRTP::new(opus(), "audio".into(), "streamxt-host".into()));
        let video = Arc::new(TrackLocalStaticRTP::new(h264(), "video".into(), "streamxt-host".into()));
        for track in
            [audio.clone() as Arc<dyn webrtc::track::track_local::TrackLocal + Send + Sync>, video.clone() as _]
        {
            let sender = pc.add_track(track).await?;
            // Reading RTCP lets the NACK/PLI interceptors work.
            tokio::spawn(async move {
                let mut buf = vec![0u8; 1500];
                while sender.read(&mut buf).await.is_ok() {}
            });
        }

        // Candidates wait until the offer is out: the guest page ignores candidates from a
        // peer it has no connection for yet, and gathering starts before we can send it.
        let (cand_tx, mut cand_rx) = mpsc::unbounded_channel::<RTCIceCandidateInit>();
        pc.on_ice_candidate(Box::new(move |c| {
            if let Some(c) = c
                && let Ok(init) = c.to_json()
            {
                let _ = cand_tx.send(init);
            }
            Box::pin(async {})
        }));
        pc.on_ice_connection_state_change(Box::new(|s| {
            activity::log(format!("Guest network path: {s}"));
            Box::pin(async {})
        }));

        let (id, events) = (peer_id.clone(), events.clone());
        pc.on_peer_connection_state_change(Box::new(move |s| {
            let _ = events.send(CallEvent::State(id.clone(), s));
            Box::pin(async {})
        }));

        let (ff_t, hub_t, stop_t, weak) = (ff.to_path_buf(), hub.clone(), stop.clone(), Arc::downgrade(&pc));
        pc.on_track(Box::new(move |track, _, _| {
            let (ff, hub, stop, weak) = (ff_t.clone(), hub_t.clone(), stop_t.clone(), weak.clone());
            tokio::spawn(async move {
                if let Err(e) = receive(&ff, track, hub, stop, weak).await {
                    activity::warn(format!("Guest media: {e:#}"));
                }
            });
            Box::pin(async {})
        }));

        let offer = pc.create_offer(None).await?;
        pc.set_local_description(offer.clone()).await?;
        let offer = pc.local_description().await.unwrap_or(offer);
        sig.emit("p2p:offer", Some(json!({ "to": peer_id, "sdp": { "type": "offer", "sdp": offer.sdp } })))?;
        let (to, sig_ice) = (peer_id.clone(), sig.clone());
        tokio::spawn(async move {
            while let Some(c) = cand_rx.recv().await {
                let _ = sig_ice.emit("p2p:ice-candidate", Some(json!({ "to": to, "candidate": c })));
            }
        });

        Ok(Self {
            peer_id,
            info: info.clone(),
            pc,
            remote_set: false,
            pending: Vec::new(),
            stop,
            hub: hub.clone(),
            rt: rt.clone(),
            ff: ff.to_path_buf(),
            tracks: (audio, video),
            ret: None,
        })
    }

    pub(super) fn start_return(&mut self) -> Result<()> {
        if self.ret.is_none() {
            let (audio, video) = self.tracks.clone();
            self.ret = Some(ReturnFeed::start(&self.ff, self.hub.clone(), audio, video)?);
        }
        Ok(())
    }

    pub(super) async fn set_answer(&mut self, sdp: Value) -> Result<()> {
        let desc: RTCSessionDescription = serde_json::from_value(sdp).context("bad answer from the guest")?;
        self.pc.set_remote_description(desc).await?;
        self.remote_set = true;
        for c in self.pending.drain(..) {
            let _ = self.pc.add_ice_candidate(c).await;
        }
        Ok(())
    }

    pub(super) async fn add_candidate(&mut self, candidate: Value) {
        let Ok(init) = serde_json::from_value::<RTCIceCandidateInit>(candidate) else { return };
        if init.candidate.is_empty() {
            return; // end-of-candidates marker
        }
        if self.remote_set {
            let _ = self.pc.add_ice_candidate(init).await;
        } else {
            self.pending.push(init);
        }
    }
}
