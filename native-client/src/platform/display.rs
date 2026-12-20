//! Which screens there are and how big (physical pixels, as Desktop Duplication sees them).

use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::ffmpeg;

/// A screen as Desktop Duplication reports it, in physical pixels.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Display {
    pub index: u32,
    pub width: u32,
    pub height: u32,
}

/// Screens attached to the default graphics adapter, numbered exactly as FFmpeg's `ddagrab`
/// numbers them (it opens the same adapter and calls the same `EnumOutputs`). Takes
/// milliseconds; launching FFmpeg to ask takes ~2.5 s on hybrid-GPU laptops.
#[cfg(windows)]
fn dxgi_displays() -> Vec<Display> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    let mut out = Vec::new();
    // SAFETY: plain DXGI queries; every COM object is reference-counted by the `windows` crate.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let Ok(adapter) = factory.EnumAdapters1(0) else { return out };
        let mut index = 0;
        while let Ok(output) = adapter.EnumOutputs(index) {
            if let Ok(desc) = output.GetDesc() {
                let r = desc.DesktopCoordinates;
                let (w, h) = ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32);
                if desc.AttachedToDesktop.as_bool() && w > 0 && h > 0 {
                    out.push(Display { index, width: w, height: h });
                }
            }
            index += 1;
        }
    }
    out
}

/// Reads a screen's size, from DXGI when possible, else by asking FFmpeg.
pub async fn detect_display(ff: &Path, index: u32) -> Result<Display> {
    #[cfg(windows)]
    if let Some(d) = dxgi_displays().into_iter().find(|d| d.index == index) {
        return Ok(d);
    }
    detect_display_ffmpeg(ff, index).await
}

/// Reads a screen's size from Desktop Duplication (physical pixels, so DPI scaling is ignored).
async fn detect_display_ffmpeg(ff: &Path, index: u32) -> Result<Display> {
    let args: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "verbose",
        "-filter_complex",
        &format!("ddagrab=output_idx={index}:framerate=5"),
        "-frames:v",
        "1",
        "-f",
        "null",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // Stop as soon as the size is known; waiting for an actual frame costs ~2 s.
    let log = ffmpeg::run_until_line(ff, &args, Duration::from_secs(8), |l| {
        l.contains("Opened dxgi output") || l.contains("Failed to enumerate")
    })
    .await?;
    if let Some(d) = parse_dda_dimensions(&log, index) {
        return Ok(d);
    }

    // No Desktop Duplication (remote desktop, ancient driver). gdigrab still works there.
    if index == 0 {
        let args: Vec<String> = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "verbose",
            "-f",
            "gdigrab",
            "-framerate",
            "5",
            "-i",
            "desktop",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let log = ffmpeg::run_until_line(ff, &args, Duration::from_secs(8), |l| l.contains("Capturing whole desktop"))
            .await?;
        if let Some(d) = parse_gdigrab_dimensions(&log) {
            return Ok(d);
        }
    }
    bail!("Display {index} not found")
}

/// Every screen Desktop Duplication can see.
pub async fn list_displays(ff: &Path) -> Vec<Display> {
    #[cfg(windows)]
    {
        let found = dxgi_displays();
        if !found.is_empty() {
            return found;
        }
    }
    let mut out = Vec::new();
    for index in 0..6 {
        match detect_display(ff, index).await {
            Ok(d) if d.index == index => out.push(d),
            _ => break,
        }
    }
    out
}

fn parse_dda_dimensions(log: &str, index: u32) -> Option<Display> {
    // "[Parsed_ddagrab_0 @ ...] Opened dxgi output 0 with dimensions 1920x1080"
    let line = log.lines().find(|l| l.contains("Opened dxgi output"))?;
    let dims = line.rsplit("dimensions").next()?.trim();
    let (w, h) = dims.split_once('x')?;
    Some(Display { index, width: w.trim().parse().ok()?, height: h.trim().parse().ok()? })
}

fn parse_gdigrab_dimensions(log: &str) -> Option<Display> {
    // "[gdigrab @ ...] Capturing whole desktop as 1920x1080x32 at (0,0)"
    let line = log.lines().find(|l| l.contains("Capturing whole desktop as"))?;
    let rest = line.split("desktop as").nth(1)?.trim();
    let mut parts = rest.split(|c| c == 'x' || c == ' ');
    let w = parts.next()?.parse().ok()?;
    let h = parts.next()?.parse().ok()?;
    Some(Display { index: 0, width: w, height: h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ddagrab_and_gdigrab_logs() {
        let dda = "[Parsed_ddagrab_0 @ 000001] Opened dxgi output 1 with dimensions 2560x1440\n";
        assert_eq!(parse_dda_dimensions(dda, 1), Some(Display { index: 1, width: 2560, height: 1440 }));
        let gdi = "[gdigrab @ 0000] Capturing whole desktop as 1366x768x32 at (0,0)\n";
        assert_eq!(parse_gdigrab_dimensions(gdi), Some(Display { index: 0, width: 1366, height: 768 }));
    }
}
