//! Where the encoded video goes: the muxer arguments for a stream and an optional local recording.

use std::path::Path;

/// Muxer arguments for `output`, plus an optional local recording of the same encode.
/// The recording is fragmented MP4: playable even if the app or PC dies mid-show, and it
/// opens in every editor. A full disk stops the recording, never the stream.
pub fn output_args(output: &str, record: Option<&Path>) -> Vec<String> {
    let is_flv = output == "pipe:1"
        || output.starts_with("rtmp://")
        || output.starts_with("rtmps://")
        || output.ends_with(".flv");
    let frag_mp4 = "movflags=+frag_keyframe+empty_moov+default_base_moof";
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    match record {
        None if is_flv => {
            let mut a = s(&["-flvflags", "no_duration_filesize", "-f", "flv"]);
            a.push(output.to_string());
            a
        }
        None if output.ends_with(".mp4") => {
            let mut a = s(&["-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"]);
            a.push(output.to_string());
            a
        }
        None => vec![output.to_string()],
        Some(path) => {
            // The tee muxer treats backslashes as escapes; Windows takes forward slashes too.
            let rec = path.to_string_lossy().replace('\\', "/");
            let main =
                if is_flv { format!("[f=flv:flvflags=no_duration_filesize]{output}") } else { output.to_string() };
            let mut a = s(&["-flags:v", "+global_header", "-flags:a", "+global_header", "-f", "tee"]);
            a.push(format!("{main}|[f=mp4:{frag_mp4}:onfail=ignore]{rec}"));
            a
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_tees_the_same_encode() {
        let a = output_args("rtmp://x/live/key", Some(Path::new(r"C:\Users\a\Videos\show.mp4")));
        let last = a.last().unwrap();
        assert!(a.contains(&"tee".to_string()));
        assert!(last.starts_with("[f=flv:flvflags=no_duration_filesize]rtmp://x/live/key|[f=mp4:"));
        assert!(last.ends_with("]C:/Users/a/Videos/show.mp4"), "{last}");
        assert_eq!(output_args("pipe:1", None), ["-flvflags", "no_duration_filesize", "-f", "flv", "pipe:1"]);
    }
}
