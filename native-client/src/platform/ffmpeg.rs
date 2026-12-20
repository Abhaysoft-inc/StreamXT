//! Locating and launching the FFmpeg media engine, and reading what it reports.
//!
//! FFmpeg does capture, GPU scaling and hardware encoding. It runs as a child process so a
//! driver crash in an encoder cannot take the client down, and so it can be swapped for a
//! newer build without recompiling.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// Finds a working ffmpeg: `--ffmpeg`, `FFMPEG_PATH`, next to this executable, then `PATH`.
pub fn locate(explicit: Option<&Path>) -> Result<PathBuf> {
    let exe_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("FFMPEG_PATH").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(p));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        candidates.push(dir.join(exe_name));
        candidates.push(dir.join("ffmpeg").join("bin").join(exe_name));
    }
    candidates.push(PathBuf::from("ffmpeg"));

    for candidate in &candidates {
        let ok = std::process::Command::new(candidate)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Ok(candidate.clone());
        }
    }
    bail!(
        "FFmpeg not found. Put ffmpeg{} next to streamxt, set FFMPEG_PATH, or pass --ffmpeg",
        if cfg!(windows) { ".exe" } else { "" }
    )
}

/// First line of `ffmpeg -version`, used to invalidate the encoder probe cache on upgrade.
pub fn version(ffmpeg: &Path) -> Result<String> {
    let out = std::process::Command::new(ffmpeg).arg("-version").output().context("running ffmpeg -version")?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or("unknown").trim().to_string())
}

/// A tokio command for ffmpeg with no console window and above-normal CPU priority, so a game
/// hogging the CPU cannot starve capture (the same trade-off OBS makes).
pub fn command(ffmpeg: &Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(ffmpeg);
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
        cmd.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS);
    }
    cmd
}

/// Same as [`command`] for blocking (std) use; the probe benchmark needs the process handle.
pub fn std_command(ffmpeg: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Reads stderr lines, treating `\r` as a line end too (FFmpeg redraws its stats with `\r`).
pub struct LineReader<R> {
    inner: BufReader<R>,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner: BufReader::new(inner), buf: Vec::with_capacity(256) }
    }

    pub async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let available = self.inner.fill_buf().await?;
            if available.is_empty() {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(self.take()));
            }
            if let Some(pos) = available.iter().position(|b| *b == b'\n' || *b == b'\r') {
                self.buf.extend_from_slice(&available[..pos]);
                self.inner.consume(pos + 1);
                if self.buf.is_empty() {
                    continue;
                }
                return Ok(Some(self.take()));
            }
            let len = available.len();
            self.buf.extend_from_slice(available);
            self.inner.consume(len);
        }
    }

    fn take(&mut self) -> String {
        let line = String::from_utf8_lossy(&self.buf).trim().to_string();
        self.buf.clear();
        line
    }
}

/// One `-progress` block from FFmpeg.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub frame: u64,
    pub fps: f32,
    pub bitrate_kbps: f32,
    pub drop_frames: u64,
    pub dup_frames: u64,
    pub speed: f32,
}

/// Accumulates `key=value` lines from `-progress pipe:2` into [`Progress`] blocks.
#[derive(Default)]
pub struct ProgressParser {
    current: Progress,
}

pub enum StderrLine {
    /// A complete progress block (FFmpeg ends each one with `progress=continue|end`).
    Progress(Progress),
    /// A progress key we folded into the pending block.
    ProgressField,
    /// Any other log line.
    Log(String),
}

impl ProgressParser {
    pub fn feed(&mut self, line: String) -> StderrLine {
        let Some((key, value)) = line.split_once('=') else {
            return StderrLine::Log(line);
        };
        let value = value.trim();
        match key {
            "frame" => self.current.frame = value.parse().unwrap_or(0),
            "fps" => self.current.fps = value.parse().unwrap_or(0.0),
            "bitrate" => self.current.bitrate_kbps = value.trim_end_matches("kbits/s").trim().parse().unwrap_or(0.0),
            "drop_frames" => self.current.drop_frames = value.parse().unwrap_or(0),
            "dup_frames" => self.current.dup_frames = value.parse().unwrap_or(0),
            "speed" => self.current.speed = value.trim_end_matches('x').trim().parse().unwrap_or(0.0),
            "progress" => return StderrLine::Progress(self.current.clone()),
            "stream_0_0_q" | "stream_0_1_q" | "total_size" | "out_time_us" | "out_time_ms" | "out_time" => {}
            _ if key.contains(' ') || key.starts_with('[') => return StderrLine::Log(line),
            _ => {}
        }
        StderrLine::ProgressField
    }
}

/// Runs ffmpeg until a stderr line satisfies `done` (then kills it), it exits, or `timeout`.
/// Returns the stderr collected so far. Used to read device info without waiting for frames.
pub async fn run_until_line(
    ffmpeg: &Path,
    args: &[String],
    timeout: std::time::Duration,
    done: impl Fn(&str) -> bool,
) -> Result<String> {
    let mut cmd = command(ffmpeg);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("spawning ffmpeg")?;
    let mut stderr = LineReader::new(child.stderr.take().expect("piped stderr"));
    let mut log = String::new();
    let _ = tokio::time::timeout(timeout, async {
        while let Ok(Some(line)) = stderr.next_line().await {
            let hit = done(&line);
            log.push_str(&line);
            log.push('\n');
            if hit {
                break;
            }
        }
    })
    .await;
    let _ = child.kill().await;
    Ok(log)
}

/// Spawns ffmpeg with `args` and collects stderr, for short one-shot runs (probing).
pub async fn run_capture_stderr(
    ffmpeg: &Path,
    args: &[String],
    timeout: std::time::Duration,
) -> Result<(bool, String)> {
    let mut cmd = command(ffmpeg);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("spawning ffmpeg")?;
    let mut stderr = LineReader::new(child.stderr.take().expect("piped stderr"));
    let mut log = String::new();
    let collect = async {
        while let Ok(Some(line)) = stderr.next_line().await {
            log.push_str(&line);
            log.push('\n');
        }
    };
    let finished = tokio::time::timeout(timeout, collect).await.is_ok();
    if !finished {
        let _ = child.kill().await;
        return Ok((false, log));
    }
    let status = child.wait().await?;
    Ok((status.success(), log))
}
