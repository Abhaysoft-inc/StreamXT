//! The signalling side: joining the StreamXT room as the host and reacting to the guest's messages.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;

use crate::activity;
use crate::backend::socketio::{self, Incoming};
use crate::studio::{Hub, SourceId, lock};

use super::call::Call;
/// Size the guest's video is decoded to (cover-cropped to 16:9).
use super::{GuestPhase, GuestState, update};

pub(super) async fn run(
    ff: PathBuf,
    signal_url: String,
    room_id: String,
    host_name: String,
    hub: Arc<Hub>,
    state: Arc<Mutex<GuestState>>,
    rt: tokio::runtime::Handle,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        update(&state, |s| s.phase = GuestPhase::Opening);
        let err = room_session(&ff, &signal_url, &room_id, &host_name, &hub, &state, &rt).await;
        let msg = format!("{:#}", err.err().unwrap_or_else(|| anyhow::anyhow!("room closed")));
        update(&state, |s| {
            *s = GuestState { message: Some(msg), ..Default::default() };
        });
        hub.update_scene(|sc| sc.present[SourceId::Guest.index()] = false);
        hub.set_frame(SourceId::Guest, None);
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(10));
    }
}

pub(super) enum CallEvent {
    State(String, RTCPeerConnectionState),
}

pub(super) async fn room_session(
    ff: &Path,
    signal_url: &str,
    room_id: &str,
    host_name: &str,
    hub: &Arc<Hub>,
    state: &Arc<Mutex<GuestState>>,
    rt: &tokio::runtime::Handle,
) -> Result<()> {
    let (tx, mut rx) = socketio::connect_ns(signal_url, "/p2p", json!({}))
        .await
        .with_context(|| format!("Cannot reach the StreamXT server at {signal_url}"))?;
    let name = if host_name.trim().is_empty() { "Host" } else { host_name.trim() };
    tx.emit(
        "p2p:join",
        Some(json!({
            "roomId": room_id, "role": "host", "name": name,
            "micEnabled": true, "videoEnabled": true, "screenSharing": false,
        })),
    )?;
    update(state, |s| {
        s.phase = GuestPhase::Waiting;
        s.message = None;
    });
    activity::log("Guest room open");

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<CallEvent>();
    let mut call: Option<Call> = None;
    let mut retries = 0u32;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Some(Incoming::Event(name, payload)) => match name.as_str() {
                    "p2p:room-peers" => {
                        let peers = payload.get("peers").and_then(Value::as_array).cloned().unwrap_or_default();
                        if let Some(p) = peers.iter().find(|p| role_of(p) == "guest") {
                            call = Some(Call::start(ff, hub, p, &tx, &ev_tx, state, rt).await?);
                            retries = 0;
                        }
                    }
                    "p2p:peer-joined" if role_of(&payload) == "guest" => {
                        drop(call.take());
                        call = Some(Call::start(ff, hub, &payload, &tx, &ev_tx, state, rt).await?);
                        retries = 0;
                        activity::log(format!("{} joined", peer_name(&payload)));
                    }
                    "p2p:peer-state" => {
                        if call.as_ref().is_some_and(|c| Some(c.peer_id.as_str()) == payload.get("peerId").and_then(Value::as_str)) {
                            apply_peer_info(state, &payload);
                            if payload.get("videoEnabled").and_then(Value::as_bool) == Some(false) {
                                hub.set_frame(SourceId::Guest, None);
                            }
                        }
                    }
                    "p2p:answer" => {
                        if let Some(c) = call.as_mut().filter(|c| Some(c.peer_id.as_str()) == payload.get("from").and_then(Value::as_str)) {
                            c.set_answer(payload.get("sdp").cloned().unwrap_or(Value::Null)).await?;
                        }
                    }
                    "p2p:ice-candidate" => {
                        if let Some(c) = call.as_mut().filter(|c| Some(c.peer_id.as_str()) == payload.get("from").and_then(Value::as_str)) {
                            c.add_candidate(payload.get("candidate").cloned().unwrap_or(Value::Null)).await;
                        }
                    }
                    "p2p:peer-left" => {
                        if call.as_ref().is_some_and(|c| Some(c.peer_id.as_str()) == payload.get("peerId").and_then(Value::as_str)) {
                            let who = lock(state).name.clone().unwrap_or_else(|| "The guest".into());
                            drop(call.take());
                            update(state, |s| *s = GuestState { phase: GuestPhase::Waiting, ..Default::default() });
                            activity::log(format!("{who} left"));
                        }
                    }
                    "p2p:error" => {
                        let msg = payload.get("message").and_then(Value::as_str).unwrap_or("room error").to_string();
                        update(state, |s| s.message = Some(msg));
                    }
                    _ => {}
                },
                Some(Incoming::Closed(reason)) => bail!("Lost the connection to the StreamXT server ({reason})"),
                None => bail!("Lost the connection to the StreamXT server"),
            },
            Some(CallEvent::State(peer, st)) = ev_rx.recv() => {
                let Some(c) = call.as_mut().filter(|c| c.peer_id == peer) else { continue };
                if !matches!(st, RTCPeerConnectionState::Connected | RTCPeerConnectionState::New) {
                    activity::log(format!("Guest connection: {st}"));
                }
                match st {
                    RTCPeerConnectionState::Connected => {
                        if let Err(e) = c.start_return() {
                            activity::warn(format!("Could not send the show to the guest: {e:#}"));
                        }
                        update(state, |s| s.phase = GuestPhase::Connected);
                        hub.update_scene(|sc| sc.present[SourceId::Guest.index()] = true);
                        activity::log(format!("Guest connected: {}", lock(state).name.clone().unwrap_or_default()));
                    }
                    RTCPeerConnectionState::Disconnected => update(state, |s| s.phase = GuestPhase::Joining),
                    RTCPeerConnectionState::Failed => {
                        // Usually a strict NAT. Try once or twice more before telling the host.
                        let info = c.info.clone();
                        drop(call.take());
                        hub.update_scene(|sc| sc.present[SourceId::Guest.index()] = false);
                        if retries < 2 {
                            retries += 1;
                            call = Some(Call::start(ff, hub, &info, &tx, &ev_tx, state, rt).await?);
                        } else {
                            update(state, |s| {
                                s.phase = GuestPhase::Waiting;
                                s.message = Some("Could not connect to the guest's network. Ask them to rejoin, or try another network.".into());
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(super) fn role_of(peer: &Value) -> &str {
    peer.get("role").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn peer_name(peer: &Value) -> String {
    peer.get("name").and_then(Value::as_str).unwrap_or("Guest").to_string()
}

pub(super) fn apply_peer_info(state: &Mutex<GuestState>, peer: &Value) {
    update(state, |s| {
        if let Some(n) = peer.get("name").and_then(Value::as_str) {
            s.name = Some(n.to_string());
        }
        if let Some(v) = peer.get("micEnabled").and_then(Value::as_bool) {
            s.mic_on = v;
        }
        if let Some(v) = peer.get("videoEnabled").and_then(Value::as_bool) {
            s.cam_on = v;
        }
    });
}
