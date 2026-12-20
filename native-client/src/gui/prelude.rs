//! The names nearly every screen needs, in one place.

#![allow(unused_imports)]

pub(crate) use std::collections::HashMap;
pub(crate) use std::future::Future;
pub(crate) use std::path::PathBuf;
pub(crate) use std::sync::atomic::Ordering;
pub(crate) use std::time::{Duration, Instant};

pub(crate) use anyhow::Result;
pub(crate) use egui::{Align, Color32, ComboBox, CornerRadius, Layout, RichText, Ui, pos2, vec2};

pub(crate) use streamxt::activity as log;
pub(crate) use streamxt::audio::{self, DeviceEntry};
pub(crate) use streamxt::backend::Credentials;
pub(crate) use streamxt::backend::api::{self, Target};
pub(crate) use streamxt::broadcast::encoder::{PipelineKind, VideoPlan};
pub(crate) use streamxt::broadcast::probe;
pub(crate) use streamxt::broadcast::session::{self, LiveHandle, LiveOptions, Output, Phase, Source};
pub(crate) use streamxt::model::Quality;
pub(crate) use streamxt::platform::display::{self, Display};
pub(crate) use streamxt::platform::ffmpeg;
pub(crate) use streamxt::settings::{SavedDestination, Settings};
pub(crate) use streamxt::studio::{
    self, Canvas, Channel, GuestPhase, Layout as StageLayout, Scene, SourceId, Studio, StudioAudio, StudioAudioOptions,
};

pub(crate) use super::helpers::*;
pub(crate) use super::screens::studio::SettingsTab;
pub(crate) use super::tasks::Task;
pub(crate) use super::theme::{
    self, ACCENT, INK, LIVE, MUTED, OK, ON_AIR, S_BG, S_LINE, S_MUTED, S_PANEL, S_TEXT, WARN,
};
pub(crate) use super::widgets::*;
pub(crate) use super::{App, Env, MAX_DESTINATIONS, Run, Screen};
