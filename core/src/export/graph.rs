//! Translate a [`Project`] into an ffmpeg command line.
//!
//! Compositing rule (shared with the preview): every video clip is scaled and
//! letterboxed to the output canvas, so the top-most visible clip at any time
//! fully covers the ones below. Audio of every unmuted clip is mixed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::Time;
use crate::ffmpeg::encoders::{self, EncoderChoice, Encoders};
use crate::ffmpeg::frames::fit_filter;
use crate::model::{ClipId, Project};

pub const AUDIO_RATE: u32 = 48_000;

#[derive(Clone, Debug, PartialEq)]
pub enum OutputFormat {
    /// H.264 + AAC in MP4.
    Mp4,
    /// MP3 (audio only).
    Mp3,
    /// Same container and codecs as one of the sources.
    Original {
        ext: String,
        video_codec: Option<String>,
        audio_codec: Option<String>,
    },
}

impl OutputFormat {
    pub fn extension(&self) -> &str {
        match self {
            OutputFormat::Mp4 => "mp4",
            OutputFormat::Mp3 => "mp3",
            OutputFormat::Original { ext, .. } => ext,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormatChoice {
    /// One-line description, e.g. `Original — MP4 (h264 / aac), from a.mp4`.
    pub label: String,
    /// Short title and detail line for list rows.
    pub title: String,
    pub subtitle: String,
    pub format: OutputFormat,
}

/// Formats offered in the export dialog. "Original" entries come first, in
/// timeline order, so the default is the format of the first clip.
pub fn format_choices(project: &Project) -> Vec<FormatChoice> {
    let video_out = project.output_has_video();
    let in_range = project.cropped_to_range();
    if in_range.visible_video_clips().is_empty() && in_range.audible_clips().is_empty() {
        return Vec::new();
    }
    let mut clips: Vec<(usize, &crate::model::Clip)> = if video_out {
        in_range.visible_video_clips()
    } else {
        in_range.audible_clips()
    };
    clips.sort_by_key(|(t, c)| (c.start, *t));

    let mut out: Vec<FormatChoice> = Vec::new();
    for (_, c) in clips {
        let Some(m) = project.media(c.media) else { continue };
        let ext = m.info.extension();
        let video_codec = if video_out {
            m.info.video.as_ref().map(|v| v.codec.clone())
        } else {
            None
        };
        let audio_codec = m.info.audio.as_ref().map(|a| a.codec.clone());
        let format = OutputFormat::Original {
            ext: ext.clone(),
            video_codec: video_codec.clone(),
            audio_codec: audio_codec.clone(),
        };
        if out.iter().any(|c| c.format == format) {
            continue;
        }
        let codecs: Vec<String> = [video_codec, audio_codec].into_iter().flatten().collect();
        out.push(FormatChoice {
            label: format!(
                "Original — {} ({}), from {}",
                ext.to_uppercase(),
                codecs.join(" / "),
                m.info.file_name()
            ),
            title: format!("Original — {}", ext.to_uppercase()),
            subtitle: format!("{}, same as {}", codecs.join(" / "), m.info.file_name()),
            format,
        });
    }
    if video_out {
        out.push(FormatChoice {
            label: "MP4 (H.264 / AAC)".into(),
            title: "MP4".into(),
            subtitle: "H.264 video and AAC audio, plays everywhere".into(),
            format: OutputFormat::Mp4,
        });
    } else {
        out.push(FormatChoice {
            label: "MP3".into(),
            title: "MP3".into(),
            subtitle: "Widely compatible compressed audio".into(),
            format: OutputFormat::Mp3,
        });
    }
    out
}

#[derive(Clone, Debug)]
pub struct ExportSettings {
    pub format: OutputFormat,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub output: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ExportPlan {
    /// Arguments for the ffmpeg executable (program name excluded).
    pub args: Vec<OsString>,
    pub duration: Time,
    pub has_video: bool,
    pub has_audio: bool,
    /// Non-fatal notes for the user (e.g. encoder fallbacks).
    pub warnings: Vec<String>,
}

impl ExportPlan {
    pub fn args_lossy(&self) -> Vec<String> {
        self.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }
}

pub fn fmt_fps(fps: f64) -> String {
    if (fps - fps.round()).abs() < 1e-3 {
        format!("{}", fps.round() as i64)
    } else {
        for base in [24.0, 30.0, 60.0, 120.0] {
            if (fps - base * 1000.0 / 1001.0).abs() < 1e-2 {
                return format!("{}/1001", base as i64 * 1000);
            }
        }
        format!("{fps:.3}")
    }
}

fn push_encoder(args: &mut Vec<OsString>, stream: &str, choice: &EncoderChoice) {
    args.push(format!("-c:{stream}").into());
    args.push(choice.encoder.into());
    args.extend(choice.args.iter().map(OsString::from));
}

/// Build the ffmpeg invocation for `settings`, covering the project's export
/// range.
pub fn build(project: &Project, settings: &ExportSettings, enc: &Encoders) -> Result<ExportPlan> {
    let (range_start, range_end) = project.export_range();
    // A chosen end is exact (it may include trailing blank time); otherwise the
    // output stops with the last clip that contributes to it.
    let fixed_duration = project
        .range_out
        .is_some_and(|t| t.min(project.duration()) == range_end)
        .then(|| range_end - range_start);
    // Video output is decided by the whole timeline, so a range without any
    // picture renders black, like the preview.
    let wants_video = settings.format != OutputFormat::Mp3 && project.output_has_video();
    let partial = project.has_partial_range();
    let project = &project.cropped_to_range();

    let video_clips: Vec<_> = if wants_video {
        project.visible_video_clips()
    } else {
        Vec::new()
    };
    let audio_clips = project.audible_clips();

    if video_clips.is_empty() && audio_clips.is_empty() {
        if partial {
            bail!("Nothing to export in the selected range.");
        }
        bail!("Nothing to export: the timeline is empty or every track is hidden and muted.");
    }

    let duration = fixed_duration.unwrap_or_else(|| {
        video_clips
            .iter()
            .chain(audio_clips.iter())
            .map(|(_, c)| c.end())
            .max()
            .unwrap_or(Time::ZERO)
    });

    let mut args: Vec<OsString> = [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-y",
        "-progress",
        "pipe:1",
        "-nostats",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();

    // One input per clip, trimmed at the demuxer.
    let mut input_of: HashMap<ClipId, usize> = HashMap::new();
    let mut ordered = project.timeline_order();
    ordered.retain(|(t, c)| {
        video_clips
            .iter()
            .chain(audio_clips.iter())
            .any(|(t2, c2)| t2 == t && c2.id == c.id)
    });
    for (_, clip) in &ordered {
        let media = project.media(clip.media).expect("clip refers to known media");
        input_of.insert(clip.id, input_of.len());
        args.push("-ss".into());
        args.push(clip.src_in.ffmpeg_arg().into());
        args.push("-t".into());
        args.push(clip.duration().ffmpeg_arg().into());
        args.push("-i".into());
        args.push(media.info.path.clone().into_os_string());
    }

    let (w, h) = (settings.width.max(2) & !1, settings.height.max(2) & !1);
    let fps = fmt_fps(settings.fps);
    let d = duration.ffmpeg_arg();
    let mut graph: Vec<String> = Vec::new();

    let has_video = wants_video;
    if has_video {
        let base = if video_clips.is_empty() { "vout" } else { "base" };
        graph.push(format!("color=c=black:s={w}x{h}:r={fps}:d={d},format=yuv420p[{base}]"));
        let mut prev = "base".to_string();
        for (n, (_, c)) in video_clips.iter().enumerate() {
            let k = input_of[&c.id];
            let start = c.start.ffmpeg_arg();
            let end = c.end().ffmpeg_arg();
            graph.push(format!(
                "[{k}:v]fps={fps},{},format=yuv420p,setpts=PTS-STARTPTS+{start}/TB[v{n}]",
                fit_filter(w, h)
            ));
            let out = if n + 1 == video_clips.len() {
                "vout".to_string()
            } else {
                format!("o{n}")
            };
            graph.push(format!(
                "[{prev}][v{n}]overlay=eof_action=pass:enable='between(t,{start},{end})'[{out}]"
            ));
            prev = out;
        }
    }

    let has_audio = !audio_clips.is_empty();
    if has_audio {
        let mut labels = String::new();
        for (n, (ti, c)) in audio_clips.iter().enumerate() {
            let k = input_of[&c.id];
            let gain = project.tracks[*ti].gain();
            let delay = c.start.to_samples(AUDIO_RATE);
            graph.push(format!(
                "[{k}:a]aresample={AUDIO_RATE},aformat=sample_fmts=fltp:channel_layouts=stereo,\
                 asetpts=PTS-STARTPTS,volume={gain:.3},adelay=delays={delay}S:all=1[a{n}]"
            ));
            labels.push_str(&format!("[a{n}]"));
        }
        graph.push(format!(
            "{labels}amix=inputs={}:normalize=0:duration=longest:dropout_transition=0,\
             apad=whole_dur={d},atrim=end={d}[aout]",
            audio_clips.len()
        ));
    }

    args.push("-filter_complex".into());
    args.push(graph.join(";").into());

    let mut warnings = Vec::new();
    let ext = settings.format.extension().to_lowercase();

    if has_video {
        args.extend(["-map", "[vout]"].map(OsString::from));
        let choice = match &settings.format {
            OutputFormat::Mp4 => Some(encoders::mp4_video()).filter(|c| enc.has(c.encoder)),
            OutputFormat::Original {
                video_codec: Some(codec),
                ..
            } => {
                let c = encoders::video_encoder_for(codec, enc);
                if c.is_none() {
                    warnings.push(format!(
                        "No {codec} encoder is available; ffmpeg's default video codec for .{ext} will be used."
                    ));
                }
                c
            }
            _ => None,
        };
        if let Some(choice) = &choice {
            push_encoder(&mut args, "v", choice);
            if choice.encoder == "libx265" && matches!(ext.as_str(), "mp4" | "mov" | "m4v") {
                args.extend(["-tag:v", "hvc1"].map(OsString::from));
            }
        }
        args.extend(["-r".into(), OsString::from(&fps)]);
    }

    if has_audio {
        args.extend(["-map", "[aout]"].map(OsString::from));
        let choice = match &settings.format {
            OutputFormat::Mp4 => Some(encoders::mp4_audio()),
            OutputFormat::Mp3 => Some(encoders::mp3_audio()),
            OutputFormat::Original {
                audio_codec: Some(codec),
                ..
            } => {
                let c = encoders::audio_encoder_for(codec, enc);
                if c.is_none() {
                    warnings.push(format!(
                        "No {codec} encoder is available; ffmpeg's default audio codec for .{ext} will be used."
                    ));
                }
                c
            }
            OutputFormat::Original { audio_codec: None, .. } => None,
        };
        if let Some(choice) = choice.filter(|c| enc.has(c.encoder)) {
            push_encoder(&mut args, "a", &choice);
        }
        args.extend(["-ar".into(), OsString::from(AUDIO_RATE.to_string())]);
    }

    if matches!(ext.as_str(), "mp4" | "mov" | "m4v" | "m4a" | "3gp") {
        args.extend(["-movflags", "+faststart"].map(OsString::from));
    }
    args.push(settings.output.clone().into_os_string());

    Ok(ExportPlan {
        args,
        duration,
        has_video,
        has_audio,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::{AudioInfo, MediaInfo, VideoInfo};

    fn media(path: &str, vcodec: Option<&str>, acodec: Option<&str>, secs: i64) -> MediaInfo {
        MediaInfo {
            path: PathBuf::from(path),
            duration: Time::from_secs(secs),
            format_name: String::new(),
            format_long_name: String::new(),
            video: vcodec.map(|c| VideoInfo {
                codec: c.into(),
                width: 1920,
                height: 1080,
                fps: 30.0,
            }),
            audio: acodec.map(|c| AudioInfo {
                codec: c.into(),
                sample_rate: 44_100,
                channels: 2,
            }),
        }
    }

    fn enc() -> Encoders {
        Encoders::from_names(["libx264", "aac", "libmp3lame", "flac", "libvpx-vp9", "libopus"])
    }

    fn settings(format: OutputFormat) -> ExportSettings {
        ExportSettings {
            format,
            width: 1280,
            height: 720,
            fps: 30.0,
            output: "/tmp/out.mp4".into(),
        }
    }

    #[test]
    fn choices_for_video_and_audio_projects() {
        let mut p = Project::new();
        let a = p.add_media(media("a.webm", Some("vp9"), Some("opus"), 5)).unwrap();
        let b = p.add_media(media("b.mp4", Some("h264"), Some("aac"), 5)).unwrap();
        let s = p.add_media(media("s.flac", None, Some("flac"), 5)).unwrap();
        p.add_clip(0, b, Time::from_secs(5)).unwrap();
        p.add_clip(1, a, Time::ZERO).unwrap();
        p.add_clip(2, s, Time::ZERO).unwrap();

        let c = format_choices(&p);
        let labels: Vec<_> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Original — WEBM (vp9 / opus), from a.webm",
                "Original — MP4 (h264 / aac), from b.mp4",
                "MP4 (H.264 / AAC)"
            ]
        );

        // Hide all video: only audio formats remain.
        for t in &mut p.tracks {
            t.hidden = true;
        }
        let c = format_choices(&p);
        assert_eq!(
            c[0].format,
            OutputFormat::Original {
                ext: "webm".into(),
                video_codec: None,
                audio_codec: Some("opus".into())
            }
        );
        assert_eq!(c.last().unwrap().format, OutputFormat::Mp3);
    }

    #[test]
    fn builds_video_graph() {
        let mut p = Project::new();
        let v = p.add_media(media("/m/v.mp4", Some("h264"), Some("aac"), 10)).unwrap();
        let top = p.add_clip(0, v, Time::from_secs(2)).unwrap();
        p.trim_start(top, Time::from_secs(3)).unwrap(); // src_in = 1s, start = 3s, end = 12s
        p.add_clip(1, v, Time::ZERO).unwrap();
        p.tracks[1].volume = 0.5;

        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        let args = plan.args_lossy().join(" ");
        assert_eq!(plan.duration, Time::from_secs(12));
        // Inputs in timeline order, trimmed at input.
        assert!(args.contains("-ss 0.000000 -t 10.000000 -i /m/v.mp4 -ss 1.000000 -t 9.000000 -i /m/v.mp4"));
        // Bottom track (input 0) is overlaid first, top track (input 1) last.
        assert!(args.contains("[base][v0]overlay=eof_action=pass:enable='between(t,0.000000,10.000000)'[o0]"));
        assert!(args.contains("[1:v]fps=30,"));
        assert!(args.contains("[o0][v1]overlay=eof_action=pass:enable='between(t,3.000000,12.000000)'[vout]"));
        assert!(args.contains("volume=0.500,adelay=delays=0S:all=1[a"));
        assert!(args.contains("adelay=delays=144000S:all=1"));
        assert!(args.contains("amix=inputs=2:normalize=0"));
        assert!(args.contains("-c:v libx264 -crf 20"));
        assert!(args.contains("-c:a aac -b:a 192k"));
        assert!(args.ends_with("-movflags +faststart /tmp/out.mp4"));
    }

    #[test]
    fn muted_and_hidden_tracks_are_excluded() {
        let mut p = Project::new();
        let v = p.add_media(media("v.mkv", Some("h264"), Some("aac"), 4)).unwrap();
        p.add_clip(0, v, Time::ZERO).unwrap();
        p.tracks[0].muted = true;
        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        assert!(plan.has_video && !plan.has_audio);
        assert!(!plan.args_lossy().iter().any(|a| a.contains("amix")));

        p.tracks[0].hidden = true;
        assert!(build(&p, &settings(OutputFormat::Mp4), &enc()).is_err());
    }

    #[test]
    fn audio_only_original_and_fallback_warning() {
        let mut p = Project::new();
        let s = p.add_media(media("s.flac", None, Some("flac"), 3)).unwrap();
        p.add_clip(0, s, Time::from_secs(1)).unwrap();
        let fmt = format_choices(&p)[0].format.clone();
        let mut st = settings(fmt);
        st.output = "/tmp/o.flac".into();
        let plan = build(&p, &st, &enc()).unwrap();
        let args = plan.args_lossy().join(" ");
        assert!(!plan.has_video && plan.duration == Time::from_secs(4));
        assert!(args.contains("-c:a flac") && !args.contains("[vout]"));
        assert!(args.contains("apad=whole_dur=4.000000,atrim=end=4.000000[aout]"));

        let mut p = Project::new();
        let m = p.add_media(media("x.mkv", Some("hevc"), Some("ac3"), 3)).unwrap();
        p.add_clip(0, m, Time::ZERO).unwrap();
        let plan = build(&p, &settings(format_choices(&p)[0].format.clone()), &enc()).unwrap();
        assert_eq!(plan.warnings.len(), 2);
    }

    #[test]
    fn range_crops_clips_and_sets_duration() {
        let mut p = Project::new();
        let v = p.add_media(media("v.mp4", Some("h264"), Some("aac"), 10)).unwrap();
        p.add_clip(0, v, Time::from_secs(2)).unwrap(); // 2s..12s
        p.range_in = Some(Time::from_secs(5));
        p.range_out = Some(Time::from_secs(9));
        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        let args = plan.args_lossy().join(" ");
        assert_eq!(plan.duration, Time::from_secs(4));
        assert!(args.contains("-ss 3.000000 -t 4.000000 -i v.mp4"), "{args}");
        assert!(args.contains("enable='between(t,0.000000,4.000000)'"));
        assert!(args.contains("adelay=delays=0S"));

        // A leading gap is kept.
        p.range_in = Some(Time::from_secs(1));
        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        let args = plan.args_lossy().join(" ");
        assert_eq!(plan.duration, Time::from_secs(8));
        assert!(args.contains("-ss 0.000000 -t 7.000000 -i v.mp4"), "{args}");
        assert!(args.contains("setpts=PTS-STARTPTS+1.000000/TB"));
        assert!(args.contains("adelay=delays=48000S"));
    }

    #[test]
    fn range_keeps_trailing_gap_and_renders_black_video() {
        let mut p = Project::new();
        let v = p.add_media(media("v.mp4", Some("h264"), None, 2)).unwrap();
        let s = p.add_media(media("s.flac", None, Some("flac"), 4)).unwrap();
        p.add_clip(0, v, Time::ZERO).unwrap();
        p.add_clip(1, s, Time::from_secs(3)).unwrap(); // 3s..7s
        p.add_clip(0, v, Time::from_secs(10)).unwrap(); // 10s..12s

        // Ends in a gap: the output still lasts until the chosen end.
        p.range_out = Some(Time::from_secs(9));
        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        assert_eq!(plan.duration, Time::from_secs(9));
        assert!(plan.args_lossy().join(" ").contains("d=9.000000,"));

        // Only audio in range: black picture, and no video source formats.
        p.range_in = Some(Time::from_secs(4));
        p.range_out = Some(Time::from_secs(6));
        let plan = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap();
        let args = plan.args_lossy().join(" ");
        assert!(plan.has_video && plan.has_audio);
        assert!(
            args.contains("format=yuv420p[vout]") && !args.contains("overlay"),
            "{args}"
        );
        let choices = format_choices(&p);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].format, OutputFormat::Mp4);

        // Nothing at all in range.
        p.range_in = Some(Time::from_secs(8));
        p.range_out = Some(Time::from_secs(9));
        let err = build(&p, &settings(OutputFormat::Mp4), &enc()).unwrap_err();
        assert!(err.to_string().contains("selected range"));
        assert!(format_choices(&p).is_empty());
    }

    #[test]
    fn fps_formatting() {
        assert_eq!(fmt_fps(30.0), "30");
        assert_eq!(fmt_fps(29.97003), "30000/1001");
        assert_eq!(fmt_fps(23.976), "24000/1001");
        assert_eq!(fmt_fps(12.5), "12.500");
    }
}
