use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use socketioxide::extract::{Data, SocketRef};
use socketioxide::SocketIo;
use tokio::sync::{mpsc, RwLock};
use tracing::warn;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P2PPeerInfo {
    pub peer_id: String,
    pub role: String,
    pub name: String,
    pub mic_enabled: bool,
    pub video_enabled: bool,
    pub screen_sharing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOption {
    pub id: String,
    pub label: String,
    pub votes: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPoll {
    pub id: String,
    pub question: String,
    pub options: Vec<PollOption>,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomChatMessage {
    pub id: String,
    pub author: String,
    pub role: String,
    pub text: String,
    pub time: String,
    pub source: &'static str,
}

#[derive(Clone, Debug)]
pub enum CompositorSignal {
    Offer { from: String, sdp: Value },
    IceCandidate { from: String, candidate: Value },
    PeerUpdated(P2PPeerInfo),
    PeerLeft {
        peer_id: String,
        #[allow(dead_code)]
        role: String,
    },
    StudioState(Value),
    PollUpdated(Option<RoomPoll>),
}

#[derive(Clone)]
struct CompositorEntry {
    peer_info: P2PPeerInfo,
    tx: mpsc::UnboundedSender<CompositorSignal>,
}

pub struct SignalingState {
    rooms: RwLock<HashMap<String, HashMap<String, P2PPeerInfo>>>,
    studio_states: RwLock<HashMap<String, Value>>,
    room_polls: RwLock<HashMap<String, RoomPoll>>,
    compositors: RwLock<HashMap<String, CompositorEntry>>,
    msg_seq: AtomicU64,
}

impl SignalingState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            rooms: RwLock::new(HashMap::new()),
            studio_states: RwLock::new(HashMap::new()),
            room_polls: RwLock::new(HashMap::new()),
            compositors: RwLock::new(HashMap::new()),
            msg_seq: AtomicU64::new(1),
        })
    }

    pub async fn active_room_count(&self) -> usize {
        self.rooms.read().await.len()
    }

    pub async fn set_studio_state(&self, room_id: &str, state: Value) {
        self.studio_states
            .write()
            .await
            .insert(room_id.to_string(), state.clone());
        if let Some(comp) = self.compositors.read().await.get(room_id) {
            let _ = comp.tx.send(CompositorSignal::StudioState(state));
        }
    }

    pub async fn get_studio_state(&self, room_id: &str) -> Option<Value> {
        self.studio_states.read().await.get(room_id).cloned()
    }

    pub async fn get_room_peers(&self, room_id: &str) -> Vec<P2PPeerInfo> {
        self.rooms
            .read()
            .await
            .get(room_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    pub async fn attach_compositor(
        &self,
        io: &SocketIo,
        room_id: &str,
        peer_info: P2PPeerInfo,
        tx: mpsc::UnboundedSender<CompositorSignal>,
    ) {
        {
            let mut comps = self.compositors.write().await;
            comps.insert(
                room_id.to_string(),
                CompositorEntry {
                    peer_info: peer_info.clone(),
                    tx,
                },
            );
        }

        {
            let mut rooms = self.rooms.write().await;
            let room = rooms.entry(room_id.to_string()).or_default();
            room.insert(peer_info.peer_id.clone(), peer_info.clone());
        }

        if let Some(p2p) = io.of("/p2p") {
            let _ = p2p
                .within(room_id.to_string())
                .emit("p2p:peer-joined", &peer_info)
                .await;
        }
    }

    pub async fn detach_compositor(&self, io: &SocketIo, room_id: &str, compositor_peer_id: &str) {
        self.compositors.write().await.remove(room_id);
        let mut removed = false;
        {
            let mut rooms = self.rooms.write().await;
            if let Some(room) = rooms.get_mut(room_id) {
                removed = room.remove(compositor_peer_id).is_some();
                if room.is_empty() {
                    rooms.remove(room_id);
                    self.studio_states.write().await.remove(room_id);
                    self.room_polls.write().await.remove(room_id);
                }
            }
        }
        if removed {
            if let Some(p2p) = io.of("/p2p") {
                let _ = p2p
                    .within(room_id.to_string())
                    .emit(
                        "p2p:peer-left",
                        &serde_json::json!({ "peerId": compositor_peer_id }),
                    )
                    .await;
            }
        }
    }

    pub async fn handle_socket_leave(&self, io: &SocketIo, sid: &str, room_id: &str) {
        let mut left_role = String::new();
        {
            let mut rooms = self.rooms.write().await;
            if let Some(room) = rooms.get_mut(room_id) {
                if let Some(peer) = room.remove(sid) {
                    left_role = peer.role;
                }
                // Check if only non-browser compositor remains or room is empty
                let has_browsers = room.values().any(|p| p.role != "compositor");
                if room.is_empty() {
                    rooms.remove(room_id);
                    self.studio_states.write().await.remove(room_id);
                    self.room_polls.write().await.remove(room_id);
                } else if !has_browsers {
                    // Clean up studio states only when everyone leaves, keep compositor informed
                }
            }
        }

        if !left_role.is_empty() {
            if let Some(comp) = self.compositors.read().await.get(room_id) {
                let _ = comp.tx.send(CompositorSignal::PeerLeft {
                    peer_id: sid.to_string(),
                    role: left_role,
                });
            }
        }

        if let Some(p2p) = io.of("/p2p") {
            let _ = p2p
                .within(room_id.to_string())
                .emit("p2p:peer-left", &serde_json::json!({ "peerId": sid }))
                .await;
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JoinPayload {
    room_id: Option<String>,
    role: Option<String>,
    name: Option<String>,
    mic_enabled: Option<bool>,
    video_enabled: Option<bool>,
    screen_sharing: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeerStatePatch {
    mic_enabled: Option<bool>,
    video_enabled: Option<bool>,
    screen_sharing: Option<bool>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct ChatSendPayload {
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PollVotePayload {
    option_id: Option<String>,
}

#[derive(Deserialize)]
struct OfferAnswerPayload {
    to: Option<String>,
    sdp: Option<Value>,
}

#[derive(Deserialize)]
struct IcePayload {
    to: Option<String>,
    candidate: Option<Value>,
}

#[derive(Clone)]
struct JoinedRoom(String);

pub fn register_p2p_namespace(io: &SocketIo, signaling: Arc<SignalingState>) {
    let io_root = io.clone();
    let sig_root = signaling.clone();

    io.ns("/p2p", move |s: SocketRef| {
        let sig = sig_root.clone();
        let io_h = io_root.clone();
        async move {
            s.join(s.id.to_string());

        {
            let sig = sig.clone();
            s.on(
                "p2p:join",
                async move |s: SocketRef, Data::<JoinPayload>(payload)| {
                    let room_id = payload.room_id.unwrap_or_default().trim().to_string();
                    if room_id.is_empty() || room_id.len() > 80 {
                        let _ = s.emit(
                            "p2p:error",
                            &serde_json::json!({ "message": "Invalid room ID" }),
                        );
                        return;
                    }

                    let role = match payload.role.as_deref() {
                        Some("host") => "host",
                        Some("compositor") => "compositor",
                        _ => "guest",
                    }
                    .to_string();

                    let raw_name = payload.name.unwrap_or_else(|| role.clone());
                    let name: String = raw_name.trim().chars().take(40).collect();

                    let sid = s.id.to_string();
                    let mut existing_peers = Vec::new();
                    let peer_info = P2PPeerInfo {
                        peer_id: sid.clone(),
                        role: role.clone(),
                        name: if name.is_empty() { role.clone() } else { name },
                        mic_enabled: payload.mic_enabled.unwrap_or(true),
                        video_enabled: payload.video_enabled.unwrap_or(true),
                        screen_sharing: payload.screen_sharing.unwrap_or(false),
                    };

                    {
                        let mut rooms = sig.rooms.write().await;
                        let room = rooms.entry(room_id.clone()).or_default();

                        if role == "guest" {
                            let existing_guests = room
                                .values()
                                .filter(|p| p.role == "guest" && p.peer_id != sid)
                                .count();
                            if existing_guests >= 1 {
                                let _ = s.emit(
                                    "p2p:error",
                                    &serde_json::json!({
                                        "message": "This P2P studio room already has an active guest."
                                    }),
                                );
                                return;
                            }
                        }

                        for p in room.values() {
                            if p.peer_id != sid {
                                existing_peers.push(p.clone());
                            }
                        }
                        room.insert(sid.clone(), peer_info.clone());
                    }

                    s.extensions.insert(JoinedRoom(room_id.clone()));
                    s.join(room_id.clone());

                    let _ = s.emit(
                        "p2p:room-peers",
                        &serde_json::json!({
                            "selfId": sid,
                            "peers": existing_peers,
                        }),
                    );

                    if role == "compositor" {
                        if let Some(saved_state) = sig.studio_states.read().await.get(&room_id) {
                            let _ = s.emit("p2p:studio-state", saved_state);
                        }
                    }

                    if let Some(saved_poll) = sig.room_polls.read().await.get(&room_id) {
                        let _ = s.emit("p2p:poll-update", saved_poll);
                    }

                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        let _ = comp.tx.send(CompositorSignal::PeerUpdated(peer_info.clone()));
                    }

                    if let Err(err) = s
                        .to(room_id.clone())
                        .emit("p2p:peer-joined", &peer_info)
                        .await
                    {
                        warn!("p2p:peer-joined emit warning: {:?}", err);
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            s.on(
                "p2p:peer-state",
                async move |s: SocketRef, Data::<PeerStatePatch>(patch)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    let sid = s.id.to_string();
                    let updated_peer = {
                        let mut rooms = sig.rooms.write().await;
                        let Some(room) = rooms.get_mut(&room_id) else {
                            return;
                        };
                        let Some(peer) = room.get_mut(&sid) else {
                            return;
                        };
                        if let Some(v) = patch.mic_enabled {
                            peer.mic_enabled = v;
                        }
                        if let Some(v) = patch.video_enabled {
                            peer.video_enabled = v;
                        }
                        if let Some(v) = patch.screen_sharing {
                            peer.screen_sharing = v;
                        }
                        if let Some(name) = patch.name {
                            let clean: String = name.trim().chars().take(40).collect();
                            if !clean.is_empty() {
                                peer.name = clean;
                            }
                        }
                        peer.clone()
                    };

                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        let _ = comp
                            .tx
                            .send(CompositorSignal::PeerUpdated(updated_peer.clone()));
                    }
                    let _ = s.to(room_id).emit("p2p:peer-state", &updated_peer).await;
                },
            );
        }

        {
            let sig = sig.clone();
            s.on(
                "p2p:studio-state",
                async move |s: SocketRef, Data::<Value>(state)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    sig.set_studio_state(&room_id, state.clone()).await;
                    let _ = s.to(room_id).emit("p2p:studio-state", &state).await;
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on(
                "p2p:chat-send",
                async move |s: SocketRef, Data::<ChatSendPayload>(payload)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    let text: String = payload
                        .text
                        .unwrap_or_default()
                        .trim()
                        .chars()
                        .take(300)
                        .collect();
                    if text.is_empty() {
                        return;
                    }
                    let sid = s.id.to_string();
                    let (author, role) = {
                        let rooms = sig.rooms.read().await;
                        rooms
                            .get(&room_id)
                            .and_then(|r| r.get(&sid))
                            .map(|p| (p.name.clone(), p.role.clone()))
                            .unwrap_or_else(|| ("Participant".to_string(), "guest".to_string()))
                    };

                    let seq = sig.msg_seq.fetch_add(1, Ordering::Relaxed);
                    let msg = RoomChatMessage {
                        id: format!("room-{}-{}", chrono::Utc::now().timestamp_millis(), seq),
                        author,
                        role,
                        text,
                        time: Local::now().format("%I:%M %p").to_string(),
                        source: "room",
                    };

                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p.within(room_id).emit("p2p:chat-message", &msg).await;
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on(
                "p2p:poll-create",
                async move |s: SocketRef, Data::<RoomPoll>(poll)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    if poll.question.trim().is_empty() {
                        return;
                    }
                    sig.room_polls
                        .write()
                        .await
                        .insert(room_id.clone(), poll.clone());
                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        let _ = comp
                            .tx
                            .send(CompositorSignal::PollUpdated(Some(poll.clone())));
                    }
                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p.within(room_id).emit("p2p:poll-update", &poll).await;
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on(
                "p2p:poll-vote",
                async move |s: SocketRef, Data::<PollVotePayload>(payload)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    let Some(option_id) = payload.option_id else {
                        return;
                    };
                    let updated = {
                        let mut polls = sig.room_polls.write().await;
                        let Some(poll) = polls.get_mut(&room_id) else {
                            return;
                        };
                        for opt in &mut poll.options {
                            if opt.id == option_id {
                                opt.votes += 1;
                            }
                        }
                        poll.clone()
                    };
                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        let _ = comp
                            .tx
                            .send(CompositorSignal::PollUpdated(Some(updated.clone())));
                    }
                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p.within(room_id).emit("p2p:poll-update", &updated).await;
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on("p2p:poll-end", async move |s: SocketRef| {
                let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                    return;
                };
                sig.room_polls.write().await.remove(&room_id);
                if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                    let _ = comp.tx.send(CompositorSignal::PollUpdated(None));
                }
                if let Some(p2p) = io_c.of("/p2p") {
                    let _ = p2p
                        .within(room_id)
                        .emit("p2p:poll-update", &Option::<RoomPoll>::None)
                        .await;
                }
            });
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on(
                "p2p:offer",
                async move |s: SocketRef, Data::<OfferAnswerPayload>(payload)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    let (Some(to), Some(sdp)) = (payload.to, payload.sdp) else {
                        return;
                    };
                    let from = s.id.to_string();

                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        if comp.peer_info.peer_id == to {
                            let _ = comp.tx.send(CompositorSignal::Offer { from, sdp });
                            return;
                        }
                    }

                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p
                            .to(to)
                            .emit("p2p:offer", &serde_json::json!({ "from": from, "sdp": sdp }))
                            .await;
                    }
                },
            );
        }

        {
            let io_c = io_h.clone();
            s.on(
                "p2p:answer",
                async move |s: SocketRef, Data::<OfferAnswerPayload>(payload)| {
                    if s.extensions.get::<JoinedRoom>().is_none() {
                        return;
                    }
                    let (Some(to), Some(sdp)) = (payload.to, payload.sdp) else {
                        return;
                    };
                    let from = s.id.to_string();
                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p
                            .to(to)
                            .emit("p2p:answer", &serde_json::json!({ "from": from, "sdp": sdp }))
                            .await;
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on(
                "p2p:ice-candidate",
                async move |s: SocketRef, Data::<IcePayload>(payload)| {
                    let Some(JoinedRoom(room_id)) = s.extensions.get::<JoinedRoom>() else {
                        return;
                    };
                    let (Some(to), Some(candidate)) = (payload.to, payload.candidate) else {
                        return;
                    };
                    let from = s.id.to_string();

                    if let Some(comp) = sig.compositors.read().await.get(&room_id) {
                        if comp.peer_info.peer_id == to {
                            let _ = comp
                                .tx
                                .send(CompositorSignal::IceCandidate { from, candidate });
                            return;
                        }
                    }

                    if let Some(p2p) = io_c.of("/p2p") {
                        let _ = p2p
                            .to(to)
                            .emit(
                                "p2p:ice-candidate",
                                &serde_json::json!({ "from": from, "candidate": candidate }),
                            )
                            .await;
                    }
                },
            );
        }

        {
            let sig = sig.clone();
            let io_c = io_h.clone();
            s.on("p2p:leave", async move |s: SocketRef| {
                let Some(JoinedRoom(room_id)) = s.extensions.remove::<JoinedRoom>() else {
                    return;
                };
                s.leave(room_id.clone());
                sig.handle_socket_leave(&io_c, &s.id.to_string(), &room_id)
                    .await;
            });
        }

        let sig_d = sig.clone();
        let io_d = io_h.clone();
        s.on_disconnect(async move |s: SocketRef| {
            let Some(JoinedRoom(room_id)) = s.extensions.remove::<JoinedRoom>() else {
                return;
            };
            sig_d
                .handle_socket_leave(&io_d, &s.id.to_string(), &room_id)
                .await;
        });
        }
    });
}
