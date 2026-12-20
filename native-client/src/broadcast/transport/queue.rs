//! The send queue between the encoder and the network, and what happens when the uplink is
//! slower than the encoder.
//!
//! Bytes cannot be dropped at random from an H.264 stream: a missing inter frame corrupts
//! every frame after it until the next keyframe. So when the queue holds more than
//! `max_latency` of media, all queued inter frames are discarded and new ones are skipped
//! until the next keyframe. Audio is kept, so viewers hear an uninterrupted stream while the
//! picture briefly steps. This is the same policy OBS uses.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::sync::Notify;

use super::flv::Tag;

#[derive(Clone, Copy, Debug, Default)]
pub struct QueueStats {
    pub queued_ms: u32,
    pub queued_bytes: usize,
    pub dropped_frames: u64,
    pub dropped_audio: u64,
    pub congestion_events: u64,
}

struct Inner {
    tags: VecDeque<Tag>,
    bytes: usize,
    /// Skip inter frames until the next keyframe.
    awaiting_keyframe: bool,
    stats: QueueStats,
    closed: bool,
}

pub struct SendQueue {
    inner: Mutex<Inner>,
    notify: Notify,
    max_latency_ms: u32,
}

impl SendQueue {
    pub fn new(max_latency: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner {
                tags: VecDeque::new(),
                bytes: 0,
                awaiting_keyframe: false,
                stats: QueueStats::default(),
                closed: false,
            }),
            notify: Notify::new(),
            max_latency_ms: max_latency.as_millis() as u32,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn push(&self, tag: Tag) {
        let mut q = self.lock();
        if q.closed {
            return;
        }
        if tag.is_droppable_video() && q.awaiting_keyframe {
            q.stats.dropped_frames += 1;
            return;
        }
        if tag.is_keyframe() {
            q.awaiting_keyframe = false;
        }
        q.bytes += tag.bytes.len();
        q.tags.push_back(tag);

        if duration_ms(&q.tags) > self.max_latency_ms {
            q.stats.congestion_events += 1;
            purge_inter_frames(&mut q);
            // Still over the hard limit with only keyframes and audio left: drop the oldest.
            while duration_ms(&q.tags) > self.max_latency_ms * 2 {
                match q.tags.pop_front() {
                    Some(t) => {
                        q.bytes -= t.bytes.len();
                        if t.is_keyframe() {
                            q.stats.dropped_frames += 1;
                        } else {
                            q.stats.dropped_audio += 1;
                        }
                    }
                    None => break,
                }
            }
        }
        drop(q);
        self.notify.notify_one();
    }

    /// Waits for data and returns up to `max_bytes` of whole tags (at least one tag).
    /// `None` once closed and drained.
    pub async fn pop_batch(&self, max_bytes: usize) -> Option<Bytes> {
        loop {
            {
                let mut q = self.lock();
                if let Some(first) = q.tags.pop_front() {
                    q.bytes -= first.bytes.len();
                    if q.tags.is_empty() || first.bytes.len() >= max_bytes {
                        return Some(first.bytes);
                    }
                    let mut batch = BytesMut::with_capacity(max_bytes);
                    batch.extend_from_slice(&first.bytes);
                    while let Some(next) = q.tags.front() {
                        if batch.len() + next.bytes.len() > max_bytes {
                            break;
                        }
                        let next = q.tags.pop_front().expect("front exists");
                        q.bytes -= next.bytes.len();
                        batch.extend_from_slice(&next.bytes);
                    }
                    return Some(batch.freeze());
                }
                if q.closed {
                    return None;
                }
            }
            self.notify.notified().await;
        }
    }

    /// After reconnecting to a fresh server encoder: the next video it sees must be a keyframe.
    pub fn restart_at_keyframe(&self) {
        let mut q = self.lock();
        purge_inter_frames(&mut q);
        if !q.tags.iter().any(Tag::is_keyframe) {
            q.awaiting_keyframe = true;
        }
    }

    pub fn close(&self) {
        self.lock().closed = true;
        self.notify.notify_waiters();
        self.notify.notify_one();
    }

    pub fn stats(&self) -> QueueStats {
        let q = self.lock();
        QueueStats { queued_ms: duration_ms(&q.tags), queued_bytes: q.bytes, ..q.stats }
    }
}

/// Drops every queued inter frame and skips new ones until the next keyframe.
fn purge_inter_frames(q: &mut Inner) {
    let before = q.tags.len();
    let mut freed = 0usize;
    q.tags.retain(|t| {
        if t.is_droppable_video() {
            freed += t.bytes.len();
            false
        } else {
            true
        }
    });
    q.bytes -= freed;
    q.stats.dropped_frames += (before - q.tags.len()) as u64;
    q.awaiting_keyframe = true;
}

fn duration_ms(tags: &VecDeque<Tag>) -> u32 {
    match (tags.front(), tags.back()) {
        (Some(a), Some(b)) => b.ts.saturating_sub(a.ts),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broadcast::transport::flv::TagKind;

    fn tag(kind: TagKind, ts: u32) -> Tag {
        Tag { kind, ts, bytes: Bytes::from(vec![0u8; 100]) }
    }
    const KEY: TagKind = TagKind::Video { keyframe: true, config: false };
    const INTER: TagKind = TagKind::Video { keyframe: false, config: false };
    const AUDIO: TagKind = TagKind::Audio { config: false };

    #[tokio::test]
    async fn congestion_drops_inter_frames_until_next_keyframe_but_keeps_audio() {
        let q = SendQueue::new(Duration::from_millis(1000));
        q.push(tag(KEY, 0));
        for ts in (33..=1000).step_by(33) {
            q.push(tag(INTER, ts));
            q.push(tag(AUDIO, ts));
        }
        q.push(tag(INTER, 1100)); // crosses 1 s → purge
        let s = q.stats();
        assert_eq!(s.congestion_events, 1);
        assert_eq!(s.dropped_frames, 31); // 30 queued inter frames + the one that tipped it

        {
            // Only the keyframe and audio survive, and bytes stay in sync with what's queued.
            let inner = q.lock();
            assert!(inner.tags.iter().all(|t| !t.is_droppable_video()));
            assert_eq!(inner.tags.iter().filter(|t| matches!(t.kind, TagKind::Audio { .. })).count(), 30);
            assert_eq!(inner.bytes, inner.tags.len() * 100);
        }

        // The uplink catches up and drains the backlog.
        while q.stats().queued_bytes > 0 {
            q.pop_batch(64 * 1024).await.unwrap();
        }

        q.push(tag(INTER, 1133)); // still undecodable: waits for a keyframe
        q.push(tag(KEY, 1166));
        q.push(tag(INTER, 1200)); // decodable again, so it is kept

        let inner = q.lock();
        let video: Vec<_> = inner.tags.iter().map(|t| t.kind).collect();
        assert_eq!(video, vec![KEY, INTER]);
        assert_eq!(inner.stats.dropped_frames, 32);
    }

    #[test]
    fn sustained_congestion_keeps_only_keyframes() {
        let q = SendQueue::new(Duration::from_millis(500));
        for gop in 0..4u32 {
            let base = gop * 2000;
            q.push(tag(KEY, base));
            for i in 1..60 {
                q.push(tag(INTER, base + i * 33));
            }
        }
        let inner = q.lock();
        // Never more than 2x the latency budget queued, and nothing undecodable left in it.
        assert!(duration_ms(&inner.tags) <= 1000);
        assert!(inner.tags.iter().all(|t| t.is_keyframe()));
    }

    #[tokio::test]
    async fn batches_whole_tags() {
        let q = SendQueue::new(Duration::from_secs(5));
        for i in 0..10 {
            q.push(tag(AUDIO, i));
        }
        let b = q.pop_batch(350).await.unwrap();
        assert_eq!(b.len(), 300);
        q.close();
        let mut total = 300;
        while let Some(b) = q.pop_batch(1000).await {
            total += b.len();
        }
        assert_eq!(total, 1000);
    }
}
