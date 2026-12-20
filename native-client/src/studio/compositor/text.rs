//! Name tags drawn into the video: text on an optional translucent pill, rendered once and
//! cached, then alpha-blended each frame (a few thousand pixels, nothing per glyph).

use std::collections::HashMap;
use std::sync::Arc;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};

static FONT: &[u8] = include_bytes!("../../../assets/fonts/figtree-600.ttf");

/// A premultiplied RGBA bitmap.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    /// White text on a dark pill (name tags).
    Pill,
    /// Soft grey text, no background (empty-tile captions).
    Caption,
}

pub struct Labels {
    font: FontRef<'static>,
    cache: HashMap<(String, u32, Style), Arc<Bitmap>>,
}

impl Labels {
    pub fn new() -> Self {
        Self { font: FontRef::try_from_slice(FONT).expect("bundled font"), cache: HashMap::new() }
    }

    pub fn get(&mut self, text: &str, px: u32, style: Style) -> Arc<Bitmap> {
        if self.cache.len() > 64 {
            self.cache.clear();
        }
        let key = (text.to_string(), px, style);
        if let Some(b) = self.cache.get(&key) {
            return b.clone();
        }
        let b = Arc::new(self.render(text, px as f32, style));
        self.cache.insert(key, b.clone());
        b
    }

    fn render(&self, text: &str, px: f32, style: Style) -> Bitmap {
        let font = self.font.as_scaled(PxScale::from(px));
        let mut glyphs = Vec::new();
        let mut x = 0f32;
        let mut prev = None;
        for c in text.chars() {
            let id = font.glyph_id(c);
            if let Some(p) = prev {
                x += font.kern(p, id);
            }
            glyphs.push(id.with_scale_and_position(px, ab_glyph::point(x, font.ascent())));
            x += font.h_advance(id);
            prev = Some(id);
        }
        let text_w = x.ceil();
        let text_h = (font.ascent() - font.descent()).ceil();
        let (pad_x, pad_y) = match style {
            Style::Pill => ((px * 0.62).round(), (px * 0.34).round()),
            Style::Caption => (2.0, 2.0),
        };
        let width = (text_w + pad_x * 2.0).max(1.0) as u32;
        let height = (text_h + pad_y * 2.0).max(1.0) as u32;
        let mut rgba = vec![0u8; (width * height * 4) as usize];

        if style == Style::Pill {
            let r = height as f32 / 2.0;
            for y in 0..height {
                for xx in 0..width {
                    let cov = rounded_rect_coverage(xx as f32 + 0.5, y as f32 + 0.5, width as f32, height as f32, r);
                    if cov > 0.0 {
                        let a = 0.62 * cov;
                        let i = ((y * width + xx) * 4) as usize;
                        // rgb(14,16,22) premultiplied
                        rgba[i] = (14.0 * a) as u8;
                        rgba[i + 1] = (16.0 * a) as u8;
                        rgba[i + 2] = (22.0 * a) as u8;
                        rgba[i + 3] = (255.0 * a) as u8;
                    }
                }
            }
        }

        let color: [f32; 3] = match style {
            Style::Pill => [255.0, 255.0, 255.0],
            Style::Caption => [150.0, 156.0, 168.0],
        };
        for g in glyphs {
            let Some(outline) = self.font.outline_glyph(g) else { continue };
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let x = gx as i32 + bounds.min.x as i32 + pad_x as i32;
                let y = gy as i32 + bounds.min.y as i32 + pad_y as i32;
                if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                    return;
                }
                let i = ((y as u32 * width + x as u32) * 4) as usize;
                let a = cov.clamp(0.0, 1.0);
                for c in 0..3 {
                    rgba[i + c] = (color[c] * a + rgba[i + c] as f32 * (1.0 - a)) as u8;
                }
                rgba[i + 3] = (255.0 * a + rgba[i + 3] as f32 * (1.0 - a)) as u8;
            });
        }
        Bitmap { width, height, rgba }
    }
}

/// Fraction of the pixel centred at (x, y) inside a `w`×`h` rect with corner radius `r`.
pub fn rounded_rect_coverage(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = x.clamp(r, w - r);
    let cy = y.clamp(r, h - r);
    let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
    (r - d + 0.5).clamp(0.0, 1.0)
}

/// Draws premultiplied `src` onto the RGBA canvas at (x, y), clipped to the canvas.
pub fn blend(canvas: &mut [u8], cw: u32, ch: u32, src: &Bitmap, x: i32, y: i32) {
    for sy in 0..src.height as i32 {
        let dy = y + sy;
        if dy < 0 || dy >= ch as i32 {
            continue;
        }
        for sx in 0..src.width as i32 {
            let dx = x + sx;
            if dx < 0 || dx >= cw as i32 {
                continue;
            }
            let si = ((sy as u32 * src.width + sx as u32) * 4) as usize;
            let a = src.rgba[si + 3] as u32;
            if a == 0 {
                continue;
            }
            let di = ((dy as u32 * cw + dx as u32) * 4) as usize;
            for c in 0..3 {
                let d = canvas[di + c] as u32;
                canvas[di + c] = (src.rgba[si + c] as u32 + d * (255 - a) / 255).min(255) as u8;
            }
            canvas[di + 3] = 255;
        }
    }
}
