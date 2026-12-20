//! One source's buffered samples as the mixer sees them, and the limiter on the sum.

use super::{OUT_RATE, OpenedSource, Resampler};
use std::collections::VecDeque;

pub(crate) struct MixSource {
    pub(crate) opened: OpenedSource,
    resampler: Resampler,
    /// Interleaved stereo at 48 kHz, waiting to be mixed.
    fifo: VecDeque<f32>,
    primed: bool,
    scratch_in: Vec<f32>,
    scratch_frames: Vec<[f32; 2]>,
}

impl MixSource {
    pub(crate) fn new(o: OpenedSource) -> Self {
        Self {
            resampler: Resampler::new(o.rate),
            opened: o,
            fifo: VecDeque::with_capacity(OUT_RATE as usize),
            primed: false,
            scratch_in: Vec::with_capacity(OUT_RATE as usize),
            scratch_frames: Vec::with_capacity(OUT_RATE as usize),
        }
    }

    /// Moves captured samples into the 48 kHz FIFO.
    pub(crate) fn pull(&mut self, target: usize, max: usize) {
        let ch = self.opened.channels.max(1);
        let n = self.opened.consumer.slots() / ch * ch;
        if n == 0 {
            return;
        }
        self.scratch_in.clear();
        if let Ok(chunk) = self.opened.consumer.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            self.scratch_in.extend_from_slice(a);
            self.scratch_in.extend_from_slice(b);
            chunk.commit_all();
        }
        self.scratch_frames.clear();
        self.scratch_frames.extend(self.scratch_in.chunks_exact(ch).map(|f| match ch {
            1 => [f[0], f[0]],
            _ => [f[0], f[1]],
        }));

        // Drift control: proportional trim toward the target fill, capped at ±0.2 %.
        let fill = self.fifo.len() / 2;
        let error = (fill as f64 - target as f64) / target as f64;
        let trim = if self.primed { 1.0 + (error * 0.002).clamp(-0.002, 0.002) } else { 1.0 };
        self.resampler.process(&self.scratch_frames, trim, &mut self.fifo);

        if self.fifo.len() / 2 > max {
            let excess = (self.fifo.len() / 2 - target) * 2;
            self.fifo.drain(..excess);
        }
    }

    /// Adds this source's next `out.len() / 2` frames into `out`.
    pub(crate) fn mix_into(&mut self, out: &mut [f32], target: usize, gain: f32) {
        if !self.primed {
            if self.fifo.len() / 2 < target {
                return; // still filling the jitter buffer; contribute silence
            }
            self.primed = true;
        }
        let want = out.len();
        let have = self.fifo.len().min(want);
        for (o, s) in out.iter_mut().zip(self.fifo.drain(..have)) {
            *o += s * gain;
        }
        if have < want {
            // Ran dry: loopback stops delivering while nothing plays. Refill before resuming.
            self.primed = false;
        }
    }
}

pub(crate) fn frames_for_ms(ms: f64) -> usize {
    (OUT_RATE as f64 * ms / 1000.0) as usize
}

/// Gentle limiter so mic + desktop peaks don't hard-clip.
pub(crate) fn soft_clip(x: f32) -> f32 {
    if x.abs() <= 0.9 { x } else { x.signum() * (0.9 + 0.1 * ((x.abs() - 0.9) / 0.1).tanh()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_clip_is_transparent_below_threshold() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert!(soft_clip(3.0) <= 1.0);
        assert!(soft_clip(-3.0) >= -1.0);
    }
}
