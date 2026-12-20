//! The one loop every FFmpeg-backed picture source shares: read raw RGBA frames from the child's
//! stdout into the hub.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;

use crate::platform::ffmpeg::LineReader;
use crate::studio::{Frame, Hub, SourceId, lock};

/// Reads `width`×`height` RGBA frames from the FFmpeg `child`'s stdout into the hub as
/// source `id` until it ends; returns FFmpeg's last error line. Clears `problem` on the
/// first frame and keeps `fps` up to date.
pub(crate) async fn pump(
    mut child: tokio::process::Child,
    width: u32,
    height: u32,
    hub: &Hub,
    id: SourceId,
    fps: &AtomicU32,
    problem: &Mutex<Option<String>>,
) -> String {
    let last_error = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let mut lines = LineReader::new(stderr);
        let last_error = last_error.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                *lock(&last_error) = line;
            }
        });
    }

    let mut stdout = child.stdout.take().expect("piped stdout");
    let frame_len = (width * height * 4) as usize;
    let mut spare: Option<Vec<u8>> = None;
    let mut count = 0u32;
    let mut first = true;
    let mut window = Instant::now();
    loop {
        let mut buf = spare.take().unwrap_or_else(|| vec![0u8; frame_len]);
        buf.resize(frame_len, 0);
        if stdout.read_exact(&mut buf).await.is_err() {
            break;
        }
        let old = hub.set_frame(id, Some(Arc::new(Frame { width, height, rgba: buf })));
        if first {
            first = false;
            *lock(problem) = None;
        }
        // Reuse the previous buffer once nobody else holds it: no multi-MB allocation per frame.
        spare = old.and_then(|f| Arc::try_unwrap(f).ok()).map(|f| f.rgba);
        count += 1;
        if window.elapsed() >= Duration::from_secs(1) {
            fps.store(count, Ordering::Relaxed);
            count = 0;
            window = Instant::now();
        }
    }
    let _ = child.wait().await;
    let msg = lock(&last_error).clone();
    msg
}
