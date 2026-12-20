//! What the guest sees and hears of the studio: a return picture and mix-minus audio sent back.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use webrtc::track::track_local::TrackLocalWriter;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;

use crate::platform::ffmpeg;
use crate::studio::Hub;

/// What the guest sees and hears: the local cameras (640×360 H.264) and microphones (Opus).
pub(super) struct ReturnFeed {
    pub(super) tasks: Vec<tokio::task::JoinHandle<()>>,
    pub(super) hub: Arc<Hub>,
}

impl Drop for ReturnFeed {
    fn drop(&mut self) {
        self.hub.detach_return();
        for t in &self.tasks {
            t.abort(); // ffmpeg children are kill_on_drop
        }
    }
}

impl ReturnFeed {
    pub(super) fn start(
        ff: &Path,
        hub: Arc<Hub>,
        audio: Arc<TrackLocalStaticRTP>,
        video: Arc<TrackLocalStaticRTP>,
    ) -> Result<Self> {
        let (mut frames, mut pcm) = hub.attach_return();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let video_args = s(&[
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "640x360",
            "-framerate",
            "30",
            "-i",
            "pipe:0",
            "-an",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "baseline",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "60",
            "-b:v",
            "700k",
            "-maxrate",
            "700k",
            "-bufsize",
            "350k",
            "-x264-params",
            "repeat-headers=1",
        ]);
        let audio_args = s(&[
            "-f",
            "f32le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-i",
            "pipe:0",
            "-vn",
            "-c:a",
            "libopus",
            "-b:a",
            "64k",
            "-application",
            "voip",
            "-frame_duration",
            "20",
        ]);

        let mut tasks = Vec::new();
        let (vt, vin) = rtp_encoder(ff, video_args, video)?;
        tasks.extend(vt);
        let (at, ain) = rtp_encoder(ff, audio_args, audio)?;
        tasks.extend(at);

        tasks.push(tokio::spawn(async move {
            let mut stdin = vin;
            while let Some(f) = frames.recv().await {
                if stdin.write_all(&f.rgba).await.is_err() {
                    break;
                }
            }
        }));
        tasks.push(tokio::spawn(async move {
            let mut stdin = ain;
            while let Some(chunk) = pcm.recv().await {
                if stdin.write_all(&chunk).await.is_err() {
                    break;
                }
            }
        }));
        Ok(Self { tasks, hub })
    }
}

/// Starts an FFmpeg that encodes stdin to RTP on a loopback port, and forwards those packets
/// into `track`. Returns the tasks and FFmpeg's stdin.
pub(super) fn rtp_encoder(
    ff: &Path,
    mut args: Vec<String>,
    track: Arc<TrackLocalStaticRTP>,
) -> Result<(Vec<tokio::task::JoinHandle<()>>, tokio::process::ChildStdin)> {
    let sock = std::net::UdpSocket::bind("127.0.0.1:0")?;
    sock.set_nonblocking(true)?;
    let port = sock.local_addr()?.port();
    let sock = UdpSocket::from_std(sock)?;
    let mut full = vec!["-hide_banner".to_string(), "-nostdin".into(), "-loglevel".into(), "error".into()];
    full.append(&mut args);
    full.extend(["-f".into(), "rtp".into(), format!("rtp://127.0.0.1:{port}?pkt_size=1200")]);
    let mut child = ffmpeg::command(ff)
        .args(&full)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the return-feed encoder")?;
    let stdin = child.stdin.take().expect("piped stdin");
    let forward = tokio::spawn(async move {
        let _child = child; // killed when this task ends
        let mut buf = vec![0u8; 1600];
        loop {
            let Ok(n) = sock.recv(&mut buf).await else { break };
            // Errors here just mean the guest is not connected yet; keep going.
            let _ = track.write(&buf[..n]).await;
        }
    });
    Ok((vec![forward], stdin))
}
