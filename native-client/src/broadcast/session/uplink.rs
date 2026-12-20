//! The connection to the ingest server: connect, send, and reconnect with resume.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use anyhow::{Result, bail};
use bytes::BytesMut;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

use super::run::InitSegment;
use super::{LiveStatus, Phase, set};
use crate::activity;
use crate::backend::socketio::{self, Incoming};
use crate::broadcast::transport::SendQueue;

/// Connects, asks the server to start (or resume) the session, waits for `stream:ready`.
/// Returns whether the server re-attached to an encoder that was already running.
pub(super) async fn connect_ingest(
    url: &str,
    ticket: &str,
) -> Result<((socketio::Sender, mpsc::UnboundedReceiver<Incoming>), bool)> {
    let (tx, mut rx) = socketio::connect(url, json!({ "token": ticket })).await?;
    tx.emit("stream:start", None)?;
    let deadline = tokio::time::sleep(Duration::from_secs(20));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => bail!("The ingest server did not start the stream in time"),
            ev = rx.recv() => match ev {
                Some(Incoming::Event(name, payload)) if name == "stream:ready" => {
                    let resumed = payload.get("resumed").and_then(Value::as_bool).unwrap_or(false);
                    return Ok(((tx, rx), resumed));
                }
                Some(Incoming::Event(name, payload)) if name == "stream:error" => {
                    bail!(payload.get("message").and_then(Value::as_str).unwrap_or("stream error").to_string());
                }
                Some(Incoming::Event(..)) => {}
                Some(Incoming::Closed(reason)) => bail!("Connection lost: {reason}"),
                None => bail!("Connection lost"),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn net_loop(
    conn: (socketio::Sender, mpsc::UnboundedReceiver<Incoming>),
    mut resumed: bool,
    url: String,
    ticket: String,
    queue: Arc<SendQueue>,
    init: Arc<Mutex<InitSegment>>,
    status: Arc<Mutex<LiveStatus>>,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<()> {
    let (mut tx, mut rx) = conn;
    let mut need_init = !resumed;
    loop {
        // ---- connected ----
        let lost: String = loop {
            tokio::select! {
                batch = queue.pop_batch(64 * 1024) => {
                    let Some(batch) = batch else {
                        let _ = tx.emit("stream:stop", None);
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        return Ok(());
                    };
                    let mut payload = batch;
                    if need_init {
                        let Some(init_bytes) = init.lock().unwrap_or_else(|e| e.into_inner()).bytes() else {
                            continue;
                        };
                        let mut b = BytesMut::from(&init_bytes[..]);
                        b.extend_from_slice(&payload);
                        payload = b.freeze();
                        need_init = false;
                    }
                    let len = payload.len() as u64;
                    match tokio::time::timeout(Duration::from_secs(15), tx.emit_binary("stream:data", payload)).await {
                        Ok(Ok(())) => set(&status, |s| {
                            s.sent_bytes += len;
                            if matches!(s.phase, Phase::Connecting | Phase::Starting | Phase::Reconnecting) {
                                s.phase = Phase::Live;
                                s.live_since.get_or_insert_with(Instant::now);
                                s.message = None;
                            }
                        }),
                        Ok(Err(e)) => break e.to_string(),
                        Err(_) => break "upload stalled for 15 s".to_string(),
                    }
                }
                ev = rx.recv() => match ev {
                    Some(Incoming::Event(name, payload)) => match name.as_str() {
                        "stream:stats" => set(&status, |s| {
                            s.server_fps = payload.get("fps").and_then(Value::as_u64).unwrap_or(0) as u32;
                            s.server_kbps = payload.get("bitrateKbps").and_then(Value::as_u64).unwrap_or(0) as u32;
                        }),
                        "stream:ended" => return Ok(()),
                        "stream:error" => {
                            let msg = payload.get("message").and_then(Value::as_str).unwrap_or("stream error");
                            bail!("Server: {msg}");
                        }
                        _ => {}
                    },
                    Some(Incoming::Closed(reason)) => break reason,
                    None => break "connection ended".to_string(),
                },
                _ = stop_rx.changed() => {
                    let _ = tx.emit("stream:stop", None);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    return Ok(());
                }
            }
        };

        // ---- reconnecting ----
        activity::warn(format!("Connection lost ({lost}); reconnecting…"));
        set(&status, |s| {
            s.phase = Phase::Reconnecting;
            s.reconnects += 1;
            s.message = Some(format!("Reconnecting: {lost}"));
        });
        let started = Instant::now();
        let mut backoff = Duration::from_millis(500);
        loop {
            if started.elapsed() > Duration::from_secs(120) {
                bail!("Could not reconnect to the ingest server for 2 minutes");
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = stop_rx.changed() => return Ok(()),
            }
            match connect_ingest(&url, &ticket).await {
                Ok(((t, r), was_resumed)) => {
                    (tx, rx, resumed) = (t, r, was_resumed);
                    break;
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("expired") || msg.contains("Invalid") {
                        bail!("The server ended this session while offline ({msg})");
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(5));
                }
            }
        }
        if !resumed {
            // A new server encoder: it needs headers, then a keyframe.
            need_init = true;
            queue.restart_at_keyframe();
        }
        activity::log(if resumed {
            "Reconnected; stream resumed"
        } else {
            "Reconnected; stream restarted at next keyframe"
        });
    }
}
