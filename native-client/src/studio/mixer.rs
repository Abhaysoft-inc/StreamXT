//! The studio's always-on audio: two microphones, desktop sound and the remote guest, mixed
//! three ways.
//!
//! ```text
//!  mic 1 ─┐
//!  mic 2 ─┼─► local mix ──────────────► return feed (what the guest hears: everyone but them)
//!  desktop┘        │
//!                  └──(+ guest)───────► program (what goes live / gets recorded)
//!  guest ─────────────────────────────► monitor (the host's speakers: only the guest)
//! ```
//!
//! It runs for as long as the studio is open, so meters work before going live and the guest
//! hears the host the moment they join. The stream and the guest call attach to it as taps.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio::sync::mpsc;

use super::{AudioTaps, Hub, lock};
use crate::audio::{
    DeviceChoice, MixSource, OUT_RATE, OpenedSource, Resampler, SourceInfo, device_name, frames_for_ms, open_one, pick,
    soft_clip,
};
use crate::platform::timing::{HighResTimer, raise_thread_priority};

/// Mixer inputs whose volume the UI controls, in [`Gains`] order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Mic1 = 0,
    Mic2 = 1,
    Desktop = 2,
    Guest = 3,
}

impl Channel {
    fn of_role(role: &str) -> Self {
        match role {
            "mic2" => Self::Mic2,
            "desktop" => Self::Desktop,
            "guest" => Self::Guest,
            _ => Self::Mic1,
        }
    }
}

/// Live-adjustable volumes (f32 bits), so moving a slider never reopens a device.
#[derive(Default)]
pub struct Gains([AtomicU32; 4]);

impl Gains {
    pub fn set(&self, ch: Channel, gain: f32) {
        self.0[ch as usize].store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn get(&self, ch: Channel) -> f32 {
        f32::from_bits(self.0[ch as usize].load(Ordering::Relaxed))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StudioAudioOptions {
    pub mic1: String,
    pub mic2: String,
    pub desktop: String,
}

pub struct StudioAudio {
    stop: Arc<AtomicBool>,
    pub options: StudioAudioOptions,
    /// Opened devices (roles `mic1`, `mic2`, `desktop`) and the guest (role `guest`).
    pub sources: Vec<SourceInfo>,
    /// Name of the device the guest is played on, if it opened.
    pub monitor_device: Option<String>,
    capture_thread: Option<std::thread::JoinHandle<()>>,
    mixer_thread: Option<std::thread::JoinHandle<()>>,
}

impl StudioAudio {
    pub fn start(options: StudioAudioOptions, hub: Arc<Hub>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(Vec<OpenedSource>, Option<Monitor>)>>();

        // cpal streams are not Send everywhere, so one thread owns them for their whole life.
        let stop_cap = stop.clone();
        let opts = options.clone();
        let capture_thread = std::thread::Builder::new()
            .name("streamxt-studio-audio".into())
            .spawn(move || {
                let mut streams = Vec::new();
                let opened = open_devices(&opts, &mut streams);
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
            .context("starting audio thread")?;

        let (mut opened, monitor) = ready_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| anyhow!("Audio devices did not open within 10 s"))??;

        // The guest is just one more source, fed by the call's decoder instead of a device.
        let (guest_tx, guest_rx) = rtrb::RingBuffer::<f32>::new(OUT_RATE as usize * 2);
        opened.push(OpenedSource {
            role: "guest",
            device: "Remote guest".into(),
            rate: OUT_RATE,
            channels: 2,
            gain: 1.0,
            consumer: guest_rx,
            level: Arc::new(AtomicU32::new(0)),
        });

        let sources = opened
            .iter()
            .map(|s| SourceInfo { role: s.role, device: s.device.clone(), level: s.level.clone() })
            .collect();
        let monitor_device = monitor.as_ref().map(|m| m.device.clone());
        *lock(&hub.guest_audio) = Some(guest_tx);
        let mixer =
            StudioMixer { sources: opened.into_iter().map(MixSource::new).collect(), hub, monitor, stop: stop.clone() };
        let mixer_thread = std::thread::Builder::new()
            .name("streamxt-studio-mixer".into())
            .spawn(move || mixer.run())
            .context("starting audio mixer")?;

        Ok(Self {
            stop,
            options,
            sources,
            monitor_device,
            capture_thread: Some(capture_thread),
            mixer_thread: Some(mixer_thread),
        })
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.mixer_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.capture_thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for StudioAudio {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The host's speakers, fed with the guest's voice.
struct Monitor {
    device: String,
    rate: u32,
    producer: rtrb::Producer<f32>,
}

fn open_devices(
    opts: &StudioAudioOptions,
    streams: &mut Vec<cpal::Stream>,
) -> Result<(Vec<OpenedSource>, Option<Monitor>)> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    let mut used_inputs: Vec<String> = Vec::new();

    for (role, choice) in [("mic1", &opts.mic1), ("mic2", &opts.mic2)] {
        let inputs = host.input_devices().map(|d| d.collect()).unwrap_or_default();
        let Some(dev) = pick(&DeviceChoice::parse(choice), inputs, host.default_input_device())? else { continue };
        let name = device_name(&dev);
        if used_inputs.contains(&name) {
            continue; // the same microphone twice would just double its volume
        }
        let config = dev.default_input_config().context("reading microphone format")?;
        let (stream, src) =
            open_one(&dev, config, role, 1.0).with_context(|| format!("opening microphone \"{name}\""))?;
        used_inputs.push(name);
        streams.push(stream);
        out.push(src);
    }

    let outputs: Vec<cpal::Device> = host.output_devices().map(|d| d.collect()).unwrap_or_default();
    if let Some(dev) = pick(&DeviceChoice::parse(&opts.desktop), outputs, host.default_output_device())? {
        let config = dev.default_output_config().context("reading speaker format")?;
        let (stream, src) = open_one(&dev, config, "desktop", 1.0)
            .with_context(|| format!("opening desktop audio from \"{}\"", device_name(&dev)))?;
        streams.push(stream);
        out.push(src);
    }

    // Playing the guest is best-effort: a missing output device must not block the studio.
    let monitor = host.default_output_device().and_then(|dev| match open_monitor(&dev) {
        Ok((stream, monitor)) => {
            streams.push(stream);
            Some(monitor)
        }
        Err(e) => {
            crate::activity::warn(format!("Cannot play the guest's audio: {e:#}"));
            None
        }
    });

    for s in streams.iter() {
        s.play().context("starting audio stream")?;
    }
    Ok((out, monitor))
}

fn open_monitor(dev: &cpal::Device) -> Result<(cpal::Stream, Monitor)> {
    let config = dev.default_output_config().context("reading speaker format")?;
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    if config.sample_format() != cpal::SampleFormat::F32 {
        anyhow::bail!("speaker format {} is not supported", config.sample_format());
    }
    let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(rate as usize / 2 * 2); // 0.5 s stereo
    let prime = (rate as usize * 30 / 1000) * 2; // 30 ms before (re)starting playback
    let mut primed = false;
    let stream = dev.build_output_stream::<f32, _, _>(
        config.config(),
        move |data: &mut [f32], _| {
            if !primed && consumer.slots() >= prime {
                primed = true;
            }
            for frame in data.chunks_mut(channels.max(1)) {
                let (l, r) = if primed && consumer.slots() >= 2 {
                    (consumer.pop().unwrap_or(0.0), consumer.pop().unwrap_or(0.0))
                } else {
                    primed = false;
                    (0.0, 0.0)
                };
                match frame.len() {
                    1 => frame[0] = (l + r) * 0.5,
                    _ => {
                        frame[0] = l;
                        frame[1] = r;
                        for extra in &mut frame[2..] {
                            *extra = 0.0;
                        }
                    }
                }
            }
        },
        |_| {},
        None,
    )?;
    Ok((stream, Monitor { device: device_name(dev), rate, producer }))
}

struct StudioMixer {
    sources: Vec<MixSource>,
    hub: Arc<Hub>,
    monitor: Option<Monitor>,
    stop: Arc<AtomicBool>,
}

impl StudioMixer {
    fn run(mut self) {
        let _timer = HighResTimer::new();
        raise_thread_priority();

        // Network audio arrives in bursts, so the guest gets a deeper jitter buffer.
        let targets: Vec<(usize, usize)> = self
            .sources
            .iter()
            .map(|s| {
                if s.opened.role == "guest" {
                    (frames_for_ms(80.0), frames_for_ms(400.0))
                } else {
                    (frames_for_ms(40.0), frames_for_ms(250.0))
                }
            })
            .collect();
        let mut monitor_rs = self.monitor.as_ref().map(|m| Resampler::between(OUT_RATE, m.rate));
        let mut monitor_buf = std::collections::VecDeque::new();
        let mut frames: Vec<[f32; 2]> = Vec::new();

        let start = Instant::now();
        let mut written: u64 = 0;
        let mut local: Vec<f32> = Vec::with_capacity(OUT_RATE as usize);
        let mut guest: Vec<f32> = Vec::with_capacity(OUT_RATE as usize);
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            for (s, (target, max)) in self.sources.iter_mut().zip(&targets) {
                s.pull(*target, *max);
            }
            let due_total = (start.elapsed().as_secs_f64() * OUT_RATE as f64) as u64;
            let due = due_total.saturating_sub(written).min(OUT_RATE as u64) as usize;
            if due == 0 {
                continue;
            }
            written += due as u64;

            local.clear();
            local.resize(due * 2, 0.0);
            guest.clear();
            guest.resize(due * 2, 0.0);
            for (s, (target, _)) in self.sources.iter_mut().zip(&targets) {
                let ch = Channel::of_role(s.opened.role);
                let gain = self.hub.gains.get(ch);
                if ch == Channel::Guest {
                    s.mix_into(&mut guest, *target, gain);
                    let peak = guest.iter().fold(0f32, |m, v| m.max(v.abs()));
                    let prev = f32::from_bits(s.opened.level.load(Ordering::Relaxed));
                    if peak > prev {
                        s.opened.level.store(peak.to_bits(), Ordering::Relaxed);
                    }
                } else {
                    s.mix_into(&mut local, *target, gain);
                }
            }

            let taps: &AudioTaps = &self.hub.audio_taps;
            send_tap(&taps.ret, local.iter().copied());
            send_tap(&taps.program, local.iter().zip(&guest).map(|(a, b)| a + b));

            if let (Some(m), Some(rs)) = (self.monitor.as_mut(), monitor_rs.as_mut()) {
                frames.clear();
                frames.extend(guest.chunks_exact(2).map(|f| [f[0], f[1]]));
                monitor_buf.clear();
                rs.process(&frames, 1.0, &mut monitor_buf);
                let n = monitor_buf.len().min(m.producer.slots()) & !1;
                for v in monitor_buf.drain(..n) {
                    let _ = m.producer.push(v);
                }
            }
        }
    }
}

fn send_tap(tap: &Mutex<Option<mpsc::UnboundedSender<Bytes>>>, samples: impl Iterator<Item = f32>) {
    let mut guard = lock(tap);
    let Some(tx) = guard.as_ref() else { return };
    let mut bytes = Vec::with_capacity(4096);
    for v in samples {
        bytes.extend_from_slice(&soft_clip(v).to_le_bytes());
    }
    if tx.send(Bytes::from(bytes)).is_err() {
        *guard = None;
    }
}
