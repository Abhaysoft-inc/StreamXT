//! Rate conversion to the mixer's 48 kHz, with a ratio that can be nudged to follow clock drift.

use super::OUT_RATE;
use std::collections::VecDeque;

/// Linear resampler to 48 kHz stereo whose ratio can be trimmed for drift correction.
pub(crate) struct Resampler {
    base_step: f64,
    pos: f64,
    hist: Vec<[f32; 2]>,
}

impl Resampler {
    pub(crate) fn new(in_rate: u32) -> Self {
        Self::between(in_rate, OUT_RATE)
    }

    pub(crate) fn between(in_rate: u32, out_rate: u32) -> Self {
        Self { base_step: in_rate as f64 / out_rate as f64, pos: 0.0, hist: Vec::new() }
    }

    /// `trim` > 1 consumes input slightly faster (buffer too full), < 1 slower.
    pub(crate) fn process(&mut self, input: &[[f32; 2]], trim: f64, out: &mut VecDeque<f32>) {
        self.hist.extend_from_slice(input);
        let step = self.base_step * trim;
        while self.pos + 1.0 < self.hist.len() as f64 {
            let i = self.pos as usize;
            let f = (self.pos - i as f64) as f32;
            let (a, b) = (self.hist[i], self.hist[i + 1]);
            out.push_back(a[0] + (b[0] - a[0]) * f);
            out.push_back(a[1] + (b[1] - a[1]) * f);
            self.pos += step;
        }
        let consumed = (self.pos as usize).min(self.hist.len());
        self.hist.drain(..consumed);
        self.pos -= consumed as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_passthrough_at_48k() {
        let mut r = Resampler::new(48_000);
        let mut out = VecDeque::new();
        let input: Vec<[f32; 2]> = (0..100).map(|i| [i as f32, -(i as f32)]).collect();
        r.process(&input, 1.0, &mut out);
        // The last input frame is held back as interpolation history.
        assert_eq!(out.len() / 2, 99);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[2 * 50], 50.0);
        assert_eq!(out[2 * 50 + 1], -50.0);
    }

    #[test]
    fn resampler_converts_44k1_rate() {
        let mut r = Resampler::new(44_100);
        let mut out = VecDeque::new();
        let input = vec![[0.5f32, 0.5]; 44_100];
        r.process(&input, 1.0, &mut out);
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() < 3, "got {frames}");
    }
}
