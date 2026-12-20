//! Finds the cheapest capture/encode pipeline that works on this machine.
//!
//! Drivers lie, hybrid laptops route the display through one GPU and the encoder through
//! another, and FFmpeg builds want newer drivers than people have. So instead of guessing
//! from the GPU name, each candidate runs a short real test encode and the first one that
//! succeeds wins. The answer is cached per FFmpeg version and screen setup.

mod bench;
mod cache;

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::broadcast::encoder::{PipelineKind, VideoPlan};
use crate::model::Quality;
use crate::platform::display::Display;
use crate::platform::ffmpeg;

use cache::{cache_key, load_cache, save_cache};

pub use bench::{BenchNumbers, BenchResult, bench_all};

/// Runs a ~1.5 s test encode. `Ok(())` means it produced frames without errors.
pub async fn try_pipeline(ff: &Path, plan: &VideoPlan) -> Result<(), String> {
    if !plan.applicable() {
        return Err("needs the output size to match the screen".into());
    }
    let (ok, log) = ffmpeg::run_capture_stderr(ff, &plan.probe_args(1.5), Duration::from_secs(12))
        .await
        .map_err(|e| e.to_string())?;
    if ok {
        return Ok(());
    }
    let reason = log
        .lines()
        .find(|l| {
            let l = l.to_ascii_lowercase();
            l.contains("driver")
                || l.contains("not supported")
                || l.contains("could not")
                || l.contains("failed")
                || l.contains("error")
        })
        .or_else(|| log.lines().next())
        .unwrap_or("timed out")
        .to_string();
    Err(reason)
}

/// Picks the best working pipeline, using the cache unless `force` is set.
/// `on_try` is told about each candidate as it is tested.
pub async fn select_pipeline(
    ff: &Path,
    display: Display,
    quality: Quality,
    force: bool,
    mut on_try: impl FnMut(PipelineKind, &Result<(), String>),
) -> Result<PipelineKind> {
    let version = ffmpeg::version(ff)?;
    let mut cache = load_cache(&version);
    let key = cache_key(display, quality);
    if !force && let Some(kind) = cache.entries.get(&key) {
        return Ok(*kind);
    }

    if !cfg!(windows) {
        bail!("Screen capture is implemented for Windows only so far");
    }
    for kind in PipelineKind::LADDER {
        let plan = VideoPlan::new(kind, display, quality, None);
        if !plan.applicable() {
            continue;
        }
        let result = try_pipeline(ff, &plan).await;
        on_try(kind, &result);
        if result.is_ok() {
            cache.entries.insert(key, kind);
            save_cache(&cache);
            return Ok(kind);
        }
    }
    bail!("No capture/encode pipeline worked on this machine. Run `streamxt probe` for details.")
}

/// Picks the best working encoder for the studio's raw frames, cached like the screen probe.
pub async fn select_encoder(
    ff: &Path,
    width: u32,
    height: u32,
    quality: Quality,
    force: bool,
    mut on_try: impl FnMut(PipelineKind, &Result<(), String>),
) -> Result<PipelineKind> {
    let version = ffmpeg::version(ff)?;
    let mut cache = load_cache(&version);
    let key = format!("studio:{width}x{height}:{}", quality.as_str());
    if !force && let Some(kind) = cache.entries.get(&key) {
        return Ok(*kind);
    }
    let canvas = Display { index: 0, width, height };
    for kind in crate::broadcast::encoder::STUDIO_ENCODERS {
        let plan = VideoPlan::new(kind, canvas, quality, None);
        let result = match ffmpeg::run_capture_stderr(ff, &plan.raw_probe_args(1.0), Duration::from_secs(12)).await {
            Ok((true, _)) => Ok(()),
            Ok((false, log)) => Err(log.lines().next().unwrap_or("failed").to_string()),
            Err(e) => Err(e.to_string()),
        };
        on_try(kind, &result);
        if result.is_ok() {
            cache.entries.insert(key, kind);
            save_cache(&cache);
            return Ok(kind);
        }
    }
    bail!("No video encoder worked on this machine")
}
