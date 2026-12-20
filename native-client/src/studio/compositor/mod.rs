//! Lays the sources out into the program picture, on its own thread, paced by the clock.
//!
//! Each tick takes the newest frame of every source (whatever rate the cameras and the network
//! deliver), so a stalled source freezes its own tile, never the program. Scaling uses SIMD
//! resampling; buffers are recycled so a tick allocates nothing in steady state.

mod layout;
mod render;
mod text;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::error::TrySendError;

use crate::platform::timing::HighResTimer;
use crate::studio::{Canvas, Frame, Hub, SourceId, lock};
pub use layout::{Layout, Scene, Tile, tiles};
use render::Renderer;

/// The program picture for the encoder, at the program frame rate.
pub(crate) struct ProgramTap {
    pub(crate) tx: tokio::sync::mpsc::Sender<crate::studio::ProgramFrame>,
    /// Timeline position of the next frame; skips forward if this thread falls behind, so
    /// the encoder can repeat frames and stay in step with audio.
    pub(crate) next_seq: u64,
}

pub struct Compositor {
    pub canvas: Canvas,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Compositor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Size of the picture sent back to the guest.
const RETURN_W: u32 = 640;
const RETURN_H: u32 = 360;

impl Compositor {
    pub fn start(hub: Arc<Hub>, canvas: Canvas) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let thread = std::thread::Builder::new()
            .name("streamxt-compositor".into())
            .spawn(move || run(hub, canvas, stop_t))
            .expect("compositor thread");
        Self { canvas, stop, thread: Some(thread) }
    }
}

fn run(hub: Arc<Hub>, canvas: Canvas, stop: Arc<AtomicBool>) {
    let _timer = HighResTimer::new();
    let period = Duration::from_secs_f64(1.0 / canvas.fps.max(1) as f64);
    let mut program = Renderer::new(canvas.width, canvas.height);
    let mut ret = Renderer::new(RETURN_W, RETURN_H);
    let mut pool: Vec<Arc<Frame>> = Vec::new();
    let mut ret_pool: Vec<Arc<Frame>> = Vec::new();
    let ret_every = (canvas.fps / 30).max(1) as u64; // the guest gets ~30 fps at most
    let mut tick: u64 = 0;
    let mut next = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        let late = (Instant::now().saturating_duration_since(next).as_secs_f64() / period.as_secs_f64()) as u64;
        next += period * (1 + late as u32);
        tick += 1 + late;

        let scene = hub.scene();
        let frames = SourceId::ALL.map(|id| hub.frame(id));

        let mut buf = take_buffer(&mut pool, (canvas.width * canvas.height * 4) as usize);
        program.render(&mut buf, &scene, &frames);
        let frame = Arc::new(Frame { width: canvas.width, height: canvas.height, rgba: buf });
        keep(&mut pool, &frame);
        {
            let mut p = lock(&hub.video_taps.preview);
            p.0 += 1;
            p.1 = Some(frame.clone());
        }
        {
            let mut tap = lock(&hub.video_taps.program);
            if let Some(t) = tap.as_mut() {
                match t.tx.try_send((t.next_seq, frame)) {
                    Ok(()) | Err(TrySendError::Full(_)) => t.next_seq += 1 + late,
                    Err(TrySendError::Closed(_)) => *tap = None,
                }
            }
        }

        if tick % ret_every == 0 || late > 0 {
            let mut tap = lock(&hub.video_taps.ret);
            if let Some(tx) = tap.as_ref() {
                // Everything but the guest themselves; a shared screen stays the main picture.
                let mut present = scene.present;
                present[SourceId::Guest.index()] = false;
                let screen = present[SourceId::Screen.index()];
                let local = Scene {
                    layout: if screen { Layout::Pip(SourceId::Screen) } else { Layout::Grid },
                    present,
                    names: Default::default(),
                    show_names: false,
                };
                let mut buf = take_buffer(&mut ret_pool, (RETURN_W * RETURN_H * 4) as usize);
                ret.render(&mut buf, &local, &frames);
                let f = Arc::new(Frame { width: RETURN_W, height: RETURN_H, rgba: buf });
                keep(&mut ret_pool, &f);
                if let Err(TrySendError::Closed(_)) = tx.try_send(f) {
                    *tap = None;
                }
            }
        }
    }
}

/// A buffer of `len` bytes, reused from a frame nobody holds any more when possible.
fn take_buffer(pool: &mut Vec<Arc<Frame>>, len: usize) -> Vec<u8> {
    if let Some(pos) = pool.iter().position(|f| Arc::strong_count(f) == 1)
        && let Ok(f) = Arc::try_unwrap(pool.swap_remove(pos))
        && f.rgba.len() == len
    {
        return f.rgba;
    }
    vec![0u8; len]
}

fn keep(pool: &mut Vec<Arc<Frame>>, frame: &Arc<Frame>) {
    pool.push(frame.clone());
    if pool.len() > 8 {
        pool.remove(0);
    }
}
