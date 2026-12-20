//! Remembers which pipeline won, per FFmpeg version and screen setup.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::broadcast::encoder::PipelineKind;
use crate::model::Quality;
use crate::platform::display::Display;
use crate::platform::paths;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct ProbeCache {
    pub(super) ffmpeg_version: String,
    pub(super) entries: HashMap<String, PipelineKind>,
}

pub(super) fn cache_key(display: Display, quality: Quality) -> String {
    format!("{}:{}x{}:{}", display.index, display.width, display.height, quality.as_str())
}

pub(super) fn load_cache(version: &str) -> ProbeCache {
    let cache: ProbeCache =
        std::fs::read(paths::probe_cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if cache.ffmpeg_version == version {
        cache
    } else {
        ProbeCache { ffmpeg_version: version.into(), ..Default::default() }
    }
}

pub(super) fn save_cache(cache: &ProbeCache) {
    let path = paths::probe_cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(cache) {
        let _ = std::fs::write(path, json);
    }
}
