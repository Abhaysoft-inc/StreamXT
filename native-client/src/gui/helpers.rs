//! Small pure helpers the screens share.

use crate::gui::prelude::*;

pub(crate) fn canvas_for(q: Quality) -> Canvas {
    match q {
        Quality::P1080_30 => Canvas { width: 1920, height: 1080, fps: 30 },
        Quality::P720_60 => Canvas { width: 1280, height: 720, fps: 60 },
        Quality::P720_30 => Canvas { width: 1280, height: 720, fps: 30 },
    }
}

pub(crate) fn some(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty()).then_some(s)
}

/// An 8-character room id, like the web studio makes.
pub(crate) fn new_room_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    format!("{:08x}", h.finish() as u32)
}

pub(crate) fn encoder_name(kind: PipelineKind) -> &'static str {
    match kind {
        PipelineKind::NvencCpu | PipelineKind::NvencNative => "NVIDIA",
        PipelineKind::QsvCpu | PipelineKind::QsvGpu => "Intel",
        PipelineKind::AmfCpu | PipelineKind::AmfGpu | PipelineKind::AmfNative => "AMD",
        PipelineKind::MfCpu | PipelineKind::MfNative => "Windows",
        _ => "CPU (x264)",
    }
}

pub(crate) fn short(name: &str) -> String {
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.chars().count() > 10 { first.chars().take(9).chain(['…']).collect() } else { first.to_string() }
}

pub(crate) fn short_path(p: &std::path::Path) -> String {
    p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
}

pub(crate) fn device_label(choice: &str, devices: &[DeviceEntry]) -> String {
    match choice {
        "default" => match devices.iter().find(|(_, d)| *d) {
            Some((name, _)) => format!("Default · {name}"),
            None => "Default".into(),
        },
        "none" => "Off".into(),
        name => name.to_string(),
    }
}

pub(crate) fn short_url(url: &str) -> String {
    url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string()
}
