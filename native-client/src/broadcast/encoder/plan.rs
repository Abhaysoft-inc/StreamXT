//! A [`VideoPlan`]: one pipeline at one size and bitrate, and the FFmpeg command lines it produces.

use std::path::Path;

use crate::model::Quality;
use crate::platform::display::Display;

use super::{PipelineKind, output_args};

/// Everything needed to build the FFmpeg command line.
#[derive(Clone, Debug)]
pub struct VideoPlan {
    pub kind: PipelineKind,
    pub display: Display,
    pub out_width: u32,
    pub out_height: u32,
    pub fps: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub draw_mouse: bool,
}

/// Output size that fits `target_height` while keeping the screen's aspect ratio. Never
/// upscales: a 1366x768 laptop asked for 1080p streams at 1366x768.
pub fn output_size(display: Display, target_height: u32) -> (u32, u32) {
    if display.height <= target_height {
        return (even(display.width), even(display.height));
    }
    let w = (display.width as f64 * target_height as f64 / display.height as f64).round() as u32;
    (even(w), even(target_height))
}

fn even(v: u32) -> u32 {
    (v & !1).max(2)
}

impl VideoPlan {
    pub fn new(kind: PipelineKind, display: Display, quality: Quality, video_kbps: Option<u32>) -> Self {
        let (out_width, out_height) = output_size(display, quality.height());
        Self {
            kind,
            display,
            out_width,
            out_height,
            fps: quality.fps(),
            video_kbps: video_kbps.unwrap_or_else(|| quality.video_kbps()),
            audio_kbps: if quality == Quality::P1080_30 { 160 } else { 128 },
            draw_mouse: true,
        }
    }

    /// Whether this pipeline can run with this plan's sizes at all.
    pub fn applicable(&self) -> bool {
        if self.kind.needs_native_size() {
            return self.out_width == self.display.width && self.out_height == self.display.height;
        }
        true
    }

    fn scales(&self) -> bool {
        self.out_width != self.display.width || self.out_height != self.display.height
    }

    fn gop(&self) -> u32 {
        self.fps * 2 // YouTube wants a keyframe at least every 2-4 s
    }

    /// Input arguments and filter chain for the video source. The filter chain's output is
    /// labelled `[v]`.
    pub fn video_input_args(&self) -> Vec<String> {
        let (w, h, fps) = (self.out_width, self.out_height, self.fps);
        let mouse = if self.draw_mouse { 1 } else { 0 };
        let dda = format!("ddagrab=output_idx={}:framerate={fps}:draw_mouse={mouse}", self.display.index);
        let cpu_scale = if self.scales() {
            format!("hwdownload,format=bgra,scale={w}:{h}:flags=bilinear,format=nv12")
        } else {
            "hwdownload,format=bgra,format=nv12".to_string()
        };
        let chain = match self.kind {
            PipelineKind::QsvGpu => {
                format!("{dda},hwmap=derive_device=qsv,format=qsv,vpp_qsv=w={w}:h={h}:format=nv12")
            }
            PipelineKind::AmfGpu => format!("{dda},vpp_amf=w={w}:h={h}:format=nv12"),
            PipelineKind::NvencNative | PipelineKind::AmfNative | PipelineKind::MfNative => dda,
            PipelineKind::NvencCpu
            | PipelineKind::QsvCpu
            | PipelineKind::AmfCpu
            | PipelineKind::MfCpu
            | PipelineKind::X264Cpu => format!("{dda},{cpu_scale}"),
            PipelineKind::X264Gdi => {
                return vec![
                    "-f".into(),
                    "gdigrab".into(),
                    "-framerate".into(),
                    fps.to_string(),
                    "-draw_mouse".into(),
                    mouse.to_string(),
                    "-i".into(),
                    "desktop".into(),
                    "-filter_complex".into(),
                    format!("[0:v]scale={w}:{h}:flags=bilinear,format=nv12[v]"),
                ];
            }
        };
        vec!["-filter_complex".into(), format!("{chain}[v]")]
    }

    pub fn video_encoder_args(&self) -> Vec<String> {
        let b = self.video_kbps;
        let rate = [
            "-b:v".to_string(),
            format!("{b}k"),
            "-maxrate".to_string(),
            format!("{b}k"),
            "-bufsize".to_string(),
            format!("{}k", b * 2),
        ];
        let gop = ["-g".to_string(), self.gop().to_string()];
        let mut a: Vec<String> = Vec::new();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        match self.kind {
            PipelineKind::QsvGpu | PipelineKind::QsvCpu => {
                a.extend(s(&["-c:v", "h264_qsv", "-preset", "veryfast", "-profile:v", "high"]));
                a.extend(rate);
                a.extend(gop);
                a.extend(s(&["-bf", "0", "-look_ahead", "0"]));
            }
            PipelineKind::NvencNative | PipelineKind::NvencCpu => {
                a.extend(s(&["-c:v", "h264_nvenc", "-preset", "p4", "-tune", "ll", "-rc", "cbr"]));
                a.extend(s(&["-profile:v", "high", "-zerolatency", "1"]));
                a.extend(rate);
                a.extend(gop);
                a.extend(s(&["-bf", "0"]));
            }
            PipelineKind::AmfGpu | PipelineKind::AmfNative | PipelineKind::AmfCpu => {
                a.extend(s(&["-c:v", "h264_amf", "-usage", "lowlatency", "-quality", "speed"]));
                a.extend(s(&["-rc", "cbr", "-profile:v", "high"]));
                a.extend(rate);
                a.extend(gop);
                a.extend(s(&["-bf", "0"]));
            }
            PipelineKind::MfNative | PipelineKind::MfCpu => {
                a.extend(s(&["-c:v", "h264_mf", "-hw_encoding", "1", "-rate_control", "cbr"]));
                a.extend(s(&["-scenario", "live_streaming"]));
                a.extend(rate[..2].iter().cloned());
                a.extend(gop);
            }
            PipelineKind::X264Cpu | PipelineKind::X264Gdi => {
                a.extend(s(&["-c:v", "libx264", "-preset", x264_preset(), "-tune", "zerolatency"]));
                a.extend(s(&["-profile:v", "high", "-pix_fmt", "yuv420p"]));
                a.extend(rate);
                a.extend(gop);
                a.extend(s(&["-bf", "0"]));
            }
        }
        a
    }

    /// The full command line. Audio is 48 kHz stereo f32 on stdin (mixed by the client).
    /// `output` is `pipe:1` (to the StreamXT server), an `rtmp://` URL, or a file path.
    pub fn ffmpeg_args(&self, output: &str, record: Option<&Path>) -> Vec<String> {
        let mut a: Vec<String> = [
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "verbose",
            "-nostats",
            "-progress",
            "pipe:2",
            "-stats_period",
            "1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // -nostdin only stops FFmpeg reading keyboard commands; pipe:0 below is still read.
        a.extend(self.video_input_args());
        a.extend(
            ["-thread_queue_size", "512", "-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"]
                .iter()
                .map(|s| s.to_string()),
        );
        // ddagrab lives inside the filter graph, so the audio pipe is input 0; gdigrab is a
        // real input and pushes the audio pipe to index 1.
        let audio_input = if self.kind.uses_ddagrab() { 0 } else { 1 };
        a.extend(["-map".to_string(), "[v]".to_string(), "-map".to_string(), format!("{audio_input}:a")]);
        a.extend(self.video_encoder_args());
        a.extend(["-c:a", "aac", "-b:a"].iter().map(|s| s.to_string()).chain([
            format!("{}k", self.audio_kbps),
            "-ar".into(),
            "48000".into(),
        ]));
        a.extend(output_args(output, record));
        a
    }

    /// Command line for the studio: the compositor's RGBA frames on stdin, the mixed audio
    /// (48 kHz stereo f32) from `audio_input` (a named pipe).
    pub fn studio_args(&self, audio_input: &str, output: &str, record: Option<&Path>) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let mut a = s(&[
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "warning",
            "-nostats",
            "-progress",
            "pipe:2",
            "-stats_period",
            "1",
        ]);
        a.extend(s(&["-thread_queue_size", "64", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"]));
        a.extend([format!("{}x{}", self.out_width, self.out_height), "-framerate".into(), self.fps.to_string()]);
        a.extend(s(&["-i", "pipe:0", "-thread_queue_size", "512", "-f", "f32le", "-ar", "48000", "-ac", "2", "-i"]));
        a.push(audio_input.to_string());
        a.extend(s(&["-map", "0:v", "-map", "1:a"]));
        a.extend(self.raw_input_filter());
        a.extend(self.video_encoder_args());
        a.extend(s(&["-c:a", "aac", "-b:a"]));
        a.extend([format!("{}k", self.audio_kbps), "-ar".into(), "48000".into()]);
        a.extend(output_args(output, record));
        a
    }

    /// Hardware encoders want NV12; x264 converts itself (its args set yuv420p).
    fn raw_input_filter(&self) -> Vec<String> {
        if self.kind.is_software() { Vec::new() } else { vec!["-vf".into(), "format=nv12".into()] }
    }

    /// A short test encode of a generated picture: does this encoder work here at all?
    pub fn raw_probe_args(&self, seconds: f32) -> Vec<String> {
        let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        a.push(format!("color=c=black:s={}x{}:r={}", self.out_width, self.out_height, self.fps));
        a.extend(self.raw_input_filter());
        a.extend(self.video_encoder_args());
        a.extend(["-t".to_string(), seconds.to_string(), "-f".into(), "null".into(), "-".into()]);
        a
    }

    /// A short test encode with no audio, used to see whether this pipeline runs here at all.
    pub fn probe_args(&self, seconds: f32) -> Vec<String> {
        let mut a: Vec<String> =
            ["-hide_banner", "-nostdin", "-loglevel", "error"].iter().map(|s| s.to_string()).collect();
        a.extend(self.video_input_args());
        a.extend(["-map".to_string(), "[v]".to_string()]);
        a.extend(self.video_encoder_args());
        a.extend(["-t".to_string(), seconds.to_string(), "-f".into(), "null".into(), "-".into()]);
        a
    }
}

/// Fastest acceptable x264 preset for this machine's core count.
fn x264_preset() -> &'static str {
    match std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) {
        0..=3 => "ultrafast",
        4..=7 => "superfast",
        _ => "veryfast",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_size_keeps_aspect_and_never_upscales() {
        let d = |w, h| Display { index: 0, width: w, height: h };
        assert_eq!(output_size(d(1920, 1080), 720), (1280, 720));
        assert_eq!(output_size(d(1366, 768), 720), (1280, 720));
        assert_eq!(output_size(d(1366, 768), 1080), (1366, 768));
        assert_eq!(output_size(d(2560, 1600), 720), (1152, 720));
        assert_eq!(output_size(d(1280, 1024), 720), (900, 720));
    }

    #[test]
    fn studio_args_read_raw_frames_and_a_pipe() {
        let d = Display { index: 0, width: 1280, height: 720 };
        let a =
            VideoPlan::new(PipelineKind::QsvCpu, d, Quality::P720_30, None).studio_args(r"\\.\pipe\a", "pipe:1", None);
        let j = a.join(" ");
        assert!(j.contains("-f rawvideo -pix_fmt rgba -s 1280x720 -framerate 30 -i pipe:0"), "{j}");
        assert!(j.contains(r"-i \\.\pipe\a -map 0:v -map 1:a -vf format=nv12 -c:v h264_qsv"), "{j}");
    }

    #[test]
    fn native_pipelines_only_apply_without_scaling() {
        let d = Display { index: 0, width: 1920, height: 1080 };
        assert!(!VideoPlan::new(PipelineKind::MfNative, d, Quality::P720_30, None).applicable());
        assert!(VideoPlan::new(PipelineKind::MfNative, d, Quality::P1080_30, None).applicable());
        assert!(VideoPlan::new(PipelineKind::QsvGpu, d, Quality::P720_30, None).applicable());
    }
}
