//! Windows scheduling tweaks for the real-time threads (audio mixing, compositing).

/// Raises the Windows timer resolution to 1 ms while alive, so 5 ms sleeps are 5 ms, not 15.6.
pub struct HighResTimer;

impl HighResTimer {
    pub fn new() -> Self {
        #[cfg(windows)]
        // SAFETY: paired with timeEndPeriod in Drop.
        unsafe {
            windows_sys::Win32::Media::timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: matches the timeBeginPeriod in new().
        unsafe {
            windows_sys::Win32::Media::timeEndPeriod(1);
        }
    }
}

pub fn raise_thread_priority() {
    #[cfg(windows)]
    // SAFETY: adjusts only the calling thread's scheduling priority.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}
