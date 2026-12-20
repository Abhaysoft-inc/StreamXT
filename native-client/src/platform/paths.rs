//! Where the client keeps its files.

use std::path::PathBuf;

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("StreamXT")
}

pub fn probe_cache_path() -> PathBuf {
    config_dir().join("probe-cache.json")
}
