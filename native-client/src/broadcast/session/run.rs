//! The stream/record task: starts FFmpeg, feeds it, parses its output and drives the uplink.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use bytes::{Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

use super::studio_feed::{AudioPipe, feed_studio};
use super::uplink::{connect_ingest, net_loop};
use super::{AudioMeter, LiveOptions, LiveStatus, Output, Phase, Source, set};
use crate::activity;
use crate::audio::AudioEngine;
use crate::broadcast::transport::SendQueue;
use crate::broadcast::transport::flv;
use crate::platform::ffmpeg::{self, LineReader, ProgressParser, StderrLine};
use std::process::Stdio;
use std::time::Instant;

/// Header + metadata + codec configs: what a fresh server encoder must see first.
#[derive(Default)]
pub(super) struct InitSegment {
    pub(super) header: Option<Bytes>,
    pub(super) configs: Vec<Bytes>,
}

impl InitSegment {
    pub(super) fn bytes(&self) -> Option<Bytes> {
        let header = self.header.as_ref()?;
        let mut b = BytesMut::from(&header[..]);
        for c in &self.configs {
            b.extend_from_slice(c);
        }
        Some(b.freeze())
    }
}

pub(super) async fn run(
    opts: LiveOptions,
    status: Arc<Mutex<LiveStatus>>,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<()> {
    let plan = opts.source.plan().clone();
    let studio = match &opts.source {
        Source::Studio { hub, .. } => Some(hub.clone()),
        Source::Screen { .. } => None,
    };

    // Screen mode opens audio first: device errors are the most common setup failure, and
    // cheap to report. (The studio's audio is already running.)
    let mut screen_audio = None;
    let mut meters = Vec::new();
    if let Source::Screen { audio: options, .. } = &opts.source {
        let (pcm_tx, pcm_rx) = mpsc::channel::<Bytes>(64);
        let engine = AudioEngine::start(options.clone(), pcm_tx)?;
        meters = engine.sources.iter().map(|s| (s.role, s.device.clone(), s.level.clone())).collect();
        for (role, device, _) in &meters {
            activity::log(format!("Audio {role}: {device}"));
        }
        screen_audio = Some((engine, pcm_rx));
    }

    // Connect before starting the encoder, so a bad ticket fails fast.
    let mut net = None;
    if let Output::Ingest { url, ticket } = &opts.output {
        set(&status, |s| s.phase = Phase::Connecting);
        let conn = tokio::select! {
            c = connect_ingest(url, ticket) => c?,
            _ = stop_rx.changed() => return Ok(()),
        };
        net = Some(conn);
    }

    // Recording to .flv goes through the tag parser too, so stopping never leaves a torn frame.
    let record_file = match &opts.output {
        Output::File(p) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("flv")) => {
            Some(tokio::fs::File::create(p).await.with_context(|| format!("creating {}", p.display()))?)
        }
        _ => None,
    };
    let pipe_stdout = net.is_some() || record_file.is_some();
    let output_arg = match &opts.output {
        Output::Ingest { .. } => "pipe:1".to_string(),
        Output::File(_) if record_file.is_some() => "pipe:1".to_string(),
        Output::Rtmp(url) => url.clone(),
        Output::File(p) => p.to_string_lossy().into_owned(),
    };
    #[cfg(windows)]
    let audio_pipe = match studio {
        Some(_) => Some(AudioPipe::create()?),
        None => None,
    };
    #[cfg(not(windows))]
    if studio.is_some() {
        bail!("The studio is only available on Windows so far");
    }
    let args = match &opts.source {
        Source::Screen { .. } => plan.ffmpeg_args(&output_arg, opts.record.as_deref()),
        #[cfg(windows)]
        Source::Studio { .. } => {
            plan.studio_args(&audio_pipe.as_ref().expect("studio pipe").name, &output_arg, opts.record.as_deref())
        }
        #[cfg(not(windows))]
        Source::Studio { .. } => unreachable!(),
    };
    if let Some(r) = &opts.record {
        activity::log(format!("Recording to {}", r.display()));
    }
    let mut child = ffmpeg::command(&opts.ffmpeg)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(if pipe_stdout { Stdio::piped() } else { Stdio::null() })
        .stderr(Stdio::piped())
        .spawn()
        .context("starting FFmpeg")?;
    let spawned_at = Instant::now();
    activity::log(format!(
        "Encoder {} · {}x{} at {} fps · {} kbps",
        plan.kind, plan.out_width, plan.out_height, plan.fps, plan.video_kbps
    ));

    let mut stdin = child.stdin.take();
    let mut audio = None;
    if let Some((engine, mut pcm_rx)) = screen_audio {
        // Audio → ffmpeg stdin.
        audio = Some(engine);
        let mut stdin = stdin.take().expect("piped stdin");
        tokio::spawn(async move {
            while let Some(chunk) = pcm_rx.recv().await {
                if stdin.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        });
    }
    #[cfg(windows)]
    if let (Some(hub), Some(pipe), Some(stdin)) = (studio.clone(), audio_pipe, stdin.take()) {
        feed_studio(hub, plan.fps, stdin, pipe);
    }

    // ffmpeg stderr → progress, A/V start marker, last error.
    let (video_started_tx, mut video_started_rx) = mpsc::unbounded_channel::<Instant>();
    let last_error = Arc::new(Mutex::new(String::new()));
    {
        let mut lines = LineReader::new(child.stderr.take().expect("piped stderr"));
        let status = status.clone();
        let last_error = last_error.clone();
        let is_ingest = net.is_some();
        tokio::spawn(async move {
            let mut parser = ProgressParser::default();
            let mut marked = false;
            let mut last: Option<(u64, Instant)> = None;
            while let Ok(Some(line)) = lines.next_line().await {
                match parser.feed(line) {
                    StderrLine::Progress(mut p) => {
                        // FFmpeg's fps= is an average since start; show the current rate.
                        let now = Instant::now();
                        if let Some((frames, at)) = last {
                            let dt = now.duration_since(at).as_secs_f32();
                            if dt > 0.2 {
                                p.fps = p.frame.saturating_sub(frames) as f32 / dt;
                            }
                        }
                        last = Some((p.frame, now));
                        set(&status, |s| {
                            if !is_ingest && p.frame > 0 && s.phase == Phase::Starting {
                                s.phase = Phase::Live;
                                s.live_since = Some(Instant::now());
                            }
                            s.encoder = p;
                        })
                    }
                    StderrLine::ProgressField => {}
                    StderrLine::Log(l) => {
                        // First frame captured: start the audio clock at this instant.
                        if !marked
                            && ((l.contains("ddagrab") && l.contains("frame format"))
                                || (l.contains("gdigrab") && l.contains("Capturing")))
                        {
                            marked = true;
                            let _ = video_started_tx.send(Instant::now());
                        }
                        let lc = l.to_ascii_lowercase();
                        if lc.contains("error")
                            || lc.contains("failed")
                            || lc.contains("invalid")
                            || lc.contains("could not")
                        {
                            *last_error.lock().unwrap_or_else(|e| e.into_inner()) = l;
                        }
                    }
                }
            }
        });
    }

    // ffmpeg stdout → FLV tags → send queue.
    let queue = Arc::new(SendQueue::new(opts.max_latency));
    let init = Arc::new(Mutex::new(InitSegment::default()));
    if pipe_stdout {
        let mut stdout = child.stdout.take().expect("piped stdout");
        let queue = queue.clone();
        let init = init.clone();
        let last_error = last_error.clone();
        let mut record_file = record_file;
        tokio::spawn(async move {
            let mut parser = flv::Parser::default();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                parser.push(&buf[..n]);
                if let Some(file) = record_file.as_mut() {
                    loop {
                        let bytes = match parser.next() {
                            Ok(Some(flv::Item::Header(h))) => h,
                            Ok(Some(flv::Item::Tag(t))) => t.bytes,
                            Ok(None) => break,
                            Err(e) => {
                                *last_error.lock().unwrap_or_else(|e| e.into_inner()) = e.to_string();
                                return;
                            }
                        };
                        if file.write_all(&bytes).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
                loop {
                    match parser.next() {
                        Ok(Some(flv::Item::Header(h))) => {
                            init.lock().unwrap_or_else(|e| e.into_inner()).header = Some(h)
                        }
                        Ok(Some(flv::Item::Tag(t))) if t.is_config() => {
                            init.lock().unwrap_or_else(|e| e.into_inner()).configs.push(t.bytes)
                        }
                        Ok(Some(flv::Item::Tag(t))) => queue.push(t),
                        Ok(None) => break,
                        Err(e) => {
                            *last_error.lock().unwrap_or_else(|e| e.into_inner()) = e.to_string();
                            queue.close();
                            return;
                        }
                    }
                }
            }
            queue.close();
        });
    }

    // Network task: queue → server, reconnecting through drops.
    let mut net_task = net.map(|(conn, resumed)| {
        let (url, ticket) = match &opts.output {
            Output::Ingest { url, ticket } => (url.clone(), ticket.clone()),
            _ => unreachable!(),
        };
        tokio::spawn(net_loop(conn, resumed, url, ticket, queue.clone(), init.clone(), status.clone(), stop_rx.clone()))
    });

    // Status ticker: meters, queue, throughput.
    let ticker = {
        let status = status.clone();
        let queue = queue.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(100));
            let mut levels = vec![0f32; meters.len()];
            let mut last_bytes = 0u64;
            let mut last_at = Instant::now();
            loop {
                interval.tick().await;
                for (i, (_, _, level)) in meters.iter().enumerate() {
                    let peak = f32::from_bits(level.swap(0, std::sync::atomic::Ordering::Relaxed));
                    levels[i] = peak.max(levels[i] * 0.85);
                }
                set(&status, |s| {
                    s.queue = queue.stats();
                    s.audio = meters
                        .iter()
                        .zip(&levels)
                        .map(|((role, device, _), l)| AudioMeter { role, device: device.clone(), level: *l })
                        .collect();
                    if last_at.elapsed() >= Duration::from_secs(1) {
                        let delta = s.sent_bytes.saturating_sub(last_bytes);
                        s.send_kbps = delta as f32 * 8.0 / 1000.0 / last_at.elapsed().as_secs_f32();
                        last_bytes = s.sent_bytes;
                        last_at = Instant::now();
                    }
                });
            }
        })
    };

    let audio_fallback = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(audio_fallback);
    let outcome: Result<()> = loop {
        tokio::select! {
            Some(at) = video_started_rx.recv(), if audio.as_ref().is_some_and(|a| !a.has_begun()) => {
                if let Some(a) = &audio {
                    a.begin(at);
                }
            }
            _ = &mut audio_fallback, if audio.as_ref().is_some_and(|a| !a.has_begun()) => {
                // No marker (unusual FFmpeg build); start anyway rather than stall the encoder.
                activity::warn("Could not detect the first video frame; audio sync may be slightly off");
                if let Some(a) = &audio {
                    a.begin(spawned_at + Duration::from_millis(250));
                }
            }
            exit = child.wait() => {
                let stopping = *stop_rx.borrow();
                if stopping {
                    break Ok(());
                }
                let err = last_error.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let code = exit.ok().and_then(|s| s.code());
                break Err(anyhow!(if err.is_empty() { format!("Encoder stopped unexpectedly (code {code:?})") } else { format!("Encoder stopped: {err}") }));
            }
            r = async { net_task.as_mut().expect("guarded").await }, if net_task.is_some() => {
                break match r {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(anyhow!("network task crashed: {e}")),
                };
            }
            _ = stop_rx.changed() => {
                set(&status, |s| s.phase = Phase::Stopping);
                if let Some(t) = net_task.take() {
                    // net_loop sees the same stop signal, tells the server, and returns.
                    let _ = tokio::time::timeout(Duration::from_secs(3), t).await;
                }
                break Ok(());
            }
        }
    };

    ticker.abort();
    if let Some(hub) = &studio {
        hub.detach_program();
    }
    let _ = child.kill().await;
    if let Some(mut a) = audio {
        a.stop();
    }
    outcome
}
