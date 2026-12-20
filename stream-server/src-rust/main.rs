mod compositor;
mod config;
mod ffmpeg_manager;
mod signaling;
mod status_reporter;
mod ticket;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State as AxumState;
use axum::http::Method;
use axum::routing::get;
use axum::{Json, Router};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{json, Value};
use socketioxide::extract::{Data, Extension, SocketRef};
use socketioxide::handler::ConnectHandler;
use socketioxide::SocketIo;
use sysinfo::{Pid, System};
use tokio::sync::Mutex;
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

use crate::compositor::start_native_compositor;
use crate::config::AppConfig;
use crate::ffmpeg_manager::FfmpegManager;
use crate::signaling::{register_p2p_namespace, SignalingState};
use crate::status_reporter::StatusReporter;
use crate::ticket::{verify_stream_ticket_allow_expired, StreamMode, StreamTicketClaims};

/// How long a native client's encoder output stays on air after its socket drops.
const NATIVE_RECONNECT_GRACE: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct AppState {
    config: AppConfig,
    ffmpeg: Arc<FfmpegManager>,
    signaling: Arc<SignalingState>,
    started_at: Instant,
    sys: Arc<Mutex<System>>,
}

#[derive(Deserialize)]
struct AuthHandshake {
    token: Option<String>,
    compositor: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartCloudPayload {
    room_id: Option<String>,
    studio_state: Option<Value>,
}

#[derive(Clone)]
struct SocketAuthExt {
    claims: StreamTicketClaims,
    is_compositor: bool,
}

async fn health_handler(AxumState(state): AxumState<AppState>) -> Json<Value> {
    let active_streams = state.ffmpeg.active_count().await;
    let max_streams = state.config.max_concurrent_streams;
    let ffmpeg_ready = std::process::Command::new(&state.config.ffmpeg_path)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    Json(json!({
        "success": true,
        "data": {
            "status": "ok",
            "service": "streamxt-stream-server-rust",
            "activeStreams": active_streams,
            "activeCompositors": state.ffmpeg.active_compositor_count(),
            "nativeRustCompositor": true,
            "ffmpegReady": ffmpeg_ready,
            "maxStreams": max_streams,
            "capacityRemaining": max_streams.saturating_sub(active_streams),
        }
    }))
}

async fn metrics_handler(AxumState(state): AxumState<AppState>) -> Json<Value> {
    let active_streams = state.ffmpeg.active_count().await;
    let active_rooms = state.signaling.active_room_count().await;

    let mut sys = state.sys.lock().await;
    let pid = Pid::from_u32(std::process::id());
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    let rss_mb = sys
        .process(pid)
        .map(|p| p.memory() / (1024 * 1024))
        .unwrap_or(0);
    let load = System::load_average();

    Json(json!({
        "success": true,
        "data": {
            "activeStreams": active_streams,
            "activeCompositors": state.ffmpeg.active_compositor_count(),
            "activeP2PRooms": active_rooms,
            "maxStreams": state.config.max_concurrent_streams,
            "uptimeSeconds": state.started_at.elapsed().as_secs(),
            "loadAverage": [load.one, load.five, load.fifteen],
            "memoryRssMb": rss_mb,
        }
    }))
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info,webrtc=warn".to_string()),
        )
        .init();

    let config = match AppConfig::from_env() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("Invalid stream-server environment: {err}");
            std::process::exit(1);
        }
    };

    let reporter = StatusReporter::new(&config);
    let ffmpeg = FfmpegManager::new(config.clone(), reporter);
    let signaling = SignalingState::new();

    let (io_layer, io) = SocketIo::builder()
        .max_payload(5 * 1024 * 1024)
        .ping_timeout(Duration::from_secs(20))
        .ping_interval(Duration::from_secs(10))
        .build_layer();

    register_p2p_namespace(&io, signaling.clone());

    // Root ingest namespace (`/`) authenticated with HS256 stream ticket
    let cfg_auth = config.clone();
    let ff_auth = ffmpeg.clone();
    let auth_middleware = move |s: SocketRef, Data::<AuthHandshake>(auth)| {
        let secret = cfg_auth.stream_ticket_secret.clone();
        let ff_auth = ff_auth.clone();
        async move {
            let token = auth
                .token
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| "Missing stream authorization ticket".to_string())?;

            let (claims, expired) = verify_stream_ticket_allow_expired(token, &secret)
                .map_err(|_| "Invalid or expired stream authorization ticket".to_string())?;

            // Tickets live 10 minutes; streams last hours. A native client whose network
            // dropped may re-attach with its original (validly signed) ticket, but only to
            // the session that ticket names, and only while that session is still on air.
            if expired
                && !(claims.mode == StreamMode::Native && ff_auth.has_worker(&claims.session_id).await)
            {
                return Err("Invalid or expired stream authorization ticket".to_string());
            }

            s.extensions.insert(SocketAuthExt {
                claims,
                is_compositor: auth.compositor.unwrap_or(false),
            });
            Ok::<(), String>(())
        }
    };

    let io_root = io.clone();
    let ff_root = ffmpeg.clone();
    let sig_root = signaling.clone();
    let cfg_root = config.clone();

    io.ns(
        "/",
        (move |s: SocketRef, Extension::<SocketAuthExt>(ext)| {
            let io_h = io_root.clone();
            let ff_h = ff_root.clone();
            let sig_h = sig_root.clone();
            let cfg_h = cfg_root.clone();
            let claims = ext.claims.clone();
            let is_comp = ext.is_compositor;

            async move {
                s.join(s.id.to_string());
                if !is_comp {
                    ff_h.attach_control_socket(&claims.session_id, s.id.to_string())
                        .await;
                }

                // Browser encode mode start
                {
                    let io_s = io_h.clone();
                    let ff_s = ff_h.clone();
                    let cl_s = claims.clone();
                    s.on("stream:start", async move |s: SocketRef| {
                        ff_s.start_browser_stream(io_s, s.id.to_string(), cl_s.clone())
                            .await;
                    });
                }

                // Cloud Compositor mode start (runs native pure-Rust compositor + WebRTC receiver directly in-process!)
                {
                    let io_c = io_h.clone();
                    let ff_c = ff_h.clone();
                    let sig_c = sig_h.clone();
                    let cfg_c = cfg_h.clone();
                    let cl_c = claims.clone();
                    s.on(
                        "stream:start-cloud",
                        async move |s: SocketRef, payload: socketioxide::extract::TryData<StartCloudPayload>| {
                            let parsed = payload.0.ok();
                            let room_id = parsed
                                .as_ref()
                                .and_then(|p| p.room_id.clone())
                                .or_else(|| cl_c.room_id.clone());

                            let Some(room_id) = room_id.filter(|r| !r.trim().is_empty()) else {
                                let _ = s.emit(
                                    "stream:error",
                                    &json!({
                                        "sessionId": cl_c.session_id,
                                        "message": "Room ID is required for Cloud Compositor mode",
                                    }),
                                );
                                return;
                            };

                            if let Some(st) = parsed.and_then(|p| p.studio_state) {
                                sig_c.set_studio_state(&room_id, st).await;
                            }

                            match ff_c
                                .start_compositor_stream(io_c.clone(), s.id.to_string(), cl_c.clone())
                                .await
                            {
                                Ok(pipes) => {
                                    tokio::spawn(start_native_compositor(
                                        cfg_c,
                                        io_c,
                                        sig_c,
                                        ff_c,
                                        cl_c.clone(),
                                        room_id,
                                        pipes,
                                    ));
                                }
                                Err(err) => {
                                    warn!(
                                        "[stream:{}] Could not start native compositor stream: {}",
                                        cl_c.session_id, err
                                    );
                                }
                            }
                        },
                    );
                }

                // Raw binary media chunks from Browser Encode mode
                {
                    let ff_d = ff_h.clone();
                    let sid = claims.session_id.clone();
                    s.on("stream:data", async move |Data::<Bytes>(chunk)| {
                        if !chunk.is_empty() {
                            ff_d.write_chunk(&sid, chunk).await;
                        }
                    });
                }

                // Explicit stop
                {
                    let ff_st = ff_h.clone();
                    let sid = claims.session_id.clone();
                    s.on("stream:stop", async move |_: SocketRef| {
                        ff_st.stop_stream(&sid).await;
                    });
                }

                // Disconnect cleanup (Cloud mode stays alive on transient host drop!)
                let ff_disc = ff_h.clone();
                let cl_disc = claims.clone();
                s.on_disconnect(async move |s: SocketRef| {
                    if cl_disc.mode == StreamMode::Cloud && !is_comp {
                        return;
                    }
                    if cl_disc.mode == StreamMode::Native {
                        // Keep the RTMP output open through a short network blip. If the
                        // client re-attaches (control socket changes) we leave it running.
                        let gone_sid = s.id.to_string();
                        tokio::spawn(async move {
                            tokio::time::sleep(NATIVE_RECONNECT_GRACE).await;
                            if ff_disc.control_sid_of(&cl_disc.session_id).await.as_deref()
                                == Some(gone_sid.as_str())
                            {
                                info!(
                                    "[stream:{}] Native client did not reconnect within {}s, stopping",
                                    cl_disc.session_id,
                                    NATIVE_RECONNECT_GRACE.as_secs()
                                );
                                ff_disc.stop_stream(&cl_disc.session_id).await;
                            }
                        });
                        return;
                    }
                    ff_disc.stop_stream(&cl_disc.session_id).await;
                });
            }
        })
        .with(auth_middleware),
    );

    let app_state = AppState {
        config: config.clone(),
        ffmpeg: ffmpeg.clone(),
        signaling: signaling.clone(),
        started_at: Instant::now(),
        sys: Arc::new(Mutex::new(System::new())),
    };

    let cors = CorsLayer::new()
        .allow_origin(
            config
                .client_url
                .parse::<axum::http::HeaderValue>()
                .unwrap_or_else(|_| "http://localhost:3000".parse().unwrap()),
        )
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_credentials(true);

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/metrics", get(metrics_handler))
        .with_state(app_state)
        .layer(io_layer)
        .layer(cors);

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    info!(
        "StreamXT Rust stream-server listening on http://localhost:{}",
        config.port
    );

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Failed to bind stream-server port");

    let ff_shutdown = ffmpeg.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            info!("[stream-server] Shutdown requested. Stopping active streams...");
            ff_shutdown.stop_all().await;
        })
        .await
        .expect("Server failed");
}
