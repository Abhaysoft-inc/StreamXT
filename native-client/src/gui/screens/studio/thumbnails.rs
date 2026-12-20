//! Small previews of each source for the rail.

use crate::gui::prelude::*;

/// Size of the source thumbnails in the rail (16:9).
pub(crate) const THUMB: [usize; 2] = [256, 144];

impl App {
    /// Small live pictures of every source for the rail, a few times a second.
    pub(crate) fn refresh_thumbnails(&mut self, ctx: &egui::Context) {
        if self.thumbs_at.is_some_and(|t| t.elapsed() < Duration::from_millis(150)) {
            return;
        }
        self.thumbs_at = Some(Instant::now());
        let Some(studio) = &self.studio else { return };
        for id in SourceId::ALL {
            let slot = &mut self.thumbs[id.index()];
            match studio.hub.frame(id) {
                Some(f) => {
                    let img = thumbnail(&f, id == SourceId::Screen);
                    match slot {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            *slot = Some(ctx.load_texture(
                                format!("thumb-{}", id.index()),
                                img,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                }
                None => *slot = None,
            }
        }
    }
}

/// A small 16:9 picture of `f`: cropped to fill for people, letterboxed for a screen.
pub(crate) fn thumbnail(f: &studio::Frame, contain: bool) -> egui::ColorImage {
    let [w, h] = THUMB;
    let (fw, fh) = (f.width as f32, f.height as f32);
    let s = if contain { (w as f32 / fw).min(h as f32 / fh) } else { (w as f32 / fw).max(h as f32 / fh) };
    let (ox, oy) = ((w as f32 - fw * s) / 2.0, (h as f32 - fh * s) / 2.0);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let sy = (y as f32 + 0.5 - oy) / s;
        for x in 0..w {
            let o = (y * w + x) * 4;
            let sx = (x as f32 + 0.5 - ox) / s;
            if sx < 0.0 || sy < 0.0 || sx >= fw || sy >= fh {
                out[o..o + 4].copy_from_slice(&[10, 11, 15, 255]);
                continue;
            }
            let i = (sy as usize * f.width as usize + sx as usize) * 4;
            out[o..o + 3].copy_from_slice(&f.rgba[i..i + 3]);
            out[o + 3] = 255;
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([w, h], &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_are_16_by_9_and_letterbox_screens() {
        let tall = studio::Frame { width: 100, height: 100, rgba: [255u8, 255, 255, 255].repeat(100 * 100) };
        let img = thumbnail(&tall, true);
        assert_eq!(img.resolution(), THUMB);
        assert!(img.pixels()[THUMB[0] * 72].r() < 20, "bars at the sides of a square screen");
        let img = thumbnail(&tall, false);
        assert!(img.pixels()[THUMB[0] * 72].r() > 200, "a camera fills the frame");
    }
}
