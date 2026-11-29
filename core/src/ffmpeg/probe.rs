//! `ffprobe` wrapper producing [`MediaInfo`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::proc;
use crate::Time;

#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub codec: String,
    /// Display width (after applying rotation metadata).
    pub width: u32,
    /// Display height (after applying rotation metadata).
    pub height: u32,
    pub fps: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioInfo {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub duration: Time,
    /// ffprobe `format_name`, e.g. `mov,mp4,m4a,3gp,3g2,mj2`.
    pub format_name: String,
    pub format_long_name: String,
    pub video: Option<VideoInfo>,
    pub audio: Option<AudioInfo>,
}

impl MediaInfo {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Lower-case file extension, falling back to one derived from the container.
    pub fn extension(&self) -> String {
        let ext = self
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !ext.is_empty() {
            return ext;
        }
        let first = self.format_name.split(',').next().unwrap_or_default();
        match first {
            "mov" => "mp4",
            "matroska" => "mkv",
            "mpegts" => "ts",
            "asf" => "wmv",
            "mpeg" => "mpg",
            "ogg" => "ogg",
            other if !other.is_empty() => other,
            _ => "mkv",
        }
        .to_string()
    }

    /// e.g. `1:05 · 1920×1080 · h264/aac`.
    pub fn summary(&self) -> String {
        let mut parts = vec![self.duration.short()];
        if let Some(v) = &self.video {
            parts.push(format!("{}×{}", v.width, v.height));
        }
        let codecs: Vec<&str> = [
            self.video.as_ref().map(|v| v.codec.as_str()),
            self.audio.as_ref().map(|a| a.codec.as_str()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !codecs.is_empty() {
            parts.push(codecs.join("/"));
        }
        parts.join(" · ")
    }
}

#[derive(Deserialize)]
struct ProbeOut {
    #[serde(default)]
    streams: Vec<PStream>,
    format: Option<PFormat>,
}

#[derive(Deserialize)]
struct PStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    duration: Option<String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    side_data_list: Vec<SideData>,
}

#[derive(Deserialize)]
struct SideData {
    rotation: Option<f64>,
}

#[derive(Deserialize)]
struct PFormat {
    format_name: Option<String>,
    format_long_name: Option<String>,
    duration: Option<String>,
}

fn parse_rate(s: Option<&str>) -> Option<f64> {
    let s = s?;
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (d > 0.0 && n > 0.0).then(|| n / d)
}

fn parse_secs(s: Option<&str>) -> Option<Time> {
    s?.parse::<f64>().ok().filter(|v| *v > 0.0).map(Time::from_secs_f64)
}

/// Parse ffprobe `-print_format json -show_format -show_streams` output.
pub fn parse_probe_json(path: &Path, json: &str) -> Result<MediaInfo> {
    let out: ProbeOut = serde_json::from_str(json).context("invalid ffprobe output")?;
    let format = out.format;

    let mut video = None;
    let mut audio = None;
    let mut stream_duration = Time::ZERO;

    for s in &out.streams {
        let codec = s.codec_name.clone().unwrap_or_else(|| "unknown".into());
        match s.codec_type.as_deref() {
            Some("video") if video.is_none() => {
                // Cover art in audio files is reported as a video stream.
                if s.disposition.get("attached_pic").copied().unwrap_or(0) != 0 {
                    continue;
                }
                let (Some(w), Some(h)) = (s.width, s.height) else {
                    continue;
                };
                let rotation = s
                    .side_data_list
                    .iter()
                    .find_map(|sd| sd.rotation)
                    .or_else(|| s.tags.get("rotate").and_then(|r| r.parse().ok()))
                    .unwrap_or(0.0);
                let quarter = ((rotation / 90.0).round() as i64).rem_euclid(2) == 1;
                let (width, height) = if quarter { (h, w) } else { (w, h) };
                let fps = parse_rate(s.avg_frame_rate.as_deref())
                    .or_else(|| parse_rate(s.r_frame_rate.as_deref()))
                    .filter(|f| (1.0..=240.0).contains(f))
                    .unwrap_or(30.0);
                video = Some(VideoInfo {
                    codec,
                    width,
                    height,
                    fps,
                });
            }
            Some("audio") if audio.is_none() => {
                audio = Some(AudioInfo {
                    codec,
                    sample_rate: s.sample_rate.as_deref().and_then(|r| r.parse().ok()).unwrap_or(48_000),
                    channels: s.channels.unwrap_or(2),
                });
            }
            _ => continue,
        }
        if let Some(d) = parse_secs(s.duration.as_deref()) {
            stream_duration = stream_duration.max(d);
        }
    }

    if video.is_none() && audio.is_none() {
        bail!("no audio or video stream found");
    }

    let duration = format
        .as_ref()
        .and_then(|f| parse_secs(f.duration.as_deref()))
        .unwrap_or(stream_duration);
    if duration <= Time::ZERO {
        bail!("could not determine the media duration");
    }

    Ok(MediaInfo {
        path: path.to_path_buf(),
        duration,
        format_name: format.as_ref().and_then(|f| f.format_name.clone()).unwrap_or_default(),
        format_long_name: format
            .as_ref()
            .and_then(|f| f.format_long_name.clone())
            .unwrap_or_default(),
        video,
        audio,
    })
}

/// Probe a media file with the bundled ffprobe.
pub fn probe(path: &Path) -> Result<MediaInfo> {
    let mut cmd = proc::ffprobe()?;
    cmd.args(["-print_format", "json", "-show_format", "-show_streams"])
        .arg(path);
    let out = cmd.output().context("failed to run ffprobe")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim().lines().last().unwrap_or("unsupported file"));
    }
    parse_probe_json(path, &String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROTATED_MP4: &str = r#"{
        "streams": [
            {"codec_name": "h264", "codec_type": "video", "width": 1920, "height": 1080,
             "avg_frame_rate": "30000/1001", "r_frame_rate": "30000/1001", "duration": "10.0",
             "disposition": {"attached_pic": 0},
             "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]},
            {"codec_name": "aac", "codec_type": "audio", "sample_rate": "44100", "channels": 2,
             "duration": "10.0"}
        ],
        "format": {"format_name": "mov,mp4,m4a,3gp,3g2,mj2", "format_long_name": "QuickTime / MOV",
                   "duration": "10.010000"}
    }"#;

    const MP3_WITH_COVER: &str = r#"{
        "streams": [
            {"codec_name": "mp3", "codec_type": "audio", "sample_rate": "48000", "channels": 2},
            {"codec_name": "mjpeg", "codec_type": "video", "width": 64, "height": 64,
             "avg_frame_rate": "0/0", "disposition": {"attached_pic": 1}}
        ],
        "format": {"format_name": "mp3", "duration": "2.0"}
    }"#;

    #[test]
    fn parses_rotated_video() {
        let info = parse_probe_json(Path::new("/x/clip.MP4"), ROTATED_MP4).unwrap();
        let v = info.video.as_ref().unwrap();
        assert_eq!((v.width, v.height), (1080, 1920));
        assert!((v.fps - 29.97).abs() < 0.01);
        assert_eq!(info.audio.as_ref().unwrap().sample_rate, 44_100);
        assert_eq!(info.duration, Time::from_millis(10_010));
        assert_eq!(info.extension(), "mp4");
        assert_eq!(info.summary(), "0:10 · 1080×1920 · h264/aac");
    }

    #[test]
    fn ignores_cover_art() {
        let info = parse_probe_json(Path::new("song.mp3"), MP3_WITH_COVER).unwrap();
        assert!(info.video.is_none());
        assert_eq!(info.audio.unwrap().codec, "mp3");
    }

    #[test]
    fn rejects_streamless() {
        let json = r#"{"streams": [{"codec_type": "subtitle"}], "format": {"duration": "3"}}"#;
        assert!(parse_probe_json(Path::new("a.srt"), json).is_err());
    }
}
