//! Webcams through FFmpeg's DirectShow input, delivered as RGBA frames.
//!
//! The mode is chosen to cost the CPU as little as possible: the biggest size up to 720p that
//! still gives ~30 fps, raw pixels (no decoding) when the camera offers them at that rate,
//! else MJPEG. The camera runs at its own size; the compositor scales it into the layout.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::capture::pump;
use crate::studio::{Hub, SourceId, lock};

use crate::platform::ffmpeg;

/// Names of the video capture devices DirectShow knows about.
pub async fn list_cameras(ff: &Path) -> Vec<String> {
    let args: Vec<String> = ["-hide_banner", "-nostdin", "-list_devices", "true", "-f", "dshow", "-i", "dummy"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let Ok((_, log)) = ffmpeg::run_capture_stderr(ff, &args, Duration::from_secs(8)).await else {
        return Vec::new();
    };
    parse_device_list(&log)
}

fn parse_device_list(log: &str) -> Vec<String> {
    log.lines()
        .filter(|l| l.trim_end().ends_with("(video)"))
        .filter_map(|l| {
            let start = l.find('"')? + 1;
            let end = start + l[start..].find('"')?;
            Some(l[start..end].to_string())
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
struct Mode {
    /// `-vcodec mjpeg` or `-pixel_format yuyv422` style input options.
    input: (&'static str, String),
    width: u32,
    height: u32,
    fps: f32,
}

async fn best_mode(ff: &Path, device: &str) -> Option<Mode> {
    let args: Vec<String> =
        ["-hide_banner", "-nostdin", "-f", "dshow", "-list_options", "true", "-i", &format!("video={device}")]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let (_, log) = ffmpeg::run_capture_stderr(ff, &args, Duration::from_secs(8)).await.ok()?;
    pick_mode(&parse_modes(&log), 720)
}

fn parse_modes(log: &str) -> Vec<Mode> {
    let mut modes = Vec::new();
    for line in log.lines() {
        let input = if let Some(p) = line.split("pixel_format=").nth(1) {
            ("-pixel_format", p.split_whitespace().next().unwrap_or("").to_string())
        } else if let Some(c) = line.split("vcodec=").nth(1) {
            ("-vcodec", c.split_whitespace().next().unwrap_or("").to_string())
        } else {
            continue;
        };
        // "... max s=1280x720 fps=30"
        let Some(max) = line.split("max ").nth(1) else { continue };
        let mut size = None;
        let mut fps = None;
        for tok in max.split_whitespace() {
            if let Some(s) = tok.strip_prefix("s=") {
                size = s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            } else if let Some(f) = tok.strip_prefix("fps=") {
                fps = f.parse::<f32>().ok();
            }
        }
        if let (Some((width, height)), Some(fps)) = (size, fps) {
            modes.push(Mode { input, width, height, fps });
        }
    }
    modes
}

fn pick_mode(modes: &[Mode], max_height: u32) -> Option<Mode> {
    let usable = |m: &&Mode| m.fps >= 24.0 && m.height <= max_height && !m.input.1.is_empty();
    modes
        .iter()
        .filter(usable)
        .max_by(|a, b| {
            let key = |m: &Mode| (m.height, m.fps.min(30.0) as u32, m.input.0 == "-pixel_format");
            key(a).cmp(&key(b))
        })
        .cloned()
}

/// A running camera. Dropping it stops capture.
pub struct CameraFeed {
    pub device: String,
    /// Frames delivered in the last second.
    pub fps: Arc<AtomicU32>,
    /// Why the camera is not delivering, if it isn't.
    pub problem: Arc<Mutex<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for CameraFeed {
    fn drop(&mut self) {
        self.task.abort(); // the ffmpeg child is kill_on_drop
    }
}

impl CameraFeed {
    pub fn start(ff: &Path, device: &str, hub: Arc<Hub>, id: SourceId, rt: &tokio::runtime::Handle) -> Self {
        let fps = Arc::new(AtomicU32::new(0));
        let problem = Arc::new(Mutex::new(None));
        let task = rt.spawn(run(ff.to_path_buf(), device.to_string(), hub, id, fps.clone(), problem.clone()));
        Self { device: device.to_string(), fps, problem, task }
    }
}

async fn run(
    ff: PathBuf,
    device: String,
    hub: Arc<Hub>,
    id: SourceId,
    fps: Arc<AtomicU32>,
    problem: Arc<Mutex<Option<String>>>,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let mode = best_mode(&ff, &device).await;
        let started = Instant::now();
        let err = capture(&ff, &device, mode.as_ref(), &hub, id, &fps, &problem).await;
        fps.store(0, Ordering::Relaxed);
        hub.set_frame(id, None);
        *lock(&problem) = Some(err);
        if started.elapsed() > Duration::from_secs(10) {
            backoff = Duration::from_secs(1);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

/// Runs one capture process until it ends; returns why it ended.
async fn capture(
    ff: &Path,
    device: &str,
    mode: Option<&Mode>,
    hub: &Hub,
    id: SourceId,
    fps: &AtomicU32,
    problem: &Mutex<Option<String>>,
) -> String {
    let mut args: Vec<String> =
        ["-hide_banner", "-nostdin", "-loglevel", "error", "-fflags", "nobuffer", "-f", "dshow"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    args.extend(["-rtbufsize".into(), "64M".into()]);
    // Without a known mode, let the camera pick and normalise to 720p ourselves.
    let (width, height, filter) = match mode {
        Some(m) => {
            args.extend([m.input.0.to_string(), m.input.1.clone()]);
            args.extend(["-video_size".into(), format!("{}x{}", m.width, m.height)]);
            args.extend(["-framerate".into(), format!("{}", m.fps.min(30.0).round())]);
            (m.width, m.height, "format=rgba".to_string())
        }
        None => {
            (1280, 720, "scale=1280:720:force_original_aspect_ratio=increase,crop=1280:720,format=rgba".to_string())
        }
    };
    args.extend(["-i".into(), format!("video={device}")]);
    args.extend(["-an".into(), "-vf".into(), filter, "-f".into(), "rawvideo".into(), "pipe:1".into()]);

    let child = match ffmpeg::command(ff)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return format!("cannot start FFmpeg: {e}"),
    };
    let msg = pump(child, width, height, hub, id, fps, problem).await;
    if msg.contains("I/O error") || msg.contains("Could not run graph") || msg.contains("busy") {
        "The camera is in use by another app".into()
    } else if msg.is_empty() {
        "The camera stopped".into()
    } else {
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_list() {
        let log = r#"[in#0 @ 0000] "Chicony USB2.0 Camera" (video)
[in#0 @ 0000]   Alternative name "@device_pnp_\\?\usb"
[in#0 @ 0000] "OBS Virtual Camera" (none)
[in#0 @ 0000] "Microphone (Realtek(R) Audio)" (audio)"#;
        assert_eq!(parse_device_list(log), vec!["Chicony USB2.0 Camera".to_string()]);
    }

    #[test]
    fn picks_cheapest_usable_mode() {
        let log = "\
[in] pixel_format=yuyv422  min s=1280x720 fps=10 max s=1280x720 fps=10
[in] pixel_format=yuyv422  min s=640x480 fps=30 max s=640x480 fps=30
[in] vcodec=mjpeg  min s=1280x720 fps=30 max s=1280x720 fps=30
[in] vcodec=mjpeg  min s=1920x1080 fps=30 max s=1920x1080 fps=30
[in] vcodec=mjpeg  min s=640x480 fps=30 max s=640x480 fps=30";
        let m = pick_mode(&parse_modes(log), 720).unwrap();
        assert_eq!((m.input.1.as_str(), m.width, m.height), ("mjpeg", 1280, 720));
        // Same size and rate: raw beats MJPEG (no decode).
        let m = pick_mode(&parse_modes(log), 480).unwrap();
        assert_eq!((m.input.1.as_str(), m.width), ("yuyv422", 640));
    }
}
