use std::collections::HashMap;
use std::sync::Arc;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use base64::Engine;
use chrono::Local;
use serde_json::Value;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, Mask, Paint, Path, PathBuilder, Pixmap,
    RadialGradient, Rect, SpreadMode, Stroke, Transform,
};

use crate::compositor::decoder::DecodedVideoFrame;
use crate::signaling::{P2PPeerInfo, RoomPoll};

pub struct FontSet {
    pub regular: Vec<u8>,
    pub bold: Vec<u8>,
    pub mono: Vec<u8>,
}

impl FontSet {
    pub fn load() -> Arc<Self> {
        let regular_candidates = [
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ];
        let bold_candidates = [
            "C:\\Windows\\Fonts\\segoeuib.ttf",
            "C:\\Windows\\Fonts\\arialbd.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        ];
        let mono_candidates = [
            "C:\\Windows\\Fonts\\consola.ttf",
            "C:\\Windows\\Fonts\\cour.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ];

        let read_first = |paths: &[&str]| -> Option<Vec<u8>> {
            for p in paths {
                if let Ok(bytes) = std::fs::read(p) {
                    return Some(bytes);
                }
            }
            None
        };

        let regular = read_first(&regular_candidates).unwrap_or_default();
        let bold = read_first(&bold_candidates).unwrap_or_else(|| regular.clone());
        let mono = read_first(&mono_candidates).unwrap_or_else(|| bold.clone());

        Arc::new(Self {
            regular,
            bold,
            mono,
        })
    }

    fn font_for(&self, weight: FontWeight) -> Option<FontRef<'_>> {
        let bytes = match weight {
            FontWeight::Regular => &self.regular,
            FontWeight::Bold => &self.bold,
            FontWeight::Mono => &self.mono,
        };
        if bytes.is_empty() {
            return None;
        }
        FontRef::try_from_slice(bytes).ok()
    }
}

#[derive(Clone, Copy)]
enum FontWeight {
    Regular,
    Bold,
    Mono,
}

#[derive(Clone, Copy)]
enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
enum TextBaseline {
    Top,
    Middle,
}

pub struct ImageCache {
    entries: HashMap<String, Arc<Pixmap>>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn get_or_decode(&mut self, id: &str, data_url: &str) -> Option<Arc<Pixmap>> {
        if let Some(existing) = self.entries.get(id) {
            return Some(existing.clone());
        }
        let b64_part = data_url.split_once(',').map(|(_, rhs)| rhs)?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64_part.trim())
            .ok()?;
        let dyn_img = image::load_from_memory(&decoded).ok()?.to_rgba8();
        let w = dyn_img.width();
        let h = dyn_img.height();
        let mut pix = Pixmap::new(w, h)?;
        let raw = dyn_img.into_raw();
        let dst = pix.data_mut();
        for (src_px, dst_px) in raw.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = src_px[3] as u16;
            dst_px[0] = ((src_px[0] as u16 * a) / 255) as u8;
            dst_px[1] = ((src_px[1] as u16 * a) / 255) as u8;
            dst_px[2] = ((src_px[2] as u16 * a) / 255) as u8;
            dst_px[3] = src_px[3];
        }
        let arc = Arc::new(pix);
        self.entries.insert(id.to_string(), arc.clone());
        Some(arc)
    }
}

fn parse_hex_color(hex: &str, alpha: u8) -> Color {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return Color::from_rgba8(r, g, b, alpha);
        }
    }
    Color::from_rgba8(255, 255, 255, alpha)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let radius = r.max(0.0).min(w / 2.0).min(h / 2.0);
    if radius <= 0.1 {
        return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x + radius, y);
    pb.line_to(x + w - radius, y);
    pb.quad_to(x + w, y, x + w, y + radius);
    pb.line_to(x + w, y + h - radius);
    pb.quad_to(x + w, y + h, x + w - radius, y + h);
    pb.line_to(x + radius, y + h);
    pb.quad_to(x, y + h, x, y + h - radius);
    pb.line_to(x, y + radius);
    pb.quad_to(x, y, x + radius, y);
    pb.close();
    pb.finish()
}

fn fill_solid(pixmap: &mut Pixmap, path: &Path, color: Color) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, color: Color, width: f32) {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let mut stroke = Stroke::default();
    stroke.width = width;
    stroke.line_cap = LineCap::Round;
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if let Some(rect) = Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)) {
        let mut paint = Paint::default();
        paint.set_color(color);
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn measure_text(fonts: &FontSet, weight: FontWeight, size_px: f32, text: &str) -> f32 {
    let Some(font) = fonts.font_for(weight) else {
        return text.len() as f32 * size_px * 0.55;
    };
    let scaled = font.as_scaled(PxScale::from(size_px));
    let mut width = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            width += scaled.kern(p, id);
        }
        width += scaled.h_advance(id);
        prev = Some(id);
    }
    width
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    pixmap: &mut Pixmap,
    fonts: &FontSet,
    weight: FontWeight,
    size_px: f32,
    text: &str,
    x: f32,
    y: f32,
    color: [u8; 4],
    align: TextAlign,
    baseline: TextBaseline,
) {
    let Some(font) = fonts.font_for(weight) else {
        return;
    };
    let scaled = font.as_scaled(PxScale::from(size_px));
    let text_w = measure_text(fonts, weight, size_px, text);

    let start_x = match align {
        TextAlign::Left => x,
        TextAlign::Center => x - text_w * 0.5,
        TextAlign::Right => x - text_w,
    };

    let ascent = scaled.ascent();
    let descent = scaled.descent();
    let baseline_y = match baseline {
        TextBaseline::Top => y + ascent,
        TextBaseline::Middle => y + (ascent + descent) * 0.5,
    };

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();

    let mut cursor_x = start_x;
    let mut prev = None;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        if let Some(p) = prev {
            cursor_x += scaled.kern(p, id);
        }
        let glyph = id.with_scale_and_position(
            PxScale::from(size_px),
            ab_glyph::point(cursor_x, baseline_y),
        );
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px >= 0 && px < pw && py >= 0 && py < ph {
                    let a = (cov * (color[3] as f32 / 255.0)).clamp(0.0, 1.0);
                    if a <= 0.005 {
                        return;
                    }
                    let idx = ((py as usize) * (pw as usize) + (px as usize)) * 4;
                    let inv = 1.0 - a;
                    data[idx] = (color[0] as f32 * a + data[idx] as f32 * inv) as u8;
                    data[idx + 1] = (color[1] as f32 * a + data[idx + 1] as f32 * inv) as u8;
                    data[idx + 2] = (color[2] as f32 * a + data[idx + 2] as f32 * inv) as u8;
                    data[idx + 3] = 255;
                }
            });
        }
        cursor_x += scaled.h_advance(id);
        prev = Some(id);
    }
}

struct CropRect {
    sx: f32,
    sy: f32,
    sw: f32,
    sh: f32,
    dx: f32,
    dy: f32,
    dw: f32,
    dh: f32,
}

fn compute_crop_rect(
    src_w: f32,
    src_h: f32,
    target_w: f32,
    target_h: f32,
    crop: Option<&Value>,
    mirrored: bool,
    force_fit: Option<&str>,
) -> CropRect {
    let vw = if src_w > 0.0 { src_w } else { 1280.0 };
    let vh = if src_h > 0.0 { src_h } else { 720.0 };
    let zoom = crop
        .and_then(|c| c.get("zoom").and_then(|v| v.as_f64()))
        .unwrap_or(1.0)
        .clamp(1.0, 3.0) as f32;
    let pan_x = crop
        .and_then(|c| c.get("panX").and_then(|v| v.as_f64()))
        .unwrap_or(0.0)
        .clamp(-1.0, 1.0) as f32;
    let pan_y = crop
        .and_then(|c| c.get("panY").and_then(|v| v.as_f64()))
        .unwrap_or(0.0)
        .clamp(-1.0, 1.0) as f32;
    let fit = force_fit.unwrap_or_else(|| {
        crop.and_then(|c| c.get("fit").and_then(|v| v.as_str()))
            .unwrap_or("cover")
    });
    let effective_pan_x = if mirrored { -pan_x } else { pan_x };

    if fit == "contain" {
        let sw = vw / zoom;
        let sh = vh / zoom;
        let sx = (vw - sw) * ((effective_pan_x + 1.0) * 0.5);
        let sy = (vh - sh) * ((pan_y + 1.0) * 0.5);
        let src_aspect = sw / sh;
        let dst_aspect = target_w / target_h;
        let (mut dw, mut dh, mut dx, mut dy) = (target_w, target_h, 0.0, 0.0);
        if src_aspect > dst_aspect {
            dh = target_w / src_aspect;
            dy = (target_h - dh) * 0.5;
        } else {
            dw = target_h * src_aspect;
            dx = (target_w - dw) * 0.5;
        }
        return CropRect {
            sx,
            sy,
            sw,
            sh,
            dx,
            dy,
            dw,
            dh,
        };
    }

    let src_aspect = vw / vh;
    let dst_aspect = target_w / target_h;
    let base_sw = if src_aspect > dst_aspect {
        vh * dst_aspect
    } else {
        vw
    };
    let base_sh = if src_aspect > dst_aspect {
        vh
    } else {
        vw / dst_aspect
    };
    let sw = base_sw / zoom;
    let sh = base_sh / zoom;
    let slack_x = (vw - sw).max(0.0);
    let slack_y = (vh - sh).max(0.0);
    let sx = slack_x * ((effective_pan_x + 1.0) * 0.5);
    let sy = slack_y * ((pan_y + 1.0) * 0.5);

    CropRect {
        sx,
        sy,
        sw,
        sh,
        dx: 0.0,
        dy: 0.0,
        dw: target_w,
        dh: target_h,
    }
}

#[derive(Clone, Copy)]
enum VideoFilter {
    None,
    Warm,
    Cool,
    Bw,
    Contrast,
}

impl VideoFilter {
    fn from_str(s: &str) -> Self {
        match s {
            "warm" => Self::Warm,
            "cool" => Self::Cool,
            "bw" => Self::Bw,
            "contrast" => Self::Contrast,
            _ => Self::None,
        }
    }

    #[inline]
    fn apply(self, r: u8, g: u8, b: u8) -> (u8, u8, u8) {
        match self {
            Self::None => (r, g, b),
            Self::Warm => (
                ((r as f32) * 1.08 + 12.0).min(255.0) as u8,
                ((g as f32) * 1.02 + 4.0).min(255.0) as u8,
                ((b as f32) * 0.88).min(255.0) as u8,
            ),
            Self::Cool => (
                ((r as f32) * 0.92).min(255.0) as u8,
                ((g as f32) * 1.02).min(255.0) as u8,
                ((b as f32) * 1.12 + 8.0).min(255.0) as u8,
            ),
            Self::Bw => {
                let luma = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32)
                    .clamp(0.0, 255.0);
                let c = ((luma - 128.0) * 1.12 + 128.0).clamp(0.0, 255.0) as u8;
                (c, c, c)
            }
            Self::Contrast => (
                ((r as f32 - 128.0) * 1.22 + 128.0).clamp(0.0, 255.0) as u8,
                ((g as f32 - 128.0) * 1.22 + 128.0).clamp(0.0, 255.0) as u8,
                ((b as f32 - 128.0) * 1.22 + 128.0).clamp(0.0, 255.0) as u8,
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_video_fitted(
    pixmap: &mut Pixmap,
    frame: &DecodedVideoFrame,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    mirrored: bool,
    force_fit: Option<&str>,
    crop: Option<&Value>,
    filter: VideoFilter,
    clip_mask: Option<&Mask>,
) {
    let rect = compute_crop_rect(
        frame.width as f32,
        frame.height as f32,
        w,
        h,
        crop,
        mirrored,
        force_fit,
    );

    if force_fit == Some("contain")
        || crop
            .and_then(|c| c.get("fit").and_then(|v| v.as_str()))
            .unwrap_or("cover")
            == "contain"
    {
        fill_rect(pixmap, x, y, w, h, Color::from_rgba8(9, 9, 11, 255));
    }

    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let mask_data = clip_mask.map(|m| m.data());
    let dst = pixmap.data_mut();
    let sw = frame.width as usize;
    let sh = frame.height as usize;

    let dx0 = (x + rect.dx).round().max(0.0) as i32;
    let dy0 = (y + rect.dy).round().max(0.0) as i32;
    let dx1 = (x + rect.dx + rect.dw).round().min(pw as f32) as i32;
    let dy1 = (y + rect.dy + rect.dh).round().min(ph as f32) as i32;

    if dx1 <= dx0 || dy1 <= dy0 || rect.dw <= 0.0 || rect.dh <= 0.0 {
        return;
    }

    for py in dy0..dy1 {
        let v = (py as f32 - (y + rect.dy)) / rect.dh;
        let src_y = ((rect.sy + v * rect.sh) as usize).min(sh.saturating_sub(1));
        let src_row = src_y * sw;
        let dst_row = (py as usize) * (pw as usize);

        for px in dx0..dx1 {
            let m_idx = dst_row + (px as usize);
            let alpha = if let Some(md) = mask_data {
                md[m_idx]
            } else {
                255
            };
            if alpha == 0 {
                continue;
            }

            let mut u = (px as f32 - (x + rect.dx)) / rect.dw;
            if mirrored {
                u = 1.0 - u;
            }
            let src_x = ((rect.sx + u * rect.sw) as usize).min(sw.saturating_sub(1));
            let s_off = (src_row + src_x) * 4;
            let (r, g, b) = filter.apply(
                frame.rgba[s_off],
                frame.rgba[s_off + 1],
                frame.rgba[s_off + 2],
            );

            let d_off = m_idx * 4;
            if alpha == 255 {
                dst[d_off] = r;
                dst[d_off + 1] = g;
                dst[d_off + 2] = b;
                dst[d_off + 3] = 255;
            } else {
                let a = alpha as f32 / 255.0;
                let inv = 1.0 - a;
                dst[d_off] = (r as f32 * a + dst[d_off] as f32 * inv) as u8;
                dst[d_off + 1] = (g as f32 * a + dst[d_off + 1] as f32 * inv) as u8;
                dst[d_off + 2] = (b as f32 * a + dst[d_off + 2] as f32 * inv) as u8;
                dst[d_off + 3] = 255;
            }
        }
    }
}

fn format_clock_seconds(total_seconds: u64) -> String {
    let hrs = total_seconds / 3600;
    let mins = (total_seconds % 3600) / 60;
    let secs = total_seconds % 60;
    if hrs > 0 {
        format!("{hrs:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

fn draw_stage_background(pixmap: &mut Pixmap, mode: &str, accent: Color) {
    let width = pixmap.width() as f32;
    let height = pixmap.height() as f32;
    pixmap.fill(Color::from_rgba8(9, 9, 11, 255));

    if mode == "grid" {
        let mut pb = PathBuilder::new();
        let mut x = 0.0f32;
        while x <= width {
            pb.move_to(x, 0.0);
            pb.line_to(x, height);
            x += 48.0;
        }
        let mut y = 0.0f32;
        while y <= height {
            pb.move_to(0.0, y);
            pb.line_to(width, y);
            y += 48.0;
        }
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 15), 1.0);
        }
    } else if mode == "stripes" {
        let mut pb = PathBuilder::new();
        let mut x = -height;
        while x < width + height {
            pb.move_to(x, 0.0);
            pb.line_to(x + height, height);
            x += 56.0;
        }
        if let Some(p) = pb.finish() {
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 11), 14.0);
        }
    } else if mode == "glow" {
        if let Some(grad) = RadialGradient::new(
            tiny_skia::Point::from_xy(width * 0.5, height * 0.5),
            40.0,
            tiny_skia::Point::from_xy(width * 0.5, height * 0.5),
            width * 0.65,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 26)),
                GradientStop::new(0.5, Color::from_rgba8(255, 255, 255, 8)),
                GradientStop::new(1.0, Color::from_rgba8(9, 9, 11, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            if let Some(rect) = Rect::from_xywh(0.0, 0.0, width, height) {
                let mut paint = Paint::default();
                paint.shader = grad;
                pixmap.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
        if let Some(border) = Rect::from_xywh(18.0, 18.0, width - 36.0, height - 36.0) {
            let p = PathBuilder::from_rect(border);
            let mut stroke_c = accent;
            stroke_c.set_alpha(0.2);
            stroke_path(pixmap, &p, stroke_c, 2.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_studio_frame(
    pixmap: &mut Pixmap,
    fonts: &FontSet,
    image_cache: &mut ImageCache,
    cam_frame: Option<&DecodedVideoFrame>,
    screen_frame: Option<&DecodedVideoFrame>,
    remote_frame: Option<&DecodedVideoFrame>,
    studio_state: &Value,
    remote_peer: Option<&P2PPeerInfo>,
    host_disconnected: bool,
    now_ms: u64,
    elapsed_seconds: u64,
) {
    let width = pixmap.width() as f32;
    let height = pixmap.height() as f32;

    let current_layout = studio_state
        .get("currentLayout")
        .and_then(|v| v.as_str())
        .unwrap_or("single");
    let is_camera_enabled = studio_state
        .get("isCameraEnabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let is_camera_mirrored = studio_state
        .get("isCameraMirrored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let camera_crop = studio_state.get("cameraCrop");
    let is_screen_share_enabled = studio_state
        .get("isScreenShareEnabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_guest_on_stage = studio_state
        .get("isGuestOnStage")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let host_name = studio_state
        .get("hostName")
        .and_then(|v| v.as_str())
        .unwrap_or("Host");
    let brand = studio_state.get("brand");
    let overlays = studio_state.get("overlays");
    let pinned_chat = studio_state.get("pinnedChat").filter(|v| !v.is_null());
    let active_poll: Option<RoomPoll> = studio_state
        .get("activePoll")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let show_poll_on_stream = studio_state
        .get("showPollOnStream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let state_elapsed = studio_state
        .get("elapsedSeconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(elapsed_seconds);

    let accent_hex = brand
        .and_then(|b| b.get("accentColor").and_then(|v| v.as_str()))
        .unwrap_or("#ffffff");
    let accent = parse_hex_color(accent_hex, 255);

    let show_ticker = overlays
        .and_then(|o| o.get("showTicker").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let ticker_pos = overlays
        .and_then(|o| o.get("tickerPosition").and_then(|v| v.as_str()))
        .unwrap_or("bottom");
    let ticker_height = if show_ticker { 42.0 } else { 0.0 };
    let ticker_top_offset = if show_ticker && ticker_pos == "top" {
        ticker_height
    } else {
        0.0
    };
    let ticker_bottom_offset = if show_ticker && ticker_pos != "top" {
        ticker_height
    } else {
        0.0
    };

    let bg_mode = overlays
        .and_then(|o| o.get("stageBackground").and_then(|v| v.as_str()))
        .unwrap_or("solid");
    draw_stage_background(pixmap, bg_mode, accent);

    let cam_ready = is_camera_enabled && cam_frame.is_some();
    let screen_ready = is_screen_share_enabled && screen_frame.is_some();
    let remote_active = is_guest_on_stage
        && remote_peer
            .map(|p| p.video_enabled || p.screen_sharing)
            .unwrap_or(false)
        && remote_frame.is_some();
    let video_filter = VideoFilter::from_str(
        overlays
            .and_then(|o| o.get("videoFilter").and_then(|v| v.as_str()))
            .unwrap_or("none"),
    );

    // Main Video Layer
    if current_layout == "guest" {
        if let (true, Some(rf)) = (remote_active, remote_frame) {
            let fit = if remote_peer.map(|p| p.screen_sharing).unwrap_or(false) {
                Some("contain")
            } else {
                Some("cover")
            };
            draw_video_fitted(
                pixmap,
                rf,
                0.0,
                0.0,
                width,
                height,
                false,
                fit,
                None,
                VideoFilter::None,
                None,
            );
        } else if is_guest_on_stage && remote_peer.is_some() {
            fill_rect(pixmap, 0.0, 0.0, width, height, Color::from_rgba8(24, 24, 27, 255));
            let label = format!("{} · Audio Only", remote_peer.unwrap().name);
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                28.0,
                &label,
                width * 0.5,
                height * 0.5,
                [228, 228, 231, 255],
                TextAlign::Center,
                TextBaseline::Middle,
            );
        } else {
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                26.0,
                "Waiting for guest...",
                width * 0.5,
                height * 0.5,
                [161, 161, 170, 255],
                TextAlign::Center,
                TextBaseline::Middle,
            );
        }
    } else if current_layout == "screen" && screen_ready {
        if let Some(sf) = screen_frame {
            draw_video_fitted(
                pixmap,
                sf,
                0.0,
                0.0,
                width,
                height,
                false,
                Some("contain"),
                None,
                video_filter,
                None,
            );
        }

        if let (true, Some(cf)) = (cam_ready, cam_frame) {
            let pip_shape = overlays
                .and_then(|o| o.get("pipShape").and_then(|v| v.as_str()))
                .unwrap_or("rounded");
            let pip_size = overlays
                .and_then(|o| o.get("pipSize").and_then(|v| v.as_str()))
                .unwrap_or("md");
            let pip_pos = overlays
                .and_then(|o| o.get("pipPosition").and_then(|v| v.as_str()))
                .unwrap_or("bottom-right");

            let ratio = match pip_size {
                "sm" => 0.2,
                "lg" => 0.33,
                _ => 0.26,
            };
            let cam_w = (width * ratio).round();
            let cam_h = if pip_shape == "circle" {
                cam_w
            } else {
                (cam_w * 9.0 / 16.0).round()
            };
            let margin = 20.0;
            let (cam_x, cam_y) = match pip_pos {
                "top-left" => (margin, margin + ticker_top_offset),
                "top-right" => (width - cam_w - margin, margin + ticker_top_offset),
                "bottom-left" => (margin, height - cam_h - margin - ticker_bottom_offset),
                _ => (
                    width - cam_w - margin,
                    height - cam_h - margin - ticker_bottom_offset,
                ),
            };

            let clip_path = if pip_shape == "circle" {
                PathBuilder::from_circle(cam_x + cam_w * 0.5, cam_y + cam_h * 0.5, cam_w * 0.5)
            } else {
                let rad = if pip_shape == "square" { 0.0 } else { 12.0 };
                rounded_rect_path(cam_x, cam_y, cam_w, cam_h, rad)
            };

            if let Some(ref p) = clip_path {
                if let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) {
                    mask.fill_path(p, FillRule::Winding, true, Transform::identity());
                    draw_video_fitted(
                        pixmap,
                        cf,
                        cam_x,
                        cam_y,
                        cam_w,
                        cam_h,
                        is_camera_mirrored,
                        None,
                        camera_crop,
                        video_filter,
                        Some(&mask),
                    );
                }
                stroke_path(pixmap, p, accent, 3.0);
            }
        }
    } else if current_layout == "duo" {
        let gap = 14.0;
        let pane_w = (width - gap * 3.0) * 0.5;
        let pane_h = height - gap * 2.0 - ticker_height;
        let left_x = gap;
        let right_x = gap * 2.0 + pane_w;
        let top_y = gap + ticker_top_offset;

        // Left pane: Host
        if let Some(left_path) = rounded_rect_path(left_x, top_y, pane_w, pane_h, 14.0) {
            if let (true, Some(cf)) = (cam_ready, cam_frame) {
                if let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) {
                    mask.fill_path(&left_path, FillRule::Winding, true, Transform::identity());
                    draw_video_fitted(
                        pixmap,
                        cf,
                        left_x,
                        top_y,
                        pane_w,
                        pane_h,
                        is_camera_mirrored,
                        None,
                        camera_crop,
                        video_filter,
                        Some(&mask),
                    );
                }
            } else {
                fill_solid(pixmap, &left_path, Color::from_rgba8(24, 24, 27, 255));
                stroke_path(pixmap, &left_path, Color::from_rgba8(39, 39, 42, 255), 2.0);
                let label = format!("{host_name} · Camera off");
                draw_text(
                    pixmap,
                    fonts,
                    FontWeight::Bold,
                    22.0,
                    &label,
                    left_x + pane_w * 0.5,
                    top_y + pane_h * 0.5,
                    [161, 161, 170, 255],
                    TextAlign::Center,
                    TextBaseline::Middle,
                );
            }
        }

        // Right pane: Guest
        if let Some(right_path) = rounded_rect_path(right_x, top_y, pane_w, pane_h, 14.0) {
            if let (true, Some(rf)) = (remote_active, remote_frame) {
                let fit = if remote_peer.map(|p| p.screen_sharing).unwrap_or(false) {
                    Some("contain")
                } else {
                    Some("cover")
                };
                if let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) {
                    mask.fill_path(&right_path, FillRule::Winding, true, Transform::identity());
                    draw_video_fitted(
                        pixmap,
                        rf,
                        right_x,
                        top_y,
                        pane_w,
                        pane_h,
                        false,
                        fit,
                        None,
                        VideoFilter::None,
                        Some(&mask),
                    );
                }
            } else {
                fill_solid(pixmap, &right_path, Color::from_rgba8(24, 24, 27, 255));
                stroke_path(pixmap, &right_path, Color::from_rgba8(39, 39, 42, 255), 2.0);
                let guest_label = if is_guest_on_stage && remote_peer.is_some() {
                    format!("{} · Audio Only", remote_peer.unwrap().name)
                } else {
                    "Waiting for guest...".to_string()
                };
                draw_text(
                    pixmap,
                    fonts,
                    FontWeight::Bold,
                    22.0,
                    &guest_label,
                    right_x + pane_w * 0.5,
                    top_y + pane_h * 0.5,
                    [161, 161, 170, 255],
                    TextAlign::Center,
                    TextBaseline::Middle,
                );
            }
        }
    } else if let (true, Some(cf)) = (cam_ready, cam_frame) {
        draw_video_fitted(
            pixmap,
            cf,
            0.0,
            0.0,
            width,
            height,
            is_camera_mirrored,
            None,
            camera_crop,
            video_filter,
            None,
        );
    } else {
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            26.0,
            "No video source active",
            width * 0.5,
            height * 0.5,
            [161, 161, 170, 255],
            TextAlign::Center,
            TextBaseline::Middle,
        );
    }

    // Brand Stage Frame
    let frame_style = brand
        .and_then(|b| b.get("frameStyle").and_then(|v| v.as_str()))
        .unwrap_or("minimal");
    if frame_style == "bordered" {
        if let Some(r) = Rect::from_xywh(4.0, 4.0, width - 8.0, height - 8.0) {
            stroke_path(pixmap, &PathBuilder::from_rect(r), accent, 8.0);
        }
    } else if frame_style == "rounded" {
        if let Some(p) = rounded_rect_path(10.0, 10.0, width - 20.0, height - 20.0, 20.0) {
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 56), 3.0);
        }
    }

    // Custom Image Layers
    if let Some(layers) = overlays
        .and_then(|o| o.get("imageLayers"))
        .and_then(|v| v.as_array())
    {
        for layer in layers {
            if !layer
                .get("visible")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                continue;
            }
            let Some(id) = layer.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(data_url) = layer.get("dataUrl").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(img_pix) = image_cache.get_or_decode(id, data_url) else {
                continue;
            };
            let opacity = layer
                .get("opacity")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0)
                .clamp(0.05, 1.0) as f32;
            let pos = layer
                .get("position")
                .and_then(|v| v.as_str())
                .unwrap_or("top-left");

            let mut img_paint = tiny_skia::PixmapPaint::default();
            img_paint.opacity = opacity;
            img_paint.quality = tiny_skia::FilterQuality::Bilinear;

            if pos == "full" {
                let ts = Transform::from_scale(
                    width / img_pix.width() as f32,
                    height / img_pix.height() as f32,
                );
                pixmap.draw_pixmap(0, 0, img_pix.as_ref().as_ref(), &img_paint, ts, None);
            } else {
                let scale_frac = layer
                    .get("scale")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.2)
                    .clamp(0.08, 1.0) as f32;
                let target_w = width * scale_frac;
                let target_h = target_w * (img_pix.height() as f32 / img_pix.width() as f32);
                let margin = 24.0;
                let (x, y) = match pos {
                    "top-right" => (width - target_w - margin, margin),
                    "bottom-left" => (margin, height - target_h - margin),
                    "bottom-right" => (width - target_w - margin, height - target_h - margin),
                    "center" => ((width - target_w) * 0.5, (height - target_h) * 0.5),
                    _ => (margin, margin),
                };
                let sx = target_w / img_pix.width() as f32;
                let sy = target_h / img_pix.height() as f32;
                let ts = Transform::from_scale(sx, sy).post_translate(x, y);
                pixmap.draw_pixmap(0, 0, img_pix.as_ref().as_ref(), &img_paint, ts, None);
            }
        }
    }

    // LIVE / ON AIR Badge
    let show_live_badge = overlays
        .and_then(|o| o.get("showLiveBadge").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    if show_live_badge {
        let label = overlays
            .and_then(|o| o.get("liveBadgeLabel").and_then(|v| v.as_str()))
            .unwrap_or("LIVE");
        let badge_x = 24.0;
        let badge_y = 22.0 + ticker_top_offset;
        let badge_w = if label == "ON AIR" { 104.0 } else { 88.0 };
        if let Some(p) = rounded_rect_path(badge_x, badge_y, badge_w, 34.0, 8.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(220, 38, 38, 235));
        }
        if let Some(dot) = PathBuilder::from_circle(badge_x + 18.0, badge_y + 17.0, 5.0) {
            fill_solid(pixmap, &dot, Color::WHITE);
        }
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            15.0,
            label,
            badge_x + 32.0,
            badge_y + 18.0,
            [255, 255, 255, 255],
            TextAlign::Left,
            TextBaseline::Middle,
        );
    }

    // Brand Watermark
    let show_watermark = brand
        .and_then(|b| b.get("showWatermark").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let watermark_text = brand
        .and_then(|b| b.get("watermarkText").and_then(|v| v.as_str()))
        .map(str::trim)
        .unwrap_or("");
    let wm_pos = brand
        .and_then(|b| b.get("watermarkPosition").and_then(|v| v.as_str()))
        .unwrap_or("top-right");
    if show_watermark && !watermark_text.is_empty() {
        let tw = measure_text(fonts, FontWeight::Bold, 17.0, watermark_text);
        let box_w = tw + 28.0;
        let box_h = 34.0;
        let x = if wm_pos == "top-left" {
            if show_live_badge { 136.0 } else { 24.0 }
        } else {
            width - box_w - 24.0
        };
        let y = 22.0 + ticker_top_offset;
        if let Some(p) = rounded_rect_path(x, y, box_w, box_h, 8.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 194));
            stroke_path(pixmap, &p, accent, 1.5);
        }
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            17.0,
            watermark_text,
            x + box_w * 0.5,
            y + box_h * 0.5 + 1.0,
            [255, 255, 255, 255],
            TextAlign::Center,
            TextBaseline::Middle,
        );
    }

    // Clock / Timer Widget
    let show_clock = overlays
        .and_then(|o| o.get("showClockWidget").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let clock_pos = overlays
        .and_then(|o| o.get("clockPosition").and_then(|v| v.as_str()))
        .unwrap_or("top-right");
    if show_clock {
        let clock_mode = overlays
            .and_then(|o| o.get("clockMode").and_then(|v| v.as_str()))
            .unwrap_or("elapsed");
        let time_text = if clock_mode == "clock" {
            Local::now().format("%I:%M:%S %p").to_string()
        } else if clock_mode == "countdown" {
            let secs = overlays
                .and_then(|o| o.get("countdownSeconds").and_then(|v| v.as_u64()))
                .unwrap_or(0);
            format_clock_seconds(secs)
        } else {
            format_clock_seconds(state_elapsed)
        };

        let box_w = measure_text(fonts, FontWeight::Mono, 16.0, &time_text) + 26.0;
        let box_h = 34.0;
        let (x, y) = if clock_pos == "top-left" {
            (
                if show_live_badge { 136.0 } else { 24.0 },
                22.0 + ticker_top_offset,
            )
        } else if clock_pos == "bottom-right" {
            (
                width - box_w - 24.0,
                height - ticker_bottom_offset - box_h - 20.0,
            )
        } else {
            let yy = if show_watermark && wm_pos == "top-right" {
                66.0 + ticker_top_offset
            } else {
                22.0 + ticker_top_offset
            };
            (width - box_w - 24.0, yy)
        };
        if let Some(p) = rounded_rect_path(x, y, box_w, box_h, 8.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 204));
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 46), 1.0);
        }
        draw_text(
            pixmap,
            fonts,
            FontWeight::Mono,
            16.0,
            &time_text,
            x + box_w * 0.5,
            y + box_h * 0.5 + 1.0,
            [255, 255, 255, 255],
            TextAlign::Center,
            TextBaseline::Middle,
        );
    }

    // CTA Card
    let show_cta = overlays
        .and_then(|o| o.get("showCta").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let cta_label = overlays
        .and_then(|o| o.get("ctaLabel").and_then(|v| v.as_str()))
        .map(str::trim)
        .unwrap_or("");
    let cta_text = overlays
        .and_then(|o| o.get("ctaText").and_then(|v| v.as_str()))
        .map(str::trim)
        .unwrap_or("");
    if show_cta && (!cta_label.is_empty() || !cta_text.is_empty()) {
        let label_w = if !cta_label.is_empty() {
            measure_text(fonts, FontWeight::Bold, 13.0, cta_label) + 20.0
        } else {
            0.0
        };
        let body_w = if !cta_text.is_empty() {
            measure_text(fonts, FontWeight::Bold, 15.0, cta_text) + 24.0
        } else {
            0.0
        };
        let total_w = label_w + body_w + 12.0;
        let box_h = 38.0;
        let box_x = width - total_w - 24.0;
        let box_y = height
            - ticker_bottom_offset
            - box_h
            - if show_clock && clock_pos == "bottom-right" {
                64.0
            } else {
                18.0
            };

        if let Some(p) = rounded_rect_path(box_x, box_y, total_w, box_h, 8.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 217));
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 51), 1.0);
        }
        if !cta_label.is_empty() {
            if let Some(p) = rounded_rect_path(box_x + 4.0, box_y + 4.0, label_w, box_h - 8.0, 6.0)
            {
                fill_solid(pixmap, &p, accent);
            }
            let lc = if accent_hex.eq_ignore_ascii_case("#ffffff") {
                [9, 9, 11, 255]
            } else {
                [255, 255, 255, 255]
            };
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                13.0,
                cta_label,
                box_x + 4.0 + label_w * 0.5,
                box_y + box_h * 0.5 + 1.0,
                lc,
                TextAlign::Center,
                TextBaseline::Middle,
            );
        }
        if !cta_text.is_empty() {
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                15.0,
                cta_text,
                box_x + label_w + 16.0,
                box_y + box_h * 0.5 + 1.0,
                [244, 244, 245, 255],
                TextAlign::Left,
                TextBaseline::Middle,
            );
        }
    }

    // Host Name Tag
    let show_name_tag = brand
        .and_then(|b| b.get("showNameTag").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    let show_lower_third = overlays
        .and_then(|o| o.get("showLowerThird").and_then(|v| v.as_bool()))
        .unwrap_or(false);
    if show_name_tag && !host_name.is_empty() {
        let lw = measure_text(fonts, FontWeight::Bold, 16.0, host_name) + 28.0;
        let tag_h = 32.0;
        let tag_x = 24.0;
        let tag_y = height
            - ticker_bottom_offset
            - if show_lower_third { 110.0 } else { 50.0 };
        if let Some(p) = rounded_rect_path(tag_x, tag_y, lw, tag_h, 8.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 204));
        }
        fill_rect(pixmap, tag_x, tag_y, 5.0, tag_h, accent);
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            16.0,
            host_name,
            tag_x + 14.0,
            tag_y + tag_h * 0.5 + 1.0,
            [250, 250, 250, 255],
            TextAlign::Left,
            TextBaseline::Middle,
        );
    }

    // Lower Third
    if show_lower_third {
        if let Some(ov) = overlays {
            draw_lower_third(pixmap, fonts, ov, accent_hex, accent, ticker_bottom_offset);
        }
    }

    // Pinned Chat Card
    if let Some(pc) = pinned_chat {
        let author = pc.get("author").and_then(|v| v.as_str()).unwrap_or("Viewer");
        let text = pc.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let max_w = 460.0;
        let box_h = 82.0;
        let box_x = 24.0;
        let box_y = (if show_live_badge { 72.0 } else { 24.0 }) + ticker_top_offset;
        if let Some(p) = rounded_rect_path(box_x, box_y, max_w, box_h, 12.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(17, 17, 20, 230));
            stroke_path(pixmap, &p, accent, 2.0);
        }
        let header = format!("{author} · Chat");
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            14.0,
            &header,
            box_x + 16.0,
            box_y + 14.0,
            [161, 161, 170, 255],
            TextAlign::Left,
            TextBaseline::Top,
        );
        let clipped: String = if text.chars().count() > 48 {
            format!("{}...", text.chars().take(48).collect::<String>())
        } else {
            text.to_string()
        };
        draw_text(
            pixmap,
            fonts,
            FontWeight::Regular,
            17.0,
            &clipped,
            box_x + 16.0,
            box_y + 40.0,
            [244, 244, 245, 255],
            TextAlign::Left,
            TextBaseline::Top,
        );
    }

    // Active Poll Card
    if show_poll_on_stream {
        if let Some(poll) = active_poll {
            let card_w = 340.0;
            let row_h = 34.0;
            let card_h = 64.0 + poll.options.len() as f32 * (row_h + 8.0);
            let card_x = width - card_w - 24.0;
            let card_y =
                (if show_watermark && wm_pos == "top-right" {
                    72.0
                } else {
                    24.0
                }) + ticker_top_offset;
            let total_votes: i64 = poll.options.iter().map(|o| o.votes.max(0)).sum();

            if let Some(p) = rounded_rect_path(card_x, card_y, card_w, card_h, 12.0) {
                fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 230));
                stroke_path(pixmap, &p, accent, 2.0);
            }
            let q_text: String = if poll.question.chars().count() > 34 {
                format!("{}...", poll.question.chars().take(34).collect::<String>())
            } else {
                poll.question.clone()
            };
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                16.0,
                &q_text,
                card_x + 16.0,
                card_y + 16.0,
                [255, 255, 255, 255],
                TextAlign::Left,
                TextBaseline::Top,
            );

            for (idx, opt) in poll.options.iter().enumerate() {
                let pct = if total_votes > 0 {
                    ((opt.votes.max(0) as f32 / total_votes as f32) * 100.0).round() as i32
                } else {
                    0
                };
                let opt_y = card_y + 50.0 + idx as f32 * (row_h + 8.0);
                let opt_w = card_w - 32.0;
                if let Some(p) = rounded_rect_path(card_x + 16.0, opt_y, opt_w, row_h, 8.0) {
                    fill_solid(pixmap, &p, Color::from_rgba8(39, 39, 42, 217));
                }
                if pct > 0 {
                    if let Some(p) = rounded_rect_path(
                        card_x + 16.0,
                        opt_y,
                        opt_w * (pct as f32 / 100.0),
                        row_h,
                        8.0,
                    ) {
                        let mut bar_c = accent;
                        bar_c.set_alpha(0.4);
                        fill_solid(pixmap, &p, bar_c);
                    }
                }
                let lbl: String = opt.label.chars().take(24).collect();
                draw_text(
                    pixmap,
                    fonts,
                    FontWeight::Bold,
                    14.0,
                    &lbl,
                    card_x + 28.0,
                    opt_y + row_h * 0.5 + 1.0,
                    [244, 244, 245, 255],
                    TextAlign::Left,
                    TextBaseline::Middle,
                );
                let pct_str = format!("{pct}%");
                draw_text(
                    pixmap,
                    fonts,
                    FontWeight::Bold,
                    14.0,
                    &pct_str,
                    card_x + card_w - 28.0,
                    opt_y + row_h * 0.5 + 1.0,
                    [244, 244, 245, 255],
                    TextAlign::Right,
                    TextBaseline::Middle,
                );
            }
        }
    }

    // Scrolling Ticker
    let ticker_text = overlays
        .and_then(|o| o.get("tickerText").and_then(|v| v.as_str()))
        .map(str::trim)
        .unwrap_or("");
    if show_ticker && !ticker_text.is_empty() {
        let ticker_y = if ticker_pos == "top" {
            0.0
        } else {
            height - ticker_height
        };
        let speed = match overlays
            .and_then(|o| o.get("tickerSpeed").and_then(|v| v.as_str()))
            .unwrap_or("normal")
        {
            "slow" => 50.0,
            "fast" => 150.0,
            _ => 90.0,
        };
        fill_rect(
            pixmap,
            0.0,
            ticker_y,
            width,
            ticker_height,
            Color::from_rgba8(9, 9, 11, 235),
        );
        let line_y = if ticker_pos == "top" {
            ticker_height - 3.0
        } else {
            ticker_y
        };
        fill_rect(pixmap, 0.0, line_y, width, 3.0, accent);

        let full_text = format!("   {ticker_text}   •   ");
        let text_w = measure_text(fonts, FontWeight::Bold, 17.0, &full_text).max(300.0);
        let offset = ((now_ms as f32 / 1000.0) * speed) % text_w;
        let mut x = -offset;
        while x < width + text_w {
            draw_text(
                pixmap,
                fonts,
                FontWeight::Bold,
                17.0,
                &full_text,
                x,
                ticker_y + ticker_height * 0.5 + 1.0,
                [250, 250, 250, 255],
                TextAlign::Left,
                TextBaseline::Middle,
            );
            x += text_w;
        }
    }

    // Full-screen Scene Overlay (or Auto BRB if host disconnected)
    let scene_mode = if host_disconnected {
        "brb"
    } else {
        overlays
            .and_then(|o| o.get("sceneMode").and_then(|v| v.as_str()))
            .unwrap_or("none")
    };
    if scene_mode != "none" && !scene_mode.is_empty() {
        let dim = overlays
            .and_then(|o| o.get("sceneDimOpacity").and_then(|v| v.as_f64()))
            .unwrap_or(0.85)
            .clamp(0.1, 1.0);
        fill_rect(
            pixmap,
            0.0,
            0.0,
            width,
            height,
            Color::from_rgba8(9, 9, 11, (dim * 255.0) as u8),
        );
        if let Some(b) = rounded_rect_path(40.0, 40.0, width - 80.0, height - 80.0, 24.0) {
            stroke_path(pixmap, &b, Color::from_rgba8(255, 255, 255, 30), 2.0);
        }

        let card_w = 680.0;
        let card_h = if scene_mode == "starting" { 250.0 } else { 190.0 };
        let card_x = (width - card_w) * 0.5;
        let card_y = (height - card_h) * 0.5;
        if let Some(c) = rounded_rect_path(card_x, card_y, card_w, card_h, 20.0) {
            fill_solid(pixmap, &c, Color::from_rgba8(24, 24, 27, 235));
            stroke_path(pixmap, &c, accent, 2.0);
        }

        let scene_title = if host_disconnected {
            "Reconnecting..."
        } else {
            overlays
                .and_then(|o| o.get("sceneTitle").and_then(|v| v.as_str()))
                .unwrap_or("Stream Starting Soon")
        };
        draw_text(
            pixmap,
            fonts,
            FontWeight::Bold,
            38.0,
            scene_title,
            width * 0.5,
            card_y + 64.0,
            [255, 255, 255, 255],
            TextAlign::Center,
            TextBaseline::Middle,
        );

        let scene_sub = if host_disconnected {
            "Host connection interrupted — broadcast stays live"
        } else {
            overlays
                .and_then(|o| o.get("sceneSubtitle").and_then(|v| v.as_str()))
                .unwrap_or("")
        };
        if !scene_sub.is_empty() {
            draw_text(
                pixmap,
                fonts,
                FontWeight::Regular,
                20.0,
                scene_sub,
                width * 0.5,
                card_y + 118.0,
                [161, 161, 170, 255],
                TextAlign::Center,
                TextBaseline::Middle,
            );
        }

        if scene_mode == "starting" {
            let secs = overlays
                .and_then(|o| o.get("countdownSeconds").and_then(|v| v.as_u64()))
                .unwrap_or(0);
            let clock = format_clock_seconds(secs);
            let ac = [
                (accent.red() * 255.0) as u8,
                (accent.green() * 255.0) as u8,
                (accent.blue() * 255.0) as u8,
                255,
            ];
            draw_text(
                pixmap,
                fonts,
                FontWeight::Mono,
                44.0,
                &clock,
                width * 0.5,
                card_y + 188.0,
                ac,
                TextAlign::Center,
                TextBaseline::Middle,
            );
        }
    }
}

fn draw_lower_third(
    pixmap: &mut Pixmap,
    fonts: &FontSet,
    overlays: &Value,
    accent_hex: &str,
    accent: Color,
    bottom_offset: f32,
) {
    let title = overlays
        .get("lowerThirdTitle")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let subtitle = overlays
        .get("lowerThirdSubtitle")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if title.is_empty() && subtitle.is_empty() {
        return;
    }

    let style = overlays
        .get("lowerThirdStyle")
        .and_then(|v| v.as_str())
        .unwrap_or("modern");
    let align = overlays
        .get("lowerThirdAlign")
        .and_then(|v| v.as_str())
        .unwrap_or("left");
    let width = pixmap.width() as f32;
    let height = pixmap.height() as f32;

    let title_w = measure_text(fonts, FontWeight::Bold, 22.0, title);
    let sub_w = measure_text(fonts, FontWeight::Regular, 15.0, subtitle);
    let box_w = (title_w.max(sub_w) + 56.0).min(width - 48.0);
    let box_h = if !subtitle.is_empty() { 76.0 } else { 48.0 };

    let box_x = match align {
        "center" => (width - box_w) * 0.5,
        "right" => width - box_w - 24.0,
        _ => 24.0,
    };
    let box_y = height - bottom_offset - box_h - 18.0;

    if style == "minimal" {
        if let Some(p) = rounded_rect_path(box_x, box_y, box_w, box_h, 6.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 184));
        }
        fill_rect(pixmap, box_x, box_y + box_h - 3.0, box_w, 3.0, accent);
    } else if style == "glass" {
        if let Some(p) = rounded_rect_path(box_x, box_y, box_w, box_h, 14.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(24, 24, 27, 174));
            stroke_path(pixmap, &p, Color::from_rgba8(255, 255, 255, 61), 1.5);
        }
    } else if style == "block" {
        if let Some(p) = rounded_rect_path(box_x, box_y, box_w, box_h, 8.0) {
            fill_solid(pixmap, &p, accent);
        }
    } else if style == "broadcast" {
        fill_rect(pixmap, box_x, box_y, box_w, box_h, Color::from_rgba8(9, 9, 11, 235));
        fill_rect(pixmap, box_x, box_y, 8.0, box_h, accent);
        fill_rect(
            pixmap,
            box_x + 8.0,
            box_y,
            box_w - 8.0,
            2.0,
            Color::from_rgba8(255, 255, 255, 36),
        );
    } else {
        if let Some(p) = rounded_rect_path(box_x, box_y, box_w, box_h, 10.0) {
            fill_solid(pixmap, &p, Color::from_rgba8(9, 9, 11, 220));
        }
        fill_rect(pixmap, box_x, box_y, 6.0, box_h, accent);
    }

    let light_block = style == "block" && accent_hex.eq_ignore_ascii_case("#ffffff");
    let tc = if light_block {
        [9, 9, 11, 255]
    } else {
        [255, 255, 255, 255]
    };
    let sc = if light_block {
        [39, 39, 42, 255]
    } else {
        [212, 212, 216, 255]
    };

    let (tx, ta) = if align == "center" {
        (box_x + box_w * 0.5, TextAlign::Center)
    } else {
        (box_x + 20.0, TextAlign::Left)
    };
    draw_text(
        pixmap,
        fonts,
        FontWeight::Bold,
        22.0,
        title,
        tx,
        box_y + 12.0,
        tc,
        ta,
        TextBaseline::Top,
    );
    if !subtitle.is_empty() {
        draw_text(
            pixmap,
            fonts,
            FontWeight::Regular,
            15.0,
            subtitle,
            tx,
            box_y + 44.0,
            sc,
            ta,
            TextBaseline::Top,
        );
    }
}
