use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::UdpSocket;
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

#[derive(Clone)]
pub struct DecodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub updated_at_ms: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrackMediaKind {
    Video,
    Audio,
}

pub struct RtpDecoderHandle {
    pub udp_socket: Arc<UdpSocket>,
    pub target_addr: std::net::SocketAddr,
    stop_flag: Arc<AtomicBool>,
    sdp_path: PathBuf,
}

impl Drop for RtpDecoderHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.sdp_path);
    }
}

pub type SharedVideoSlot = Arc<RwLock<Option<Arc<DecodedVideoFrame>>>>;
pub type SharedAudioBuffer = Arc<Mutex<VecDeque<i16>>>;

/// Spawns a lightweight FFmpeg child process reading RTP over loopback UDP via an SDP file,
/// emitting either YUV4MPEG2 (`yuv4mpegpipe`) frames into `video_slot` or 44.1kHz stereo PCM
/// into `audio_buf`. Supports VP8, VP9, H264, and Opus without native C/SYS crate dependencies.
pub async fn spawn_rtp_decoder(
    ffmpeg_path: &str,
    kind: TrackMediaKind,
    payload_type: u8,
    codec_rtpmap: &str, // e.g. "VP8/90000", "H264/90000", "opus/48000/2"
    video_slot: Option<SharedVideoSlot>,
    audio_buf: Option<SharedAudioBuffer>,
) -> Result<RtpDecoderHandle, String> {
    let recv_sock = UdpSocket::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind decoder UDP port: {e}"))?;
    let target_addr = recv_sock
        .local_addr()
        .map_err(|e| format!("Failed to get decoder UDP port: {e}"))?;
    // Drop receiver handle right before launching FFmpeg on that port
    drop(recv_sock);

    let send_sock = Arc::new(
        UdpSocket::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Failed to bind RTP forwarder socket: {e}"))?,
    );

    let unique = now_ms();
    let media_line = match kind {
        TrackMediaKind::Video => format!(
            "m=video {} RTP/AVP {}\na=rtpmap:{} {}\n",
            target_addr.port(),
            payload_type,
            payload_type,
            codec_rtpmap
        ),
        TrackMediaKind::Audio => format!(
            "m=audio {} RTP/AVP {}\na=rtpmap:{} {}\n",
            target_addr.port(),
            payload_type,
            payload_type,
            codec_rtpmap
        ),
    };

    let sdp = format!(
        "v=0\no=- 0 0 IN IP4 127.0.0.1\ns=StreamXT-Track\nc=IN IP4 127.0.0.1\nt=0 0\n{media_line}"
    );

    let sdp_path = std::env::temp_dir().join(format!(
        "streamxt-track-{}-{}-{}.sdp",
        target_addr.port(),
        unique,
        if kind == TrackMediaKind::Video { "v" } else { "a" }
    ));
    std::fs::write(&sdp_path, sdp.as_bytes())
        .map_err(|e| format!("Failed to write temp SDP: {e}"))?;

    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-protocol_whitelist".to_string(),
        "file,udp,rtp".to_string(),
        "-fflags".to_string(),
        "nobuffer+discardcorrupt".to_string(),
        "-flags".to_string(),
        "low_delay".to_string(),
        "-analyzeduration".to_string(),
        "100000".to_string(),
        "-probesize".to_string(),
        "16384".to_string(),
        "-i".to_string(),
        sdp_path.to_string_lossy().to_string(),
    ];

    match kind {
        TrackMediaKind::Video => {
            args.extend([
                "-an".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-f".into(),
                "yuv4mpegpipe".into(),
                "pipe:1".into(),
            ]);
        }
        TrackMediaKind::Audio => {
            args.extend([
                "-vn".into(),
                "-acodec".into(),
                "pcm_s16le".into(),
                "-ar".into(),
                "44100".into(),
                "-ac".into(),
                "2".into(),
                "-f".into(),
                "s16le".into(),
                "pipe:1".into(),
            ]);
        }
    }

    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn track decoder FFmpeg: {e}"))?;

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_reader = stop_flag.clone();

    tokio::spawn(async move {
        let mut err_lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = err_lines.next_line().await {
            if !line.trim().is_empty() {
                warn!("[rtp-decoder] {}", line.trim());
            }
        }
    });

    tokio::spawn(async move {
        match kind {
            TrackMediaKind::Video => {
                if let Some(slot) = video_slot {
                    read_y4m_loop(stdout, slot, &stop_reader).await;
                }
            }
            TrackMediaKind::Audio => {
                if let Some(buf) = audio_buf {
                    read_pcm_loop(stdout, buf, &stop_reader).await;
                }
            }
        }
        let _ = child.kill().await;
    });

    info!(
        "[rtp-decoder] Started {:?} decoder ({}) on udp://127.0.0.1:{}",
        if kind == TrackMediaKind::Video {
            "video"
        } else {
            "audio"
        },
        codec_rtpmap,
        target_addr.port()
    );

    Ok(RtpDecoderHandle {
        udp_socket: send_sock,
        target_addr,
        stop_flag,
        sdp_path,
    })
}

async fn read_y4m_loop(
    stdout: tokio::process::ChildStdout,
    slot: SharedVideoSlot,
    stop: &AtomicBool,
) {
    let mut reader = BufReader::new(stdout);
    let mut header = String::new();
    if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
        return;
    }

    let (mut cur_w, mut cur_h) = parse_y4m_dimensions(&header).unwrap_or((1280, 720));
    let mut logged_first = false;

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut frame_line = String::new();
        let n = reader.read_line(&mut frame_line).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        if !frame_line.starts_with("FRAME") {
            continue;
        }
        if let Some((w, h)) = parse_y4m_dimensions(&frame_line) {
            cur_w = w;
            cur_h = h;
        }
        let y_len = (cur_w * cur_h) as usize;
        let uv_len = y_len / 4;
        let total = y_len + uv_len * 2;
        if total == 0 {
            continue;
        }

        let mut i420 = vec![0u8; total];
        if reader.read_exact(&mut i420).await.is_err() {
            break;
        }

        let rgba = i420_to_rgba(&i420, cur_w as usize, cur_h as usize);
        if !logged_first {
            logged_first = true;
            info!("[rtp-decoder] Decoded first video frame: {}x{}", cur_w, cur_h);
        }
        let frame = Arc::new(DecodedVideoFrame {
            width: cur_w,
            height: cur_h,
            rgba,
            updated_at_ms: now_ms(),
        });
        *slot.write().await = Some(frame);
    }
}

async fn read_pcm_loop(
    mut stdout: tokio::process::ChildStdout,
    buf: SharedAudioBuffer,
    stop: &AtomicBool,
) {
    // 10ms stereo 44.1kHz = 441 * 2 = 882 samples = 1764 bytes
    let mut chunk = vec![0u8; 3528];
    const MAX_SAMPLES: usize = 44100 / 5 * 2; // Cap buffer at 200ms (~17,640 samples) to bound latency

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match stdout.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let even = n & !1;
                let mut q = buf.lock().await;
                for pair in chunk[..even].chunks_exact(2) {
                    q.push_back(i16::from_le_bytes([pair[0], pair[1]]));
                }
                while q.len() > MAX_SAMPLES {
                    q.pop_front();
                }
            }
        }
    }
}

fn parse_y4m_dimensions(line: &str) -> Option<(u32, u32)> {
    let mut w = None;
    let mut h = None;
    for tok in line.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('W') {
            w = rest.parse::<u32>().ok();
        } else if let Some(rest) = tok.strip_prefix('H') {
            h = rest.parse::<u32>().ok();
        }
    }
    match (w, h) {
        (Some(ww), Some(hh)) if ww > 0 && hh > 0 => Some((ww, hh)),
        _ => None,
    }
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn i420_to_rgba(i420: &[u8], w: usize, h: usize) -> Vec<u8> {
    let y_plane = &i420[..w * h];
    let uv_w = w / 2;
    let uv_h = h / 2;
    let u_plane = &i420[w * h..w * h + uv_w * uv_h];
    let v_plane = &i420[w * h + uv_w * uv_h..];

    let mut rgba = vec![255u8; w * h * 4];
    for y in 0..h {
        let y_row = y * w;
        let uv_row = (y >> 1) * uv_w;
        for x in 0..w {
            let y_val = y_plane[y_row + x] as i32;
            let uv_idx = uv_row + (x >> 1);
            let u_val = u_plane[uv_idx] as i32 - 128;
            let v_val = v_plane[uv_idx] as i32 - 128;

            let c = y_val - 16;
            let r = clamp_u8((298 * c + 409 * v_val + 128) >> 8);
            let g = clamp_u8((298 * c - 100 * u_val - 208 * v_val + 128) >> 8);
            let b = clamp_u8((298 * c + 516 * u_val + 128) >> 8);

            let out = (y_row + x) * 4;
            rgba[out] = r;
            rgba[out + 1] = g;
            rgba[out + 2] = b;
            rgba[out + 3] = 255;
        }
    }
    rgba
}
