//! The saved sign-in. It holds a refresh token, so it is encrypted at rest.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::platform::paths::config_dir;
use crate::platform::secrets::{protect, unprotect};

fn credentials_path() -> PathBuf {
    config_dir().join("credentials.bin")
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub api_url: String,
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl Credentials {
    pub fn load() -> Option<Self> {
        let raw = std::fs::read(credentials_path()).ok()?;
        let plain = unprotect(&raw).ok()?;
        serde_json::from_slice(&plain).ok()
    }

    pub fn save(&self) -> Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let plain = serde_json::to_vec(self)?;
        std::fs::write(credentials_path(), protect(&plain)?).context("writing credentials")
    }

    pub fn delete() -> bool {
        std::fs::remove_file(credentials_path()).is_ok()
    }
}
