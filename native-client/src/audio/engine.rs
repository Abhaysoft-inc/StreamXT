//! The screen-capture mode's audio: microphone and desktop sound mixed to 48 kHz stereo.

use super::{
    DeviceChoice, MAX_FILL_MS, MixSource, OUT_RATE, OpenedSource, TARGET_FILL_MS, device_name, frames_for_ms, open_one,
    pick, soft_clip,
};
use crate::platform::timing::{HighResTimer, raise_thread_priority};
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Clone, Debug)]
pub struct AudioOptions {
    pub mic: DeviceChoice,
    pub desktop: DeviceChoice,
    pub mic_gain: f32,
    pub desktop_gain: f32,
}

/// A captured source as the UI shows it.
pub struct SourceInfo {
    pub role: &'static str,
    pub device: String,
    pub level: Arc<AtomicU32>,
}

pub struct AudioEngine {
    stop: Arc<AtomicBool>,
    begin_at: Arc<AtomicU64>,
    epoch: Instant,
    pub sources: Vec<SourceInfo>,
    capture_thread: Option<std::thread::JoinHandle<()>>,
    mixer_thread: Option<std::thread::JoinHandle<()>>,
}

impl AudioEngine {
    /// Opens the devices and starts the mixer. PCM goes to `out` once [`begin`] is called;
    /// until then captured audio is discarded.
    pub fn start(opts: AudioOptions, out: mpsc::Sender<Bytes>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Vec<OpenedSource>>>();

        // cpal streams are not Send on every platform, so one thread owns them for their life.
        let stop_cap = stop.clone();
        let capture_thread = std::thread::Builder::new()
            .name("streamxt-audio-capture".into())
            .spawn(move || {
                let mut streams = Vec::new();
                let opened = open_sources(&opts, &mut streams);
                let ok = opened.is_ok();
                let _ = ready_tx.send(opened);
                if !ok {
                    return;
                }
                while !stop_cap.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                drop(streams);
            })
            .context("starting audio capture thread")?;

        let opened = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| anyhow!("Audio devices did not open within 10 s"))??;

        let sources = opened
            .iter()
            .map(|s| SourceInfo { role: s.role, device: s.device.clone(), level: s.level.clone() })
            .collect();

        let begin_at = Arc::new(AtomicU64::new(u64::MAX));
        let epoch = Instant::now();
        let mixer = Mixer::new(opened, out, stop.clone(), begin_at.clone(), epoch);
        let mixer_thread = std::thread::Builder::new()
            .name("streamxt-audio-mixer".into())
            .spawn(move || mixer.run())
            .context("starting audio mixer thread")?;

        Ok(Self {
            stop,
            begin_at,
            epoch,
            sources,
            capture_thread: Some(capture_thread),
            mixer_thread: Some(mixer_thread),
        })
    }

    /// Starts the PCM clock at `at` (when the first video frame was captured).
    pub fn begin(&self, at: Instant) {
        let micros = at.saturating_duration_since(self.epoch).as_micros() as u64;
        let _ = self.begin_at.compare_exchange(u64::MAX, micros, Ordering::SeqCst, Ordering::SeqCst);
    }

    pub fn has_begun(&self) -> bool {
        self.begin_at.load(Ordering::Relaxed) != u64::MAX
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.mixer_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.capture_thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn open_sources(opts: &AudioOptions, streams: &mut Vec<cpal::Stream>) -> Result<Vec<OpenedSource>> {
    let host = cpal::default_host();
    let mut out = Vec::new();

    let inputs = host.input_devices().map(|d| d.collect()).unwrap_or_default();
    if let Some(dev) = pick(&opts.mic, inputs, host.default_input_device())? {
        let config = dev.default_input_config().context("reading microphone format")?;
        let (stream, src) = open_one(&dev, config, "mic", opts.mic_gain)
            .with_context(|| format!("opening microphone \"{}\"", device_name(&dev)))?;
        streams.push(stream);
        out.push(src);
    }

    // WASAPI turns an input stream on an output device into loopback capture.
    let outputs = host.output_devices().map(|d| d.collect()).unwrap_or_default();
    if let Some(dev) = pick(&opts.desktop, outputs, host.default_output_device())? {
        let config = dev.default_output_config().context("reading speaker format")?;
        let (stream, src) = open_one(&dev, config, "desktop", opts.desktop_gain)
            .with_context(|| format!("opening desktop audio from \"{}\"", device_name(&dev)))?;
        streams.push(stream);
        out.push(src);
    }

    for s in streams.iter() {
        s.play().context("starting audio stream")?;
    }
    Ok(out)
}

struct Mixer {
    sources: Vec<MixSource>,
    out: mpsc::Sender<Bytes>,
    stop: Arc<AtomicBool>,
    begin_at: Arc<AtomicU64>,
    epoch: Instant,
}

impl Mixer {
    fn new(
        opened: Vec<OpenedSource>,
        out: mpsc::Sender<Bytes>,
        stop: Arc<AtomicBool>,
        begin_at: Arc<AtomicU64>,
        epoch: Instant,
    ) -> Self {
        let sources = opened.into_iter().map(MixSource::new).collect();
        Self { sources, out, stop, begin_at, epoch }
    }

    fn run(mut self) {
        let _timer = HighResTimer::new();
        raise_thread_priority();

        let target = frames_for_ms(TARGET_FILL_MS);
        let max = frames_for_ms(MAX_FILL_MS);

        // Discard audio until the first video frame exists.
        let start = loop {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            for s in &mut self.sources {
                let n = s.opened.consumer.slots();
                if let Ok(c) = s.opened.consumer.read_chunk(n) {
                    c.commit_all();
                }
            }
            let at = self.begin_at.load(Ordering::Relaxed);
            if at != u64::MAX {
                break self.epoch + Duration::from_micros(at);
            }
            std::thread::sleep(Duration::from_millis(2));
        };

        let mut written: u64 = 0;
        let mut mix: Vec<f32> = Vec::with_capacity(OUT_RATE as usize);
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));

            for s in &mut self.sources {
                s.pull(target, max);
            }

            let due_total = (start.elapsed().as_secs_f64() * OUT_RATE as f64) as u64;
            // Never skip time (that would desync from video); after a long stall, catch up
            // at most a second per tick.
            let due = due_total.saturating_sub(written).min(OUT_RATE as u64) as usize;
            if due == 0 {
                continue;
            }

            mix.clear();
            mix.resize(due * 2, 0.0);
            for s in &mut self.sources {
                let gain = s.opened.gain;
                s.mix_into(&mut mix, target, gain);
            }
            let mut bytes = Vec::with_capacity(mix.len() * 4);
            for v in &mix {
                bytes.extend_from_slice(&soft_clip(*v).to_le_bytes());
            }
            if self.out.blocking_send(Bytes::from(bytes)).is_err() {
                return; // FFmpeg is gone
            }
            written += due as u64;
        }
    }
}
