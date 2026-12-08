pub mod decoder;
pub mod renderer;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::Value;
use socketioxide::SocketIo;
use tiny_skia::Pixmap;
use tokio::sync::{mpsc, Mutex, RwLock};
use tracing::{info, warn};
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::MediaEngine;
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::util::Marshal;

use crate::config::AppConfig;
use crate::ffmpeg_manager::{CompositorPipes, FfmpegManager};
use crate::signaling::{CompositorSignal, P2PPeerInfo, SignalingState};
use crate::ticket::StreamTicketClaims;

use decoder::{now_ms, spawn_rtp_decoder, SharedAudioBuffer, SharedVideoSlot, TrackMediaKind};
use renderer::{render_studio_frame, FontSet, ImageCache};

struct CompositorTrackSlots {
    host_cam: SharedVideoSlot,
    host_screen: SharedVideoSlot,
    host_audio: SharedAudioBuffer,
    guest_video: SharedVideoSlot,
    guest_audio: SharedAudioBuffer,
}

impl CompositorTrackSlots {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            host_cam: Arc::new(RwLock::new(None)),
            host_screen: Arc::new(RwLock::new(None)),
            host_audio: Arc::new(Mutex::new(VecDeque::new())),
            guest_video: Arc::new(RwLock::new(None)),
            guest_audio: Arc::new(Mutex::new(VecDeque::new())),
        })
    }
}

pub async fn start_native_compositor(
    config: AppConfig,
    io: SocketIo,
    signaling: Arc<SignalingState>,
    ffmpeg: Arc<FfmpegManager>,
    claims: StreamTicketClaims,
    room_id: String,
    pipes: CompositorPipes,
) {
    let session_id = claims.session_id.clone();
    let compositor_peer_id = format!("compositor-{session_id}");
    let stop_flag = Arc::new(AtomicBool::new(false));

    ffmpeg.inc_compositor();

    let stop_flag_cb = stop_flag.clone();
    ffmpeg
        .register_compositor_stop(
            &session_id,
            Arc::new(move || {
                stop_flag_cb.store(true, Ordering::Relaxed);
            }),
        )
        .await;

    let (sig_tx, mut sig_rx) = mpsc::unbounded_channel::<CompositorSignal>();

    let comp_peer = P2PPeerInfo {
        peer_id: compositor_peer_id.clone(),
        role: "compositor".to_string(),
        name: "RustCloudCompositor".to_string(),
        mic_enabled: false,
        video_enabled: false,
        screen_sharing: false,
    };

    signaling
        .attach_compositor(&io, &room_id, comp_peer, sig_tx)
        .await;

    let initial_state = signaling
        .get_studio_state(&room_id)
        .await
        .unwrap_or_else(|| serde_json::json!({}));
    let studio_state = Arc::new(RwLock::new(initial_state));

    let peers_map: Arc<RwLock<HashMap<String, P2PPeerInfo>>> = Arc::new(RwLock::new(
        signaling
            .get_room_peers(&room_id)
            .await
            .into_iter()
            .map(|p| (p.peer_id.clone(), p))
            .collect(),
    ));

    let slots = CompositorTrackSlots::new();
    let fps = claims.quality.fps();

    // Render + Audio Mix loop
    let stop_render = stop_flag.clone();
    let slots_render = slots.clone();
    let state_render = studio_state.clone();
    let peers_render = peers_map.clone();
    let sid_render = session_id.clone();

    tokio::spawn(async move {
        let fonts = FontSet::load();
        let mut image_cache = ImageCache::new();
        let Some(mut pixmap) = Pixmap::new(1280, 720) else {
            return;
        };

        let frame_ns = 1_000_000_000u64 / fps as u64;
        let mut ticker = tokio::time::interval(Duration::from_nanos(frame_ns));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // Stereo samples per video tick: 44100 Hz * 2 channels / fps
        let samples_per_tick = ((44100 * 2) / fps) as usize;
        let start_ms = now_ms();
        let mut had_host = false;

        info!(
            "[compositor:{}] Native Rust 2D compositor running at {}fps (no Chromium)",
            sid_render, fps
        );

        loop {
            ticker.tick().await;
            if stop_render.load(Ordering::Relaxed) {
                break;
            }

            let cur_ms = now_ms();
            let elapsed_sec = cur_ms.saturating_sub(start_ms) / 1000;

            let st = state_render.read().await.clone();
            let peers = peers_render.read().await;
            let host_peer = peers.values().find(|p| p.role == "host").cloned();
            let guest_peer = peers.values().find(|p| p.role == "guest").cloned();
            drop(peers);

            if host_peer.is_some() {
                had_host = true;
            }
            let host_disconnected = had_host && host_peer.is_none();

            let cam_frame = {
                let guard = slots_render.host_cam.read().await;
                guard
                    .as_ref()
                    .filter(|f| cur_ms.saturating_sub(f.updated_at_ms) < 2500)
                    .cloned()
            };
            let screen_frame = {
                let guard = slots_render.host_screen.read().await;
                guard
                    .as_ref()
                    .filter(|f| cur_ms.saturating_sub(f.updated_at_ms) < 2500)
                    .cloned()
            };
            let remote_frame = {
                let guard = slots_render.guest_video.read().await;
                guard
                    .as_ref()
                    .filter(|f| cur_ms.saturating_sub(f.updated_at_ms) < 2500)
                    .cloned()
            };

            render_studio_frame(
                &mut pixmap,
                &fonts,
                &mut image_cache,
                cam_frame.as_deref(),
                screen_frame.as_deref(),
                remote_frame.as_deref(),
                &st,
                guest_peer.as_ref(),
                host_disconnected,
                cur_ms,
                elapsed_sec,
            );

            let frame_bytes = Bytes::copy_from_slice(pixmap.data());
            if pipes.video_tx.try_send(frame_bytes).is_err() && pipes.video_tx.is_closed() {
                break;
            }

            // Mix Host + Guest audio samples (or silence when unmuted/quiet) -> steady s16le stream
            let guest_on_stage = st
                .get("isGuestOnStage")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let mut host_pcm = slots_render.host_audio.lock().await;
            let mut guest_pcm = slots_render.guest_audio.lock().await;

            let mut mixed_bytes = Vec::with_capacity(samples_per_tick * 2);
            for _ in 0..samples_per_tick {
                let hs = host_pcm.pop_front().unwrap_or(0) as i32;
                let gs = if guest_on_stage {
                    guest_pcm.pop_front().unwrap_or(0) as i32
                } else {
                    let _ = guest_pcm.pop_front();
                    0
                };
                let sum = (hs + gs).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                mixed_bytes.extend_from_slice(&sum.to_le_bytes());
            }
            drop(host_pcm);
            drop(guest_pcm);

            let _ = pipes.audio_tx.try_send(Bytes::from(mixed_bytes));
        }

        info!("[compositor:{}] Native Rust compositor stopped", sid_render);
    });

    // Signaling & WebRTC PeerConnection manager loop
    let mut peer_conns: HashMap<String, Arc<RTCPeerConnection>> = HashMap::new();
    let mut pending_ice: HashMap<String, Vec<Value>> = HashMap::new();

    while !stop_flag.load(Ordering::Relaxed) {
        let Some(sig) = sig_rx.recv().await else {
            break;
        };

        match sig {
            CompositorSignal::StudioState(val) => {
                *studio_state.write().await = val;
            }
            CompositorSignal::PollUpdated(maybe_poll) => {
                let mut st = studio_state.write().await;
                if let Some(obj) = st.as_object_mut() {
                    obj.insert(
                        "activePoll".to_string(),
                        maybe_poll
                            .and_then(|p| serde_json::to_value(p).ok())
                            .unwrap_or(Value::Null),
                    );
                }
            }
            CompositorSignal::PeerUpdated(peer) => {
                peers_map.write().await.insert(peer.peer_id.clone(), peer);
            }
            CompositorSignal::PeerLeft { peer_id, .. } => {
                peers_map.write().await.remove(&peer_id);
                if let Some(pc) = peer_conns.remove(&peer_id) {
                    let _ = pc.close().await;
                }
            }
            CompositorSignal::Offer { from, sdp } => {
                let peer_role = peers_map
                    .read()
                    .await
                    .get(&from)
                    .map(|p| p.role.clone())
                    .unwrap_or_else(|| "host".to_string());

                if let Some(old_pc) = peer_conns.remove(&from) {
                    let _ = old_pc.close().await;
                }

                match create_compositor_pc(
                    config.ffmpeg_path.clone(),
                    io.clone(),
                    compositor_peer_id.clone(),
                    from.clone(),
                    peer_role,
                    slots.clone(),
                    stop_flag.clone(),
                )
                .await
                {
                    Ok(pc) => {
                        match serde_json::from_value::<RTCSessionDescription>(sdp) {
                            Ok(offer_desc) => {
                                if let Err(err) = pc.set_remote_description(offer_desc).await {
                                    warn!("[compositor] set_remote_description error: {err}");
                                    continue;
                                }
                                if let Some(queued) = pending_ice.remove(&from) {
                                    for c in queued {
                                        if let Ok(init) =
                                            serde_json::from_value::<RTCIceCandidateInit>(c)
                                        {
                                            if let Err(err) = pc.add_ice_candidate(init).await {
                                                warn!("[compositor] queued add_ice_candidate err: {err}");
                                            }
                                        }
                                    }
                                }
                                match pc.create_answer(None).await {
                                    Ok(answer) => {
                                        if pc.set_local_description(answer.clone()).await.is_ok() {
                                            if let Some(p2p) = io.of("/p2p") {
                                                let _ = p2p
                                                    .to(from.clone())
                                                    .emit(
                                                        "p2p:answer",
                                                        &serde_json::json!({
                                                            "from": compositor_peer_id,
                                                            "sdp": answer,
                                                        }),
                                                    )
                                                    .await;
                                            }
                                            peer_conns.insert(from, pc);
                                        }
                                    }
                                    Err(err) => warn!("[compositor] create_answer error: {err}"),
                                }
                            }
                            Err(err) => warn!("[compositor] Invalid SDP JSON: {err}"),
                        }
                    }
                    Err(err) => warn!("[compositor] Failed to create WebRTC PC: {err}"),
                }
            }
            CompositorSignal::IceCandidate { from, candidate } => {
                if let Some(pc) = peer_conns.get(&from) {
                    if pc.remote_description().await.is_some() {
                        match serde_json::from_value::<RTCIceCandidateInit>(candidate) {
                            Ok(init) => {
                                if let Err(err) = pc.add_ice_candidate(init).await {
                                    warn!("[compositor] add_ice_candidate err: {err}");
                                }
                            }
                            Err(err) => warn!("[compositor] bad ICE candidate JSON: {err}"),
                        }
                    } else {
                        pending_ice.entry(from).or_default().push(candidate);
                    }
                } else {
                    pending_ice.entry(from).or_default().push(candidate);
                }
            }
        }
    }

    stop_flag.store(true, Ordering::Relaxed);
    for (_, pc) in peer_conns {
        let _ = pc.close().await;
    }
    signaling
        .detach_compositor(&io, &room_id, &compositor_peer_id)
        .await;
    ffmpeg.dec_compositor();
}

async fn create_compositor_pc(
    ffmpeg_path: String,
    io: SocketIo,
    compositor_peer_id: String,
    remote_sid: String,
    peer_role: String,
    slots: Arc<CompositorTrackSlots>,
    stop_flag: Arc<AtomicBool>,
) -> Result<Arc<RTCPeerConnection>, String> {
    let mut media_engine = MediaEngine::default();
    media_engine
        .register_default_codecs()
        .map_err(|e| format!("register_default_codecs failed: {e}"))?;

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut media_engine)
        .map_err(|e| format!("register_default_interceptors failed: {e}"))?;

    let mut setting_engine = SettingEngine::default();
    setting_engine.set_include_loopback_candidate(true);
    setting_engine.set_network_types(vec![NetworkType::Udp4]);
    setting_engine.set_ip_filter(Box::new(|ip| match ip {
        std::net::IpAddr::V4(v4) => !(v4.octets()[0] == 169 && v4.octets()[1] == 254),
        std::net::IpAddr::V6(_) => false,
    }));

    let api = APIBuilder::new()
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting_engine)
        .build();

    let rtc_config = RTCConfiguration {
        ice_servers: vec![RTCIceServer {
            urls: vec![
                "stun:stun.l.google.com:19302".to_string(),
                "stun:stun1.l.google.com:19302".to_string(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    };

    let pc = Arc::new(
        api.new_peer_connection(rtc_config)
            .await
            .map_err(|e| format!("new_peer_connection failed: {e}"))?,
    );

    let remote_for_ice = remote_sid.clone();
    let io_for_ice = io.clone();
    let comp_for_ice = compositor_peer_id.clone();
    pc.on_ice_candidate(Box::new(move |cand| {
        let remote = remote_for_ice.clone();
        let io_h = io_for_ice.clone();
        let comp_id = comp_for_ice.clone();
        Box::pin(async move {
            if let Some(c) = cand {
                if let Ok(init) = c.to_json() {
                    if let Some(p2p) = io_h.of("/p2p") {
                        let _ = p2p
                            .to(remote)
                            .emit(
                                "p2p:ice-candidate",
                                &serde_json::json!({ "from": comp_id, "candidate": init }),
                            )
                            .await;
                    }
                }
            }
        })
    }));

    let role_for_state = peer_role.clone();
    pc.on_peer_connection_state_change(Box::new(move |s: RTCPeerConnectionState| {
        let r = role_for_state.clone();
        Box::pin(async move {
            info!("[compositor-webrtc] Peer ({r}) state -> {s}");
        })
    }));

    let pc_weak = Arc::downgrade(&pc);
    pc.on_track(Box::new(move |track, _receiver, transceiver| {
        let ff = ffmpeg_path.clone();
        let sl = slots.clone();
        let st = stop_flag.clone();
        let pr = peer_role.clone();
        let pc_w = pc_weak.clone();

        Box::pin(async move {
            let mid = transceiver.mid();
            let codec = track.codec();
            let pt = codec.payload_type;
            let mime = codec.capability.mime_type.to_lowercase();
            let ssrc = track.ssrc();

            let (kind, rtpmap, v_slot, a_buf) = if mime.contains("opus") || mime.contains("audio") {
                let buf = if pr == "guest" {
                    sl.guest_audio.clone()
                } else {
                    sl.host_audio.clone()
                };
                (TrackMediaKind::Audio, "opus/48000/2", None, Some(buf))
            } else {
                let slot = if pr == "guest" {
                    sl.guest_video.clone()
                } else if mid.as_deref() == Some("2") {
                    sl.host_screen.clone()
                } else {
                    sl.host_cam.clone()
                };
                let map = if mime.contains("h264") {
                    "H264/90000"
                } else if mime.contains("vp9") {
                    "VP9/90000"
                } else {
                    "VP8/90000"
                };
                (TrackMediaKind::Video, map, Some(slot), None)
            };

            let Ok(dec) = spawn_rtp_decoder(&ff, kind, pt, rtpmap, v_slot, a_buf).await else {
                return;
            };

            // Request keyframes immediately and periodically (PLI) for video tracks
            if kind == TrackMediaKind::Video {
                let pc_pli = pc_w.clone();
                let st_pli = st.clone();
                tokio::spawn(async move {
                    for delay_ms in [50u64, 300, 900] {
                        if st_pli.load(Ordering::Relaxed) {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        if let Some(pc_strong) = pc_pli.upgrade() {
                            let _ = pc_strong
                                .write_rtcp(&[Box::new(PictureLossIndication {
                                    sender_ssrc: 0,
                                    media_ssrc: ssrc,
                                })])
                                .await;
                        }
                    }
                    let mut iv = tokio::time::interval(Duration::from_secs(3));
                    while !st_pli.load(Ordering::Relaxed) {
                        iv.tick().await;
                        let Some(pc_strong) = pc_pli.upgrade() else {
                            break;
                        };
                        let _ = pc_strong
                            .write_rtcp(&[Box::new(PictureLossIndication {
                                sender_ssrc: 0,
                                media_ssrc: ssrc,
                            })])
                            .await;
                    }
                });
            }

            // Forward decrypted RTP packets straight into FFmpeg decoder loopback UDP port
            tokio::spawn(async move {
                let _keep_decoder_alive = dec;
                while !st.load(Ordering::Relaxed) {
                    match track.read_rtp().await {
                        Ok((rtp_pkt, _)) => {
                            if let Ok(raw) = rtp_pkt.marshal() {
                                let _ = _keep_decoder_alive
                                    .udp_socket
                                    .send_to(&raw, _keep_decoder_alive.target_addr)
                                    .await;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        })
    }));

    Ok(pc)
}
