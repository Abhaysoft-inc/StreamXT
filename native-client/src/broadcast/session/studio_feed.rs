//! Feeding the studio's program video and mix to FFmpeg.

use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::io::AsyncWriteExt;

/// A named pipe FFmpeg reads the studio's audio from (stdin carries the video).
#[cfg(windows)]
pub(super) struct AudioPipe {
    pub(super) name: String,
    pub(super) server: tokio::net::windows::named_pipe::NamedPipeServer,
}

#[cfg(windows)]
impl AudioPipe {
    pub(super) fn create() -> Result<Self> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!(r"\\.\pipe\streamxt-audio-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let server = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .access_inbound(false)
            .create(&name)
            .context("creating the audio pipe")?;
        Ok(Self { name, server })
    }
}

/// Studio frames → ffmpeg stdin, studio mix → audio pipe. Audio is attached on the first
/// frame, so audio sample 0 and video frame 0 are the same instant; frames the encoder could
/// not take in time are repeated, so video keeps pace with audio.
#[cfg(windows)]
pub(super) fn feed_studio(
    hub: Arc<crate::studio::Hub>,
    fps: u32,
    mut stdin: tokio::process::ChildStdin,
    mut pipe: AudioPipe,
) {
    let (audio_tx, audio_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut frames = hub.attach_program_video(fps.max(1) as usize);
        let Some((mut last, first)) = frames.recv().await else { return };
        let _ = audio_tx.send(hub.attach_program_audio());
        if stdin.write_all(&first.rgba).await.is_err() {
            return;
        }
        let mut prev = first;
        while let Some((seq, frame)) = frames.recv().await {
            let gap = seq.saturating_sub(last + 1).min(fps as u64 * 2);
            for _ in 0..gap {
                if stdin.write_all(&prev.rgba).await.is_err() {
                    return;
                }
            }
            if stdin.write_all(&frame.rgba).await.is_err() {
                return;
            }
            last = seq;
            prev = frame;
        }
    });
    tokio::spawn(async move {
        let Ok(mut pcm) = audio_rx.await else { return };
        if pipe.server.connect().await.is_err() {
            return;
        }
        while let Some(chunk) = pcm.recv().await {
            if pipe.server.write_all(&chunk).await.is_err() {
                break;
            }
        }
    });
}
