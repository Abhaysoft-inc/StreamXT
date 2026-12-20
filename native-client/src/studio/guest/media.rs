//! The guest's media: RTP in from the call, decoded by FFmpeg into the hub and the mixer.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::net::UdpSocket;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::track::track_remote::TrackRemote;
use webrtc::util::Marshal;

use crate::platform::ffmpeg::{self, LineReader};
use crate::studio::{Frame, Hub, SourceId, lock};

/// Size the guest's video is decoded to (cover-cropped to 16:9).
use super::{GUEST_H, GUEST_W};

/// Feeds one incoming track to an FFmpeg decoder until the call ends.
pub(super) async fn receive(
    ff: &Path,
    track: Arc<TrackRemote>,
    hub: Arc<Hub>,
    stop: Arc<AtomicBool>,
    pc: Weak<RTCPeerConnection>,
) -> Result<()> {
    let codec = track.codec();
    let pt = codec.payload_type;
    let is_audio = codec.capability.mime_type.to_lowercase().contains("opus");
    let (media, out): (String, Vec<&str>) = if is_audio {
        (
            format!("m=audio {{port}} RTP/AVP {pt}\na=rtpmap:{pt} opus/48000/2\n"),
            vec!["-vn", "-f", "f32le", "-ar", "48000", "-ac", "2", "pipe:1"],
        )
    } else {
        (
            format!("m=video {{port}} RTP/AVP {pt}\na=rtpmap:{pt} H264/90000\na=fmtp:{pt} packetization-mode=1\n"),
            vec![
                "-an",
                "-vf",
                "scale=1280:720:force_original_aspect_ratio=increase,crop=1280:720,format=rgba",
                "-f",
                "rawvideo",
                "pipe:1",
            ],
        )
    };

    // FFmpeg reads RTP from a loopback port described by an SDP file.
    let port = UdpSocket::bind("127.0.0.1:0").await?.local_addr()?.port();
    let sdp = format!(
        "v=0\no=- 0 0 IN IP4 127.0.0.1\ns=StreamXT guest\nc=IN IP4 127.0.0.1\nt=0 0\n{}",
        media.replace("{port}", &port.to_string())
    );
    let sdp_path = std::env::temp_dir().join(format!("streamxt-guest-{}-{port}.sdp", std::process::id()));
    std::fs::write(&sdp_path, sdp)?;
    let _cleanup = TempFile(sdp_path.clone());

    let mut args: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file,udp,rtp",
        "-fflags",
        "nobuffer+discardcorrupt",
        "-flags",
        "low_delay",
        "-analyzeduration",
        "100000",
        "-probesize",
        "32768",
        "-i",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(sdp_path.to_string_lossy().into_owned());
    args.extend(out.iter().map(|s| s.to_string()));
    let mut child = ffmpeg::command(ff)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting the guest decoder")?;
    {
        let mut lines = LineReader::new(child.stderr.take().expect("piped stderr"));
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    }
    let mut stdout = child.stdout.take().expect("piped stdout");

    // Network → decoder.
    let fwd = UdpSocket::bind("127.0.0.1:0").await?;
    let target = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let stop_fwd = stop.clone();
    let track_fwd = track.clone();
    let forward = tokio::spawn(async move {
        while !stop_fwd.load(Ordering::Relaxed) {
            match track_fwd.read_rtp().await {
                Ok((pkt, _)) => {
                    if let Ok(raw) = pkt.marshal() {
                        let _ = fwd.send_to(&raw, target).await;
                    }
                }
                Err(_) => break,
            }
        }
    });

    // Keyframe requests: right away (so the picture appears fast) and now and then after.
    if !is_audio {
        let (ssrc, stop_pli) = (track.ssrc(), stop.clone());
        tokio::spawn(async move {
            let mut delays = [50u64, 300, 900].into_iter();
            while !stop_pli.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(delays.next().unwrap_or(3000))).await;
                let Some(pc) = pc.upgrade() else { break };
                let _ = pc.write_rtcp(&[Box::new(PictureLossIndication { sender_ssrc: 0, media_ssrc: ssrc })]).await;
            }
        });
    }

    // Decoder → studio.
    if is_audio {
        let mut buf = vec![0u8; 3840];
        while !stop.load(Ordering::Relaxed) {
            let n = match stdout.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut guard = lock(&hub.guest_audio);
            if let Some(p) = guard.as_mut() {
                for s in buf[..n - n % 4].chunks_exact(4) {
                    if p.push(f32::from_le_bytes([s[0], s[1], s[2], s[3]])).is_err() {
                        break;
                    }
                }
            }
        }
    } else {
        let len = (GUEST_W * GUEST_H * 4) as usize;
        let mut spare: Option<Vec<u8>> = None;
        while !stop.load(Ordering::Relaxed) {
            let mut buf = spare.take().unwrap_or_else(|| vec![0u8; len]);
            if stdout.read_exact(&mut buf).await.is_err() {
                break;
            }
            let old =
                hub.set_frame(SourceId::Guest, Some(Arc::new(Frame { width: GUEST_W, height: GUEST_H, rgba: buf })));
            spare = old.and_then(|f| Arc::try_unwrap(f).ok()).map(|f| f.rgba).filter(|b| b.len() == len);
        }
    }
    forward.abort();
    let _ = child.kill().await;
    Ok(())
}

pub(super) struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
