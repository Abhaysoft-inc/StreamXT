//! `streamxt-cli bench`: runs every applicable pipeline for a few seconds and measures FFmpeg's CPU time.

use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::model::Quality;
use crate::platform::display::Display;
use crate::platform::ffmpeg;

use crate::broadcast::encoder::{PipelineKind, VideoPlan};

pub struct BenchResult {
    pub kind: PipelineKind,
    pub outcome: Result<BenchNumbers, String>,
}

pub struct BenchNumbers {
    /// FFmpeg CPU time per second of video, in ms (1000 = one core fully busy).
    pub cpu_ms_per_sec: f64,
    /// Share of the whole machine's CPU.
    pub machine_cpu_pct: f64,
}

/// Runs every applicable pipeline for `seconds` and measures FFmpeg's CPU time.
pub fn bench_all(ff: &Path, display: Display, quality: Quality, seconds: f32) -> Vec<BenchResult> {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    let mut out = Vec::new();
    for kind in PipelineKind::LADDER {
        let plan = VideoPlan::new(kind, display, quality, None);
        if !plan.applicable() {
            continue;
        }
        let outcome = bench_one(ff, &plan, seconds).map(|cpu_ms| {
            let per_sec = cpu_ms / seconds as f64;
            BenchNumbers { cpu_ms_per_sec: per_sec, machine_cpu_pct: per_sec / 10.0 / cores }
        });
        out.push(BenchResult { kind, outcome });
    }
    out
}

fn bench_one(ff: &Path, plan: &VideoPlan, seconds: f32) -> Result<f64, String> {
    let mut child = ffmpeg::std_command(ff)
        .args(plan.probe_args(seconds))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stderr = String::new();
    if let Some(mut s) = child.stderr.take() {
        use std::io::Read;
        let _ = s.read_to_string(&mut stderr);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let cpu = process_cpu_ms(&child);
    if !status.success() {
        return Err(stderr.lines().next().unwrap_or("failed").to_string());
    }
    cpu.context("reading process CPU time").map_err(|e| e.to_string())
}

#[cfg(windows)]
fn process_cpu_ms(child: &std::process::Child) -> Result<f64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;

    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle belongs to `child`, which is alive (not dropped) for this call.
    let ok = unsafe { GetProcessTimes(child.as_raw_handle(), &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        bail!("GetProcessTimes failed");
    }
    let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    Ok((ticks(kernel) + ticks(user)) as f64 / 10_000.0)
}

#[cfg(not(windows))]
fn process_cpu_ms(_child: &std::process::Child) -> Result<f64> {
    bail!("CPU benchmarking is only implemented on Windows")
}
