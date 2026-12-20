//! The capture → scale → encode pipelines, ordered from cheapest to most expensive for the CPU.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
#[value(rename_all = "kebab-case")]
pub enum PipelineKind {
    /// Intel Quick Sync: capture, scale and encode all on the GPU.
    QsvGpu,
    /// AMD AMF: capture, scale (vpp_amf) and encode all on the GPU.
    AmfGpu,
    /// NVIDIA NVENC fed straight from capture. Only when no scaling is needed.
    NvencNative,
    /// AMD AMF fed straight from capture. Only when no scaling is needed.
    AmfNative,
    /// Windows Media Foundation hardware encoder fed straight from capture. No scaling.
    MfNative,
    /// GPU capture, CPU scale, NVENC encode.
    NvencCpu,
    /// GPU capture, CPU scale, Quick Sync encode.
    QsvCpu,
    /// GPU capture, CPU scale, AMF encode.
    AmfCpu,
    /// GPU capture, CPU scale, Media Foundation hardware encode.
    MfCpu,
    /// GPU capture, CPU scale, x264 software encode.
    X264Cpu,
    /// GDI capture + x264. Last resort (remote desktop sessions, very old drivers).
    X264Gdi,
}

impl PipelineKind {
    /// Probe order, best first.
    pub const LADDER: [PipelineKind; 11] = [
        PipelineKind::QsvGpu,
        PipelineKind::AmfGpu,
        PipelineKind::NvencNative,
        PipelineKind::AmfNative,
        PipelineKind::MfNative,
        PipelineKind::NvencCpu,
        PipelineKind::QsvCpu,
        PipelineKind::AmfCpu,
        PipelineKind::MfCpu,
        PipelineKind::X264Cpu,
        PipelineKind::X264Gdi,
    ];

    /// Whether frames stay in VRAM from capture to encoder.
    pub fn zero_copy(self) -> bool {
        matches!(self, Self::QsvGpu | Self::AmfGpu | Self::NvencNative | Self::AmfNative | Self::MfNative)
    }

    /// Pipelines that can only run when the output size equals the screen size.
    pub fn needs_native_size(self) -> bool {
        matches!(self, Self::NvencNative | Self::AmfNative | Self::MfNative)
    }

    pub fn is_software(self) -> bool {
        matches!(self, Self::X264Cpu | Self::X264Gdi)
    }

    pub fn uses_ddagrab(self) -> bool {
        !matches!(self, Self::X264Gdi)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::QsvGpu => "qsv-gpu",
            Self::AmfGpu => "amf-gpu",
            Self::NvencNative => "nvenc-native",
            Self::AmfNative => "amf-native",
            Self::MfNative => "mf-native",
            Self::NvencCpu => "nvenc-cpu",
            Self::QsvCpu => "qsv-cpu",
            Self::AmfCpu => "amf-cpu",
            Self::MfCpu => "mf-cpu",
            Self::X264Cpu => "x264-cpu",
            Self::X264Gdi => "x264-gdi",
        }
    }
}

impl fmt::Display for PipelineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Encoders to try for the studio (frames are already in RAM, so no zero-copy variants).
pub const STUDIO_ENCODERS: [PipelineKind; 5] =
    [PipelineKind::NvencCpu, PipelineKind::QsvCpu, PipelineKind::AmfCpu, PipelineKind::MfCpu, PipelineKind::X264Cpu];
