//! Finding and opening sound devices through cpal.

use crate::activity;
use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[derive(Clone, Debug)]
pub enum DeviceChoice {
    Default,
    None,
    /// Case-insensitive substring of the device name.
    Named(String),
}

impl DeviceChoice {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "default" => Self::Default,
            "none" | "off" | "no" => Self::None,
            _ => Self::Named(s.trim().to_string()),
        }
    }
}

pub fn device_name(d: &cpal::Device) -> String {
    d.description().map(|desc| desc.name().to_string()).unwrap_or_else(|_| "unknown device".into())
}

/// A device name and whether it is the system default.
pub type DeviceEntry = (String, bool);

/// `(microphones, speakers)`, each with the system default first.
pub fn list_devices() -> (Vec<DeviceEntry>, Vec<DeviceEntry>) {
    let host = cpal::default_host();
    let collect = |devices: Vec<cpal::Device>, default: Option<cpal::Device>| {
        let default_name = default.as_ref().map(device_name);
        let mut names: Vec<DeviceEntry> = devices
            .iter()
            .map(device_name)
            .map(|n| {
                let is_default = Some(&n) == default_name.as_ref();
                (n, is_default)
            })
            .collect();
        names.sort_by_key(|(_, d)| !d);
        names
    };
    let inputs = host.input_devices().map(|d| d.collect()).unwrap_or_default();
    let outputs = host.output_devices().map(|d| d.collect()).unwrap_or_default();
    (collect(inputs, host.default_input_device()), collect(outputs, host.default_output_device()))
}

pub(crate) fn pick(
    choice: &DeviceChoice,
    devices: Vec<cpal::Device>,
    default: Option<cpal::Device>,
) -> Result<Option<cpal::Device>> {
    match choice {
        DeviceChoice::None => Ok(None),
        DeviceChoice::Default => Ok(default),
        DeviceChoice::Named(want) => {
            let want_lc = want.to_lowercase();
            devices
                .into_iter()
                .find(|d| device_name(d).to_lowercase().contains(&want_lc))
                .map(Some)
                .ok_or_else(|| anyhow!("No audio device matching \"{want}\". See `streamxt devices`."))
        }
    }
}

/// What the capture thread hands the mixer for each opened device.
pub(crate) struct OpenedSource {
    pub(crate) role: &'static str,
    pub(crate) device: String,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) gain: f32,
    pub(crate) consumer: rtrb::Consumer<f32>,
    pub(crate) level: Arc<AtomicU32>,
}

pub(crate) fn open_one(
    dev: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    role: &'static str,
    gain: f32,
) -> Result<(cpal::Stream, OpenedSource)> {
    let rate = config.sample_rate();
    let channels = config.channels() as usize;
    let (producer, consumer) = rtrb::RingBuffer::<f32>::new(rate as usize * channels); // 1 s
    let level = Arc::new(AtomicU32::new(0));
    let stream_config = config.config();
    let name = device_name(dev);

    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(dev, stream_config, producer, level.clone(), role)?,
        SampleFormat::I16 => build::<i16>(dev, stream_config, producer, level.clone(), role)?,
        SampleFormat::I32 => build::<i32>(dev, stream_config, producer, level.clone(), role)?,
        SampleFormat::U16 => build::<u16>(dev, stream_config, producer, level.clone(), role)?,
        SampleFormat::I8 => build::<i8>(dev, stream_config, producer, level.clone(), role)?,
        other => return Err(anyhow!("unsupported sample format {other}")),
    };
    Ok((stream, OpenedSource { role, device: name, rate, channels, gain, consumer, level }))
}

fn build<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    mut producer: rtrb::Producer<f32>,
    level: Arc<AtomicU32>,
    role: &'static str,
) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let reported = AtomicBool::new(false);
    let stream = dev.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            // Real-time thread: no locks, no allocation. If the mixer is behind, drop samples.
            let mut peak = 0f32;
            let n = data.len().min(producer.slots());
            if let Ok(mut chunk) = producer.write_chunk_uninit(n) {
                let (a, b) = chunk.as_mut_slices();
                for (slot, s) in a.iter_mut().chain(b.iter_mut()).zip(data) {
                    let v: f32 = cpal::Sample::to_sample(*s);
                    peak = peak.max(v.abs());
                    slot.write(v);
                }
                // SAFETY: every one of the `n` slots was written above.
                unsafe { chunk.commit_all() };
            }
            let prev = f32::from_bits(level.load(Ordering::Relaxed));
            if peak > prev {
                level.store(peak.to_bits(), Ordering::Relaxed);
            }
        },
        move |err| {
            // Loopback reports a glitch whenever system audio stalls; the mixer already
            // fills such gaps with silence, so it is not worth alarming anyone about.
            if err.to_string().contains("underrun or overrun") {
                return;
            }
            if !reported.swap(true, Ordering::Relaxed) {
                activity::warn(format!("{role} audio: {err}"));
            }
        },
        None,
    )?;
    Ok(stream)
}
