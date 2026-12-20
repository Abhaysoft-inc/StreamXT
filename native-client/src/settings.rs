//! What the app remembers between runs. Stream keys are secrets, so the file is encrypted.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::platform::paths::config_dir;
use crate::platform::secrets::{protect, unprotect};

fn settings_path() -> PathBuf {
    config_dir().join("settings.bin")
}

/// A saved destination. Stream keys are secrets, so the settings file is encrypted too.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedDestination {
    pub kind: String, // "youtube" | "custom_rtmp"
    pub server: String,
    pub key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub api_url: String,
    pub web_url: String,
    pub quality: String,
    pub display: u32,
    pub mic: String,
    pub desktop: String,
    pub mic_gain: f32,
    pub desktop_gain: f32,
    pub title: String,
    pub destinations: Vec<SavedDestination>,
    pub max_latency_ms: u32,
    /// Last used without an account: open straight into the studio.
    pub direct_mode: bool,

    // ---- podcast studio
    /// StreamXT stream server, where guest rooms are signalled.
    pub signal_url: String,
    /// Camera device names; empty = off.
    pub cam1: String,
    pub cam2: String,
    /// Names shown on screen for camera 1, camera 2 and the guest (empty guest name = the
    /// name the guest typed).
    pub names: [String; 3],
    pub mic2: String,
    pub mic2_gain: f32,
    pub guest_gain: f32,
    pub layout: crate::studio::Layout,
    pub show_names: bool,
    /// Guest room id, kept so the invite link stays the same between shows.
    pub room_id: String,
    /// Save an .mp4 of every show alongside the stream.
    pub record_copy: bool,
    /// The studio has been opened before (the first time, the first camera is turned on).
    pub studio_seen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            api_url: "http://localhost:4000".into(),
            web_url: "http://localhost:3000".into(),
            quality: "720p30".into(),
            display: 0,
            mic: "default".into(),
            desktop: "none".into(),
            mic_gain: 1.0,
            desktop_gain: 1.0,
            title: String::new(),
            destinations: vec![SavedDestination { kind: "youtube".into(), server: String::new(), key: String::new() }],
            max_latency_ms: 3000,
            direct_mode: false,
            signal_url: "http://localhost:3001".into(),
            cam1: String::new(),
            cam2: String::new(),
            names: Default::default(),
            mic2: "none".into(),
            mic2_gain: 1.0,
            guest_gain: 1.0,
            layout: crate::studio::Layout::Grid,
            show_names: true,
            room_id: String::new(),
            record_copy: true,
            studio_seen: false,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        std::fs::read(settings_path())
            .ok()
            .and_then(|raw| unprotect(&raw).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(config_dir())?;
        std::fs::write(settings_path(), protect(&serde_json::to_vec(self)?)?).context("writing settings")
    }
}
