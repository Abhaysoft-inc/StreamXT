//! Drawing the program picture: scaled sources, rounded corners, name tags.

use std::sync::Arc;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use super::layout::{Scene, Tile, tiles};
use super::text::{self, Labels, Style};
use crate::studio::{Frame, SOURCES, SourceId};

pub(super) const PLACEHOLDER: [u8; 3] = [30, 33, 41];

pub(super) struct Renderer {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) bg: Vec<u8>,
    pub(super) resizer: Resizer,
    pub(super) tile: Vec<u8>,
    /// Scratch for a letterboxed picture before it goes into `tile`.
    pub(super) fit: Vec<u8>,
    pub(super) labels: Labels,
}

impl Renderer {
    pub(super) fn new(w: u32, h: u32) -> Self {
        // A quiet dark gradient: reads as "studio" and makes faces the brightest thing.
        let mut bg = vec![255u8; (w * h * 4) as usize];
        for y in 0..h {
            let t = y as f32 / h.max(1) as f32;
            let px = [16.0 + 8.0 * t, 18.0 + 9.0 * t, 24.0 + 10.0 * t];
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                bg[i] = px[0] as u8;
                bg[i + 1] = px[1] as u8;
                bg[i + 2] = px[2] as u8;
            }
        }
        Self { w, h, bg, resizer: Resizer::new(), tile: Vec::new(), fit: Vec::new(), labels: Labels::new() }
    }

    pub(super) fn render(&mut self, out: &mut [u8], scene: &Scene, frames: &[Option<Arc<Frame>>; SOURCES]) {
        out.copy_from_slice(&self.bg);
        let layout = tiles(scene, self.w, self.h);
        for t in &layout {
            let name = scene.names[t.id.index()].trim();
            match &frames[t.id.index()] {
                // A screen is shown whole: cropping would cut off menus and text.
                Some(f) if t.id == SourceId::Screen => self.draw_fit(out, f, t),
                Some(f) => self.draw_frame(out, f, t),
                None => {
                    self.fill(out, t, PLACEHOLDER);
                    let caption = if name.is_empty() { t.id.label() } else { name };
                    let px = (t.h as f32 * if t.small { 0.14 } else { 0.06 }).clamp(10.0, 40.0) as u32;
                    let b = self.labels.get(caption, px, Style::Caption);
                    let x = t.x as i32 + (t.w as i32 - b.width as i32) / 2;
                    let y = t.y as i32 + (t.h as i32 - b.height as i32) / 2;
                    text::blend(out, self.w, self.h, &b, x, y);
                }
            }
            if scene.show_names && !name.is_empty() && frames[t.id.index()].is_some() {
                let px = (self.h as f32 * if t.small { 0.02 } else { 0.026 }).max(10.0) as u32;
                let b = self.labels.get(name, px, Style::Pill);
                let m = (self.h as f32 * if t.small { 0.012 } else { 0.022 }).round() as i32;
                text::blend(out, self.w, self.h, &b, t.x as i32 + m, (t.y + t.h) as i32 - m - b.height as i32);
            }
        }
    }

    /// Scales `f` to cover the tile (cropping the overflow, slightly above centre where faces
    /// usually are) and draws it with rounded corners.
    pub(super) fn draw_frame(&mut self, out: &mut [u8], f: &Frame, t: &Tile) {
        if f.width == t.w && f.height == t.h {
            blit(out, self.w, &f.rgba, t, &self.bg);
            return;
        }
        let scale = (t.w as f64 / f.width as f64).max(t.h as f64 / f.height as f64);
        let cw = (t.w as f64 / scale).min(f.width as f64);
        let chh = (t.h as f64 / scale).min(f.height as f64);
        let cx = (f.width as f64 - cw) / 2.0;
        let cy = (f.height as f64 - chh) * 0.4;
        self.tile.resize((t.w * t.h * 4) as usize, 0);
        let (Ok(src), Ok(mut dst)) = (
            ImageRef::new(f.width, f.height, &f.rgba, PixelType::U8x4),
            Image::from_slice_u8(t.w, t.h, &mut self.tile, PixelType::U8x4),
        ) else {
            return;
        };
        let opts = ResizeOptions::new()
            .crop(cx, cy, cw, chh)
            .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
            .use_alpha(false);
        if self.resizer.resize(&src, &mut dst, &opts).is_ok() {
            blit(out, self.w, &self.tile, t, &self.bg);
        }
    }

    /// Scales `f` to fit inside the tile, centred on a dark background (letterboxing).
    pub(super) fn draw_fit(&mut self, out: &mut [u8], f: &Frame, t: &Tile) {
        let scale = (t.w as f64 / f.width as f64).min(t.h as f64 / f.height as f64);
        let iw = ((f.width as f64 * scale).round() as u32).clamp(1, t.w);
        let ih = ((f.height as f64 * scale).round() as u32).clamp(1, t.h);
        self.tile.clear();
        self.tile.extend(std::iter::repeat_n([10, 11, 15, 255], (t.w * t.h) as usize).flatten());
        let picture: &[u8] = if iw == f.width && ih == f.height {
            &f.rgba
        } else {
            self.fit.resize((iw * ih * 4) as usize, 0);
            let (Ok(src), Ok(mut dst)) = (
                ImageRef::new(f.width, f.height, &f.rgba, PixelType::U8x4),
                Image::from_slice_u8(iw, ih, &mut self.fit, PixelType::U8x4),
            ) else {
                return;
            };
            let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear)).use_alpha(false);
            if self.resizer.resize(&src, &mut dst, &opts).is_err() {
                return;
            }
            &self.fit
        };
        let (ox, oy) = ((t.w - iw) / 2, (t.h - ih) / 2);
        let row = (iw * 4) as usize;
        for y in 0..ih {
            let s = (y * iw * 4) as usize;
            let d = (((oy + y) * t.w + ox) * 4) as usize;
            self.tile[d..d + row].copy_from_slice(&picture[s..s + row]);
        }
        blit(out, self.w, &self.tile, t, &self.bg);
    }

    pub(super) fn fill(&mut self, out: &mut [u8], t: &Tile, rgb: [u8; 3]) {
        self.tile.clear();
        self.tile.extend(std::iter::repeat_n([rgb[0], rgb[1], rgb[2], 255], (t.w * t.h) as usize).flatten());
        blit(out, self.w, &self.tile, t, &self.bg);
    }
}

/// Copies a `t.w`×`t.h` RGBA picture into the canvas, anti-aliasing the rounded corners
/// against the background.
pub(super) fn blit(out: &mut [u8], cw: u32, src: &[u8], t: &Tile, bg: &[u8]) {
    let row_len = (t.w * 4) as usize;
    let r = t.radius.min(t.w / 2).min(t.h / 2);
    for row in 0..t.h {
        let s = (row as usize) * row_len;
        let d = (((t.y + row) * cw + t.x) * 4) as usize;
        out[d..d + row_len].copy_from_slice(&src[s..s + row_len]);
        if r == 0 || (row >= r && row < t.h - r) {
            continue;
        }
        for col in (0..r).chain(t.w - r..t.w) {
            let cov = text::rounded_rect_coverage(col as f32 + 0.5, row as f32 + 0.5, t.w as f32, t.h as f32, r as f32);
            if cov >= 1.0 {
                continue;
            }
            let i = d + (col * 4) as usize;
            for c in 0..3 {
                out[i + c] = (out[i + c] as f32 * cov + bg[i + c] as f32 * (1.0 - cov)) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::Layout;
    use super::*;

    /// `present` lists cam 1, cam 2, guest, screen.
    fn scene(layout: Layout, present: [bool; SOURCES]) -> Scene {
        Scene { layout, present, ..Default::default() }
    }

    #[test]
    fn renders_without_panicking() {
        let mut r = Renderer::new(320, 180);
        let mut out = vec![0u8; 320 * 180 * 4];
        let cam = Arc::new(Frame { width: 64, height: 48, rgba: [200u8, 120, 90, 255].repeat(64 * 48) });
        let screen = Arc::new(Frame { width: 80, height: 50, rgba: [250u8, 250, 250, 255].repeat(80 * 50) });
        for layout in [Layout::Grid, Layout::Pip(SourceId::Screen)] {
            let mut s = scene(layout, [true, true, true, true]);
            s.names = ["Ana".into(), "Ben".into(), "Guest".into(), String::new()];
            r.render(&mut out, &s, &[Some(cam.clone()), None, Some(cam.clone()), Some(screen.clone())]);
            assert!(out.chunks_exact(4).all(|p| p[3] == 255));
        }
    }

    #[test]
    fn screen_is_letterboxed_not_cropped() {
        // A 16:10 screen alone on a 16:9 canvas: full width is impossible, so bars appear
        // left and right and the white picture's middle reaches top and bottom.
        let mut r = Renderer::new(320, 180);
        let mut out = vec![0u8; 320 * 180 * 4];
        let screen = Arc::new(Frame { width: 160, height: 100, rgba: [255u8, 255, 255, 255].repeat(160 * 100) });
        let s = scene(Layout::Solo(SourceId::Screen), [false, false, false, true]);
        r.render(&mut out, &s, &[None, None, None, Some(screen)]);
        let px = |x: usize, y: usize| out[(y * 320 + x) * 4];
        assert!(px(2, 90) < 40, "bar on the left");
        assert!(px(317, 90) < 40, "bar on the right");
        assert!(px(160, 1) > 200 && px(160, 178) > 200, "the picture spans the full height");
    }
}
