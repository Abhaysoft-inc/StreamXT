//! Capture → scale → encode pipelines, ordered from cheapest to most expensive for the CPU.
//!
//! - [`kind`]: the pipelines (and the studio's encoder shortlist)
//! - [`plan`]: one pipeline at one size and bitrate, and its FFmpeg command lines
//! - [`output`]: muxer arguments (FLV / MP4 / tee) for the stream and a local recording
//!
//! Measured on an i5-13420H laptop (Intel UHD iGPU drives the display), 10 s of 1080p desktop
//! captured to 720p30 H.264, CPU time used by FFmpeg:
//!
//! | pipeline                                | CPU ms |
//! |-----------------------------------------|--------|
//! | gdigrab + x264 veryfast (naive)         | 11,781 |
//! | DDA → download → CPU scale → x264       |  6,984 |
//! | DDA → download → CPU scale → QSV        |  6,266 |
//! | DDA → QSV map → GPU scale → QSV (0-copy)|  3,125 |
//!
//! The cost is in moving 1080p frames from VRAM to RAM and scaling them on the CPU, not in the
//! encoder. So the ladder prefers pipelines that never take frames off the GPU.

mod kind;
mod output;
mod plan;

pub use kind::{PipelineKind, STUDIO_ENCODERS};
pub use output::output_args;
pub use plan::{VideoPlan, output_size};
