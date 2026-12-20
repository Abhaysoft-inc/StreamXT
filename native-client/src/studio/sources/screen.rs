//! Screen sharing: one display captured into the hub as [`SourceId::Screen`].
//!
//! Desktop Duplication (ddagrab) copies the screen on the GPU and costs almost nothing; GDI
//! capture is the fallback for machines where it is missing (some VMs and remote sessions).
//! The picture is scaled to fit the canvas inside FFmpeg, so the compositor never handles
//! more pixels than it shows.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::capture::pump;
use crate::platform::display::Display;
use crate::platform::ffmpeg;
use crate::studio::{Hub, SourceId, lock};

const FPS: u32 = 30;

/// A running screen capture. Dropping it stops sharing.
pub struct ScreenFeed {
    pub display: Display,
    /// Frames delivered in the last second.
    pub fps: Arc<AtomicU32>,
    /// Why the screen is not coming through, if it isn't.
    pub problem: Arc<Mutex<Option<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ScreenFeed {
    fn drop(&mut self) {
        self.task.abort(); // the ffmpeg child is kill_on_drop
    }
}

impl ScreenFeed {
    /// Captures `display`, scaled to fit within `max` (the canvas size).
    pub fn start(ff: &Path, display: Display, max: (u32, u32), hub: Arc<Hub>, rt: &tokio::runtime::Handle) -> Self {
        let fps = Arc::new(AtomicU32::new(0));
        let problem = Arc::new(Mutex::new(None));
        let task = rt.spawn(run(ff.to_path_buf(), display, max, hub, fps.clone(), problem.clone()));
        Self { display, fps, problem, task }
    }
}

/// The largest even size with the display's aspect ratio that fits in `max`.
pub fn fit(display: Display, max: (u32, u32)) -> (u32, u32) {
    let (dw, dh) = (display.width.max(2) as f64, display.height.max(2) as f64);
    let scale = (max.0 as f64 / dw).min(max.1 as f64 / dh).min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(dw * scale), even(dh * scale))
}

async fn run(
    ff: PathBuf,
    display: Display,
    max: (u32, u32),
    hub: Arc<Hub>,
    fps: Arc<AtomicU32>,
    problem: Arc<Mutex<Option<String>>>,
) {
    let (w, h) = fit(display, max);
    let mut use_gdi = false;
    let mut backoff = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        let err = capture(&ff, display, w, h, use_gdi, &hub, &fps, &problem).await;
        fps.store(0, Ordering::Relaxed);
        hub.set_frame(SourceId::Screen, None);
        let quick = started.elapsed() < Duration::from_secs(3);
        if quick && !use_gdi {
            // Desktop Duplication is unavailable here: switch to GDI and retry at once.
            use_gdi = true;
            continue;
        }
        *lock(&problem) = Some(if err.is_empty() { "Screen capture stopped".into() } else { err });
        if !quick {
            backoff = Duration::from_secs(1);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

#[allow(clippy::too_many_arguments)]
async fn capture(
    ff: &Path,
    display: Display,
    w: u32,
    h: u32,
    gdi: bool,
    hub: &Hub,
    fps: &AtomicU32,
    problem: &Mutex<Option<String>>,
) -> String {
    let mut args: Vec<String> =
        ["-hide_banner", "-nostdin", "-loglevel", "error"].iter().map(|s| s.to_string()).collect();
    let scale = format!("scale={w}:{h}:flags=bilinear,format=rgba");
    if gdi {
        // GDI sees the whole desktop; scaling it is still right for a single screen.
        args.extend(
            ["-f", "gdigrab", "-framerate", &FPS.to_string(), "-draw_mouse", "1", "-i", "desktop"].map(String::from),
        );
        args.extend(["-vf".into(), scale]);
    } else {
        let graph =
            format!("ddagrab=output_idx={}:framerate={FPS}:draw_mouse=1,hwdownload,format=bgra,{scale}", display.index);
        args.extend(["-f".into(), "lavfi".into(), "-i".into(), graph]);
    }
    args.extend(["-an", "-f", "rawvideo", "pipe:1"].map(String::from));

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
    pump(child, w, h, hub, SourceId::Screen, fps, problem).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_inside_the_canvas_keeping_shape() {
        let d = |w, h| Display { index: 0, width: w, height: h };
        assert_eq!(fit(d(1920, 1080), (1280, 720)), (1280, 720));
        assert_eq!(fit(d(2560, 1600), (1280, 720)), (1152, 720));
        assert_eq!(fit(d(3440, 1440), (1920, 1080)), (1920, 804));
        // Never upscaled.
        assert_eq!(fit(d(1366, 768), (1920, 1080)), (1366, 768));
    }
}
