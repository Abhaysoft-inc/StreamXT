//! The three stream quality presets, shared by the API request, the saved settings, the encoder
//! plans and the CLI.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Quality {
    #[value(name = "720p30")]
    #[serde(rename = "720p30")]
    P720_30,
    #[value(name = "720p60")]
    #[serde(rename = "720p60")]
    P720_60,
    #[value(name = "1080p30")]
    #[serde(rename = "1080p30")]
    P1080_30,
}

impl Quality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::P720_30 => "720p30",
            Self::P720_60 => "720p60",
            Self::P1080_30 => "1080p30",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "720p30" => Some(Self::P720_30),
            "720p60" => Some(Self::P720_60),
            "1080p30" => Some(Self::P1080_30),
            _ => None,
        }
    }

    pub fn height(self) -> u32 {
        match self {
            Self::P1080_30 => 1080,
            _ => 720,
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Self::P720_60 => 60,
            _ => 30,
        }
    }

    /// Video bitrate in kbit/s, matching the server's presets.
    pub fn video_kbps(self) -> u32 {
        match self {
            Self::P720_30 => 2500,
            Self::P720_60 => 4000,
            Self::P1080_30 => 4500,
        }
    }
}
