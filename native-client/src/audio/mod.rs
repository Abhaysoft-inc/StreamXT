//! Native audio: microphone + desktop sound (WASAPI loopback), mixed to 48 kHz stereo.
//!
//! FFmpeg on Windows cannot record "what you hear" without a virtual driver, so audio is
//! captured here instead and piped to FFmpeg as raw float PCM.
//!
//! Threads:
//! - cpal's device threads push raw samples into lock-free ring buffers (no locks or
//!   allocation on the real-time audio thread).
//! - One mixer thread resamples each source to 48 kHz, mixes, and emits PCM paced by the
//!   system clock, which is also the clock FFmpeg's screen capture timestamps with.
//!
//! Two details keep A/V in sync over hours:
//! - Output starts only when FFmpeg reports its first captured video frame ([`AudioEngine::begin`]),
//!   so audio sample 0 and video frame 0 describe the same instant.
//! - Each source's resampling ratio is nudged (±0.2 % max) to hold its buffer at a target
//!   fill, absorbing sound-card clock drift instead of letting it pile up or run dry.

mod devices;
mod engine;
mod mix;
mod resample;

pub const OUT_RATE: u32 = 48_000;

/// Buffer each source aims to hold, to ride out WASAPI's ~10 ms packet jitter.
pub(crate) const TARGET_FILL_MS: f64 = 40.0;

/// Above this a source's buffer is cut back to the target (e.g. after a hiccup).
pub(crate) const MAX_FILL_MS: f64 = 250.0;

pub use devices::{DeviceChoice, DeviceEntry, device_name, list_devices};
pub(crate) use devices::{OpenedSource, open_one, pick};
pub use engine::{AudioEngine, AudioOptions, SourceInfo};
pub(crate) use mix::{MixSource, frames_for_ms, soft_clip};
pub(crate) use resample::Resampler;
