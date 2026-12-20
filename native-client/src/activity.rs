//! What the app tells the user it is doing: log lines (kept in memory for the GUI's activity
//! list, echoed to the terminal for the CLI) and the CLI's live status line, plus the small
//! formatters both share (bytes, clock, level meter).

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static STATUS_SHOWN: AtomicBool = AtomicBool::new(false);
static CONSOLE: AtomicBool = AtomicBool::new(false);
static LOCK: Mutex<()> = Mutex::new(());
static HISTORY: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// Bumped on every log line so the GUI knows when to repaint.
pub static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Echo log lines to stderr (the CLI turns this on).
pub fn enable_console() {
    CONSOLE.store(true, Ordering::Relaxed);
}

/// The most recent log lines, oldest first.
pub fn recent(n: usize) -> Vec<String> {
    let h = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    h.iter().skip(h.len().saturating_sub(n)).cloned().collect()
}

/// Records a log line (and prints it above the status line in the CLI).
pub fn log(msg: impl AsRef<str>) {
    {
        let mut h = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
        if h.len() >= 200 {
            h.pop_front();
        }
        h.push_back(msg.as_ref().to_string());
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    // Diagnostics: STREAMXT_LOG_FILE=path also appends every line to a file.
    if let Some(path) = std::env::var_os("STREAMXT_LOG_FILE")
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{} {}", chrono::Local::now().format("%H:%M:%S%.3f"), msg.as_ref());
    }
    if !CONSOLE.load(Ordering::Relaxed) {
        return;
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut err = std::io::stderr().lock();
    if STATUS_SHOWN.swap(false, Ordering::Relaxed) {
        let _ = write!(err, "\r\x1b[2K");
    }
    let _ = writeln!(err, "{}", msg.as_ref());
}

pub fn warn(msg: impl AsRef<str>) {
    log(format!("! {}", msg.as_ref()));
}

/// Redraws the single status line.
pub fn status(line: impl AsRef<str>) {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut err = std::io::stderr().lock();
    let _ = write!(err, "\r\x1b[2K{}", line.as_ref());
    let _ = err.flush();
    STATUS_SHOWN.store(true, Ordering::Relaxed);
}

/// Ends the status line so the next output starts on a fresh line.
pub fn end_status() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if STATUS_SHOWN.swap(false, Ordering::Relaxed) {
        let _ = writeln!(std::io::stderr());
    }
}

/// Turns on ANSI escape handling in the Windows console (on by default in Windows Terminal,
/// off in the legacy console host).
pub fn enable_ansi() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, SetConsoleMode,
        };
        // SAFETY: plain console API calls on this process's own stderr handle.
        unsafe {
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// `1234567` → `"1.2 MB"`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[unit]) }
}

/// Seconds → `"01:02:03"`.
pub fn clock(secs: u64) -> String {
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// A 6-cell peak meter for a 0..1 level.
pub fn meter(level: f32) -> String {
    if level <= 0.0005 {
        return "······".into();
    }
    let db = 20.0 * level.log10(); // -60 dB .. 0 dB → 0..6 cells
    let cells = (((db + 60.0) / 10.0).clamp(0.0, 6.0)).round() as usize;
    format!("{}{}", "█".repeat(cells), "·".repeat(6 - cells))
}

/// Diagnostics: with STREAMXT_LOG_FILE set, library log records (webrtc, DTLS,
/// ICE) are appended to the same file. STREAMXT_LOG_LEVEL picks the level
/// (error, warn, info, debug, trace); the default is warn.
pub fn install_file_logger() {
    struct FileLogger(std::path::PathBuf);
    impl ::log::Log for FileLogger {
        fn enabled(&self, m: &::log::Metadata) -> bool {
            m.level() <= ::log::max_level()
        }
        fn log(&self, r: &::log::Record) {
            if !self.enabled(r.metadata()) {
                return;
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.0) {
                let _ = writeln!(
                    f,
                    "{} [{} {}] {}",
                    chrono::Local::now().format("%H:%M:%S%.3f"),
                    r.level(),
                    r.target(),
                    r.args()
                );
            }
        }
        fn flush(&self) {}
    }
    let Some(path) = std::env::var_os("STREAMXT_LOG_FILE") else { return };
    let level =
        std::env::var("STREAMXT_LOG_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(::log::LevelFilter::Warn);
    if ::log::set_boxed_logger(Box::new(FileLogger(path.into()))).is_ok() {
        ::log::set_max_level(level);
    }
}
