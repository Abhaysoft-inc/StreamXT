use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use regex::Regex;
use serde::Serialize;
use socketioxide::SocketIo;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, Notify, RwLock};
use tracing::{error, info, warn};

use crate::config::AppConfig;
use crate::status_reporter::StatusReporter;
use crate::ticket::{StreamMode, StreamQuality, StreamTicketClaims};

#[derive(Clone, Copy)]
struct QualityPreset {
    fps: u32,
    gop: u32,
    video_bitrate: &'static str,
    buf_size: &'static str,
    audio_bitrate: &'static str,
}

fn preset_for(quality: StreamQuality) -> QualityPreset {
    match quality {
        StreamQuality::P720_30 => QualityPreset {
            fps: 30,
            gop: 60,
            video_bitrate: "2500k",
            buf_size: "5000k",
            audio_bitrate: "128k",
        },
        StreamQuality::P720_60 => QualityPreset {
            fps: 60,
            gop: 120,
            video_bitrate: "4000k",
            buf_size: "8000k",
            audio_bitrate: "128k",
        },
        StreamQuality::P1080_30 => QualityPreset {
            fps: 30,
            gop: 60,
            video_bitrate: "4500k",
            buf_size: "9000k",
            audio_bitrate: "160k",
        },
    }
}

pub fn redact_target(rtmp_target: &str) -> String {
    if !rtmp_target.starts_with("rtmp://") && !rtmp_target.starts_with("rtmps://") {
        return "[TARGET]".to_string();
    }
    match rtmp_target.rfind('/') {
        Some(idx) => format!("{}/[REDACTED]", &rtmp_target[..idx]),
        None => "[REDACTED]".to_string(),
    }
}

pub fn redact_all_targets(text: &str, targets: &[String]) -> String {
    let mut clean = text.to_string();
    for t in targets {
        if !t.is_empty() {
            clean = clean.replace(t, &redact_target(t));
        }
    }
    clean
}

fn build_output_args(rtmp_targets: &[String]) -> Vec<String> {
    if rtmp_targets.len() == 1 {
        return vec![
            "-flvflags".into(),
            "no_duration_filesize".into(),
            "-f".into(),
            "flv".into(),
            rtmp_targets[0].clone(),
        ];
    }

    let tee_spec = rtmp_targets
        .iter()
        .map(|url| format!("[f=flv:onfail=ignore]{url}"))
        .collect::<Vec<_>>()
        .join("|");

    vec![
        "-flags".into(),
        "+global_header".into(),
        "-map".into(),
        "0:v".into(),
        "-map".into(),
        "0:a".into(),
        "-f".into(),
        "tee".into(),
        tee_spec,
    ]
}

/// Line reader that treats both `\n` and `\r` as terminators. FFmpeg's `-stats` progress
/// overwrites itself with `\r`, so a plain `.lines()` reader sees no stats until exit.
struct StderrLines<R> {
    inner: BufReader<R>,
    buf: Vec<u8>,
}

impl<R: tokio::io::AsyncRead + Unpin> StderrLines<R> {
    fn new(inner: R) -> Self {
        Self { inner: BufReader::new(inner), buf: Vec::with_capacity(256) }
    }

    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let available = self.inner.fill_buf().await?;
            if available.is_empty() {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let line = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                return Ok(Some(line));
            }
            if let Some(pos) = available.iter().position(|b| *b == b'\n' || *b == b'\r') {
                self.buf.extend_from_slice(&available[..pos]);
                self.inner.consume(pos + 1);
                if self.buf.is_empty() {
                    continue; // collapse "\r\n" and blank updates
                }
                let line = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                return Ok(Some(line));
            }
            let len = available.len();
            self.buf.extend_from_slice(available);
            self.inner.consume(len);
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamReadyPayload<'a> {
    session_id: &'a str,
    mode: &'a str,
    target_count: usize,
    /// True when the control socket re-attached to an encoder that was already running,
    /// so a native client must continue its byte stream instead of re-sending headers.
    resumed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamErrorPayload<'a> {
    session_id: &'a str,
    message: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamEndedPayload<'a> {
    session_id: &'a str,
    duration_seconds: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamStatsPayload<'a> {
    session_id: &'a str,
    fps: u32,
    bitrate_kbps: u32,
    dropped_chunks: usize,
    uptime_seconds: u64,
}

struct ChunkQueue {
    chunks: VecDeque<Bytes>,
    pending_bytes: usize,
    dropped_chunks: usize,
    closed: bool,
}

pub struct CompositorPipes {
    pub video_tx: mpsc::Sender<Bytes>,
    pub audio_tx: mpsc::Sender<Bytes>,
}

pub struct ActiveStreamWorker {
    pub session_id: String,
    pub control_sid: Mutex<String>,
    stopping: AtomicBool,
    reported_live: AtomicBool,
    dropped_chunks: AtomicUsize,
    queue: Arc<(Mutex<ChunkQueue>, Notify)>,
    stop_tx: mpsc::Sender<()>,
    compositor_stop_cb: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

pub struct FfmpegManager {
    config: AppConfig,
    reporter: StatusReporter,
    workers: RwLock<HashMap<String, Arc<ActiveStreamWorker>>>,
    active_compositors: AtomicUsize,
}

impl FfmpegManager {
    pub fn new(config: AppConfig, reporter: StatusReporter) -> Arc<Self> {
        Arc::new(Self {
            config,
            reporter,
            workers: RwLock::new(HashMap::new()),
            active_compositors: AtomicUsize::new(0),
        })
    }

    pub async fn active_count(&self) -> usize {
        self.workers.read().await.len()
    }

    pub fn active_compositor_count(&self) -> usize {
        self.active_compositors.load(Ordering::Relaxed)
    }

    pub fn inc_compositor(&self) {
        self.active_compositors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_compositor(&self) {
        let _ = self
            .active_compositors
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
    }

    pub async fn has_worker(&self, session_id: &str) -> bool {
        self.workers.read().await.contains_key(session_id)
    }

    pub async fn control_sid_of(&self, session_id: &str) -> Option<String> {
        let worker = self.workers.read().await.get(session_id).cloned()?;
        let sid = worker.control_sid.lock().await.clone();
        Some(sid)
    }

    pub async fn has_capacity(&self) -> bool {
        self.workers.read().await.len() < self.config.max_concurrent_streams
    }

    pub async fn attach_control_socket(&self, session_id: &str, sid: String) {
        if let Some(worker) = self.workers.read().await.get(session_id) {
            *worker.control_sid.lock().await = sid;
        }
    }

    pub async fn register_compositor_stop(
        &self,
        session_id: &str,
        cb: Arc<dyn Fn() + Send + Sync>,
    ) {
        if let Some(worker) = self.workers.read().await.get(session_id) {
            *worker.compositor_stop_cb.lock().await = Some(cb);
        }
    }

    async fn emit_to_control<T: Serialize>(&self, io: &SocketIo, sid: &str, event: &str, data: &T) {
        if let Some(op) = io.of("/") {
            let _ = op.to(sid.to_string()).emit(event, data).await;
        }
    }

    /// Starts FFmpeg for Browser Encode mode (reads WebM chunks from `stream:data`)
    pub async fn start_browser_stream(
        self: &Arc<Self>,
        io: SocketIo,
        control_sid: String,
        claims: StreamTicketClaims,
    ) {
        {
            let map = self.workers.read().await;
            if let Some(existing) = map.get(&claims.session_id) {
                *existing.control_sid.lock().await = control_sid.clone();
                self.emit_to_control(
                    &io,
                    &control_sid,
                    "stream:ready",
                    &StreamReadyPayload {
                        session_id: &claims.session_id,
                        mode: claims.mode.as_str(),
                        target_count: claims.rtmp_targets.len(),
                        resumed: true,
                    },
                )
                .await;
                return;
            }
        }

        if !self.has_capacity().await {
            self.emit_to_control(
                &io,
                &control_sid,
                "stream:error",
                &StreamErrorPayload {
                    session_id: &claims.session_id,
                    message: "Ingest worker is at full capacity. Please try again shortly.",
                },
            )
            .await;
            self.reporter
                .report(&claims.session_id, "FAILED", None, Some("Worker capacity exceeded"))
                .await;
            return;
        }

        if claims.mode == StreamMode::Native {
            // The native client already sends broadcast-ready H.264 + AAC in FLV, so the
            // server only remuxes. No decode or encode: near-zero CPU per stream.
            let mut args: Vec<String> = vec![
                "-hide_banner".into(),
                "-y".into(),
                "-loglevel".into(),
                "warning".into(),
                "-stats".into(),
                "-stats_period".into(),
                "1".into(),
                "-f".into(),
                "flv".into(),
                "-i".into(),
                "pipe:0".into(),
                "-c".into(),
                "copy".into(),
            ];
            args.extend(build_output_args(&claims.rtmp_targets));
            self.spawn_worker(io, control_sid, claims, args, None).await;
            return;
        }

        let preset = preset_for(claims.quality);
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-y".into(),
            "-loglevel".into(),
            "warning".into(),
            "-stats".into(),
            "-fflags".into(),
            "+genpts".into(),
            "-i".into(),
            "pipe:0".into(),
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-tune".into(),
            "zerolatency".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-r".into(),
            preset.fps.to_string(),
            "-g".into(),
            preset.gop.to_string(),
            "-b:v".into(),
            preset.video_bitrate.into(),
            "-maxrate".into(),
            preset.video_bitrate.into(),
            "-bufsize".into(),
            preset.buf_size.into(),
            "-c:a".into(),
            "aac".into(),
            "-ar".into(),
            "44100".into(),
            "-b:a".into(),
            preset.audio_bitrate.into(),
        ];
        args.extend(build_output_args(&claims.rtmp_targets));

        self.spawn_worker(io, control_sid, claims, args, None).await;
    }

    /// Starts FFmpeg directly fed by our Rust Native Cloud Compositor (raw RGBA + raw s16le PCM — single encode, zero Chromium!)
    pub async fn start_compositor_stream(
        self: &Arc<Self>,
        io: SocketIo,
        control_sid: String,
        claims: StreamTicketClaims,
    ) -> Result<CompositorPipes, String> {
        if !self.has_capacity().await {
            self.emit_to_control(
                &io,
                &control_sid,
                "stream:error",
                &StreamErrorPayload {
                    session_id: &claims.session_id,
                    message: "Ingest worker is at full capacity. Please try again shortly.",
                },
            )
            .await;
            self.reporter
                .report(&claims.session_id, "FAILED", None, Some("Worker capacity exceeded"))
                .await;
            return Err("Worker capacity exceeded".to_string());
        }

        let audio_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Failed to bind local audio pipe listener: {e}"))?;
        let audio_port = audio_listener
            .local_addr()
            .map_err(|e| format!("Failed to inspect local audio listener port: {e}"))?
            .port();

        let (video_tx, mut video_rx) = mpsc::channel::<Bytes>(8);
        let (audio_tx, mut audio_rx) = mpsc::channel::<Bytes>(32);

        // Spawn TCP audio feeder before launching FFmpeg so FFmpeg connects right away
        tokio::spawn(async move {
            let Ok((mut stream, _)) = audio_listener.accept().await else {
                return;
            };
            while let Some(pcm) = audio_rx.recv().await {
                if stream.write_all(&pcm).await.is_err() {
                    break;
                }
            }
            let _ = stream.shutdown().await;
        });

        let preset = preset_for(claims.quality);
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-y".into(),
            "-loglevel".into(),
            "warning".into(),
            "-stats".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgba".into(),
            "-s".into(),
            "1280x720".into(),
            "-r".into(),
            preset.fps.to_string(),
            "-i".into(),
            "pipe:0".into(),
            "-f".into(),
            "s16le".into(),
            "-ar".into(),
            "44100".into(),
            "-ac".into(),
            "2".into(),
            "-i".into(),
            format!("tcp://127.0.0.1:{audio_port}"),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "1:a:0".into(),
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "veryfast".into(),
            "-tune".into(),
            "zerolatency".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-r".into(),
            preset.fps.to_string(),
            "-g".into(),
            preset.gop.to_string(),
            "-b:v".into(),
            preset.video_bitrate.into(),
            "-maxrate".into(),
            preset.video_bitrate.into(),
            "-bufsize".into(),
            preset.buf_size.into(),
            "-c:a".into(),
            "aac".into(),
            "-ar".into(),
            "44100".into(),
            "-b:a".into(),
            preset.audio_bitrate.into(),
        ];

        // Single or multi-target RTMP output mapped cleanly from 0:v + 1:a -> use encoded stream 0:v/0:a
        if claims.rtmp_targets.len() == 1 {
            args.extend([
                "-flvflags".into(),
                "no_duration_filesize".into(),
                "-f".into(),
                "flv".into(),
                claims.rtmp_targets[0].clone(),
            ]);
        } else {
            let tee_spec = claims
                .rtmp_targets
                .iter()
                .map(|url| format!("[f=flv:onfail=ignore]{url}"))
                .collect::<Vec<_>>()
                .join("|");
            args.extend([
                "-flags".into(),
                "+global_header".into(),
                "-f".into(),
                "tee".into(),
                tee_spec,
            ]);
        }

        let (raw_pipe_tx, raw_pipe_rx) = mpsc::channel::<Bytes>(8);
        tokio::spawn(async move {
            while let Some(frame) = video_rx.recv().await {
                if raw_pipe_tx.send(frame).await.is_err() {
                    break;
                }
            }
        });

        self.spawn_worker(io, control_sid, claims, args, Some(raw_pipe_rx))
            .await;

        Ok(CompositorPipes { video_tx, audio_tx })
    }

    async fn spawn_worker(
        self: &Arc<Self>,
        io: SocketIo,
        control_sid: String,
        claims: StreamTicketClaims,
        args: Vec<String>,
        raw_video_rx: Option<mpsc::Receiver<Bytes>>,
    ) {
        let mut cmd = Command::new(&self.config.ffmpeg_path);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                error!(
                    "[stream:{}] Failed to spawn FFmpeg ({}): {}",
                    claims.session_id, self.config.ffmpeg_path, err
                );
                self.emit_to_control(
                    &io,
                    &control_sid,
                    "stream:error",
                    &StreamErrorPayload {
                        session_id: &claims.session_id,
                        message: "Failed to launch FFmpeg encoder on stream server",
                    },
                )
                .await;
                self.reporter
                    .report(&claims.session_id, "FAILED", None, Some(&err.to_string()))
                    .await;
                return;
            }
        };

        let stdin = child.stdin.take().expect("piped stdin");
        let stderr = child.stderr.take().expect("piped stderr");

        let queue = Arc::new((
            Mutex::new(ChunkQueue {
                chunks: VecDeque::new(),
                pending_bytes: 0,
                dropped_chunks: 0,
                closed: false,
            }),
            Notify::new(),
        ));
        let (stop_tx, mut stop_rx) = mpsc::channel::<()>(1);

        let worker = Arc::new(ActiveStreamWorker {
            session_id: claims.session_id.clone(),
            control_sid: Mutex::new(control_sid.clone()),
            stopping: AtomicBool::new(false),
            reported_live: AtomicBool::new(false),
            dropped_chunks: AtomicUsize::new(0),
            queue: queue.clone(),
            stop_tx,
            compositor_stop_cb: Mutex::new(None),
        });

        self.workers
            .write()
            .await
            .insert(claims.session_id.clone(), worker.clone());

        let summary = claims
            .rtmp_targets
            .iter()
            .map(|t| redact_target(t))
            .collect::<Vec<_>>()
            .join(", ");
        info!(
            "[stream:{}] Started FFmpeg ({}, {}, {} targets) -> {}",
            claims.session_id,
            claims.quality.as_str(),
            claims.mode.as_str(),
            claims.rtmp_targets.len(),
            summary
        );

        // Stdin writer task (either raw compositor frames OR WebSocket chunk queue)
        let worker_stdin = worker.clone();
        tokio::spawn(async move {
            let mut stdin = stdin;
            if let Some(mut raw_rx) = raw_video_rx {
                while let Some(frame) = raw_rx.recv().await {
                    if worker_stdin.stopping.load(Ordering::Relaxed) {
                        break;
                    }
                    if stdin.write_all(&frame).await.is_err() {
                        break;
                    }
                }
            } else {
                loop {
                    let next_chunk = {
                        let mut q = queue.0.lock().await;
                        if let Some(chunk) = q.chunks.pop_front() {
                            q.pending_bytes = q.pending_bytes.saturating_sub(chunk.len());
                            Some(chunk)
                        } else if q.closed {
                            break;
                        } else {
                            None
                        }
                    };

                    match next_chunk {
                        Some(chunk) => {
                            if let Err(err) = stdin.write_all(&chunk).await {
                                if !worker_stdin.stopping.load(Ordering::Relaxed) {
                                    warn!(
                                        "[stream:{}] stdin write error: {}",
                                        worker_stdin.session_id, err
                                    );
                                }
                                break;
                            }
                        }
                        None => {
                            queue.1.notified().await;
                        }
                    }
                }
            }
            let _ = stdin.shutdown().await;
        });

        // Stderr monitor + child lifecycle task
        let manager = self.clone();
        let worker_mon = worker.clone();
        let io_mon = io.clone();
        let claims_mon = claims.clone();
        let started_at = Instant::now();

        tokio::spawn(async move {
            let fps_re = Regex::new(r"fps=\s*([\d.]+)").unwrap();
            let bitrate_re = Regex::new(r"bitrate=\s*([\d.]+)kbits/s").unwrap();
            let mut reader = StderrLines::new(stderr);
            let mut last_error_line = String::new();

            loop {
                tokio::select! {
                    _ = stop_rx.recv() => {
                        let _ = child.kill().await;
                        break;
                    }
                    line_res = reader.next_line() => {
                        match line_res {
                            Ok(Some(line)) => {
                                let trimmed = line.trim();
                                let has_stats = fps_re.is_match(trimmed) || bitrate_re.is_match(trimmed);
                                if has_stats {
                                    if !worker_mon.reported_live.swap(true, Ordering::Relaxed) {
                                        manager.reporter.report(&claims_mon.session_id, "LIVE", None, None).await;
                                    }
                                    let fps = fps_re.captures(trimmed)
                                        .and_then(|c| c[1].parse::<f32>().ok())
                                        .map(|v| v.round() as u32)
                                        .unwrap_or(0);
                                    let bitrate_kbps = bitrate_re.captures(trimmed)
                                        .and_then(|c| c[1].parse::<f32>().ok())
                                        .map(|v| v.round() as u32)
                                        .unwrap_or(0);
                                    let sid = worker_mon.control_sid.lock().await.clone();
                                    manager.emit_to_control(
                                        &io_mon,
                                        &sid,
                                        "stream:stats",
                                        &StreamStatsPayload {
                                            session_id: &claims_mon.session_id,
                                            fps,
                                            bitrate_kbps,
                                            dropped_chunks: worker_mon.dropped_chunks.load(Ordering::Relaxed),
                                            uptime_seconds: started_at.elapsed().as_secs(),
                                        },
                                    ).await;
                                } else if !trimmed.is_empty() {
                                    let redacted = redact_all_targets(trimmed, &claims_mon.rtmp_targets);
                                    if redacted.to_lowercase().contains("error") || redacted.to_lowercase().contains("failed") {
                                        warn!("[stream:{}] FFmpeg stderr: {}", claims_mon.session_id, redacted);
                                    }
                                    last_error_line = redacted;
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
            }

            let status = child.wait().await;
            manager.workers.write().await.remove(&claims_mon.session_id);
            if let Some(cb) = worker_mon.compositor_stop_cb.lock().await.take() {
                cb();
            }

            let duration = started_at.elapsed().as_secs();
            let clean_stop = worker_mon.stopping.load(Ordering::Relaxed)
                || status.as_ref().map(|s| s.success()).unwrap_or(false);

            info!(
                "[stream:{}] Closed (status={:?}, duration={}s)",
                claims_mon.session_id,
                status.as_ref().map(|s| s.code()),
                duration
            );

            let sid = worker_mon.control_sid.lock().await.clone();
            if clean_stop {
                manager
                    .emit_to_control(
                        &io_mon,
                        &sid,
                        "stream:ended",
                        &StreamEndedPayload {
                            session_id: &claims_mon.session_id,
                            duration_seconds: duration,
                        },
                    )
                    .await;
                manager
                    .reporter
                    .report(&claims_mon.session_id, "ENDED", Some(duration), None)
                    .await;
            } else {
                let sanitized = last_error_line.chars().take(300).collect::<String>();
                let msg = if sanitized.is_empty() {
                    format!(
                        "Streaming encoder exited unexpectedly (code {:?})",
                        status.ok().and_then(|s| s.code())
                    )
                } else {
                    sanitized
                };
                manager
                    .emit_to_control(
                        &io_mon,
                        &sid,
                        "stream:error",
                        &StreamErrorPayload {
                            session_id: &claims_mon.session_id,
                            message: &msg,
                        },
                    )
                    .await;
                manager
                    .reporter
                    .report(&claims_mon.session_id, "FAILED", Some(duration), Some(&msg))
                    .await;
            }
        });

        self.emit_to_control(
            &io,
            &control_sid,
            "stream:ready",
            &StreamReadyPayload {
                session_id: &claims.session_id,
                mode: claims.mode.as_str(),
                target_count: claims.rtmp_targets.len(),
                resumed: false,
            },
        )
        .await;
    }

    pub async fn write_chunk(&self, session_id: &str, chunk: Bytes) {
        let Some(worker) = self.workers.read().await.get(session_id).cloned() else {
            return;
        };
        if worker.stopping.load(Ordering::Relaxed) {
            return;
        }

        let mut q = worker.queue.0.lock().await;
        if q.closed {
            return;
        }
        q.pending_bytes += chunk.len();
        q.chunks.push_back(chunk);

        while q.pending_bytes > self.config.max_backpressure_bytes && q.chunks.len() > 1 {
            if let Some(dropped) = q.chunks.pop_front() {
                q.pending_bytes = q.pending_bytes.saturating_sub(dropped.len());
                q.dropped_chunks += 1;
                worker.dropped_chunks.store(q.dropped_chunks, Ordering::Relaxed);
            }
        }
        drop(q);
        worker.queue.1.notify_one();
    }

    pub async fn stop_stream(&self, session_id: &str) {
        let Some(worker) = self.workers.read().await.get(session_id).cloned() else {
            return;
        };
        if worker.stopping.swap(true, Ordering::Relaxed) {
            return;
        }

        if let Some(cb) = worker.compositor_stop_cb.lock().await.take() {
            cb();
        }

        {
            let mut q = worker.queue.0.lock().await;
            q.closed = true;
        }
        worker.queue.1.notify_one();

        let worker_kill = worker.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let _ = worker_kill.stop_tx.send(()).await;
        });
    }

    pub async fn stop_all(&self) {
        let ids = self
            .workers
            .read()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            self.stop_stream(&id).await;
        }
    }
}
