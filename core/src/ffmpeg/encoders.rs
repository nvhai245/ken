//! Which encoders the bundled ffmpeg provides, and how to map a source codec
//! to an encoder (with sensible quality settings) for "keep original format".

use std::collections::HashSet;
use std::sync::OnceLock;

use super::proc;

#[derive(Clone, Debug, Default)]
pub struct Encoders {
    names: HashSet<String>,
}

impl Encoders {
    pub fn from_names<I: IntoIterator<Item = S>, S: Into<String>>(names: I) -> Self {
        Self {
            names: names.into_iter().map(Into::into).collect(),
        }
    }

    /// Parse the output of `ffmpeg -encoders`.
    pub fn parse(text: &str) -> Self {
        let names = text
            .lines()
            .skip_while(|l| !l.trim_start().starts_with("------"))
            .skip(1)
            .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
            .collect();
        Self { names }
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

/// Encoders of the located ffmpeg, queried once.
pub fn available() -> &'static Encoders {
    static CACHE: OnceLock<Encoders> = OnceLock::new();
    CACHE.get_or_init(|| {
        let Ok(mut cmd) = proc::ffmpeg() else {
            return Encoders::default();
        };
        cmd.arg("-encoders");
        match cmd.output() {
            Ok(out) => Encoders::parse(&String::from_utf8_lossy(&out.stdout)),
            Err(e) => {
                log::error!("could not list ffmpeg encoders: {e}");
                Encoders::default()
            }
        }
    })
}

/// An encoder choice together with its extra arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct EncoderChoice {
    pub encoder: &'static str,
    pub args: Vec<&'static str>,
}

fn video_candidates(codec: &str) -> &'static [&'static str] {
    match codec {
        "h264" => &["libx264", "libopenh264"],
        "hevc" => &["libx265"],
        "vp8" => &["libvpx"],
        "vp9" => &["libvpx-vp9"],
        "av1" => &["libsvtav1", "libaom-av1", "librav1e"],
        "mpeg4" => &["mpeg4", "libxvid"],
        "mpeg2video" => &["mpeg2video"],
        "mpeg1video" => &["mpeg1video"],
        "prores" => &["prores_ks", "prores"],
        "mjpeg" => &["mjpeg"],
        "theora" => &["libtheora"],
        "wmv1" => &["wmv1"],
        "wmv2" => &["wmv2"],
        "msmpeg4v3" => &["msmpeg4"],
        "flv1" => &["flv"],
        "ffv1" => &["ffv1"],
        "huffyuv" => &["huffyuv"],
        "utvideo" => &["utvideo"],
        _ => &[],
    }
}

fn video_args(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "libx264" => vec!["-crf", "20", "-preset", "medium", "-pix_fmt", "yuv420p"],
        "libx265" => vec!["-crf", "23", "-preset", "medium", "-pix_fmt", "yuv420p"],
        "libvpx-vp9" => vec![
            "-crf",
            "32",
            "-b:v",
            "0",
            "-row-mt",
            "1",
            "-deadline",
            "good",
            "-cpu-used",
            "4",
        ],
        "libvpx" => vec!["-crf", "10", "-b:v", "4M", "-deadline", "good", "-cpu-used", "4"],
        "libsvtav1" => vec!["-crf", "35", "-preset", "8"],
        "libaom-av1" => vec!["-crf", "30", "-b:v", "0", "-cpu-used", "6", "-row-mt", "1"],
        "mpeg4" | "libxvid" | "mpeg2video" | "mpeg1video" | "msmpeg4" | "flv" | "wmv1" | "wmv2" => {
            vec!["-q:v", "3"]
        }
        "mjpeg" => vec!["-q:v", "3", "-pix_fmt", "yuvj420p"],
        "prores_ks" | "prores" => vec!["-profile:v", "2", "-pix_fmt", "yuv422p10le"],
        "libtheora" => vec!["-q:v", "7"],
        _ => vec![],
    }
}

fn audio_candidates(codec: &str) -> Vec<&'static str> {
    match codec {
        "aac" => vec!["aac", "libfdk_aac"],
        "mp3" => vec!["libmp3lame"],
        "opus" => vec!["libopus", "opus"],
        "vorbis" => vec!["libvorbis", "vorbis"],
        "flac" => vec!["flac"],
        "alac" => vec!["alac"],
        "ac3" => vec!["ac3"],
        "eac3" => vec!["eac3"],
        "mp2" => vec!["mp2"],
        "wmav2" => vec!["wmav2"],
        "wmav1" => vec!["wmav1"],
        "pcm_s16le" => vec!["pcm_s16le"],
        "pcm_s24le" => vec!["pcm_s24le"],
        "pcm_s32le" => vec!["pcm_s32le"],
        "pcm_f32le" => vec!["pcm_f32le"],
        "pcm_s16be" => vec!["pcm_s16be"],
        "pcm_s24be" => vec!["pcm_s24be"],
        "pcm_u8" => vec!["pcm_u8"],
        _ => vec![],
    }
}

fn audio_args(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "aac" | "libfdk_aac" | "mp2" | "wmav2" | "wmav1" => vec!["-b:a", "192k"],
        "libmp3lame" => vec!["-q:a", "2"],
        "libopus" | "opus" => vec!["-b:a", "160k"],
        "libvorbis" | "vorbis" => vec!["-q:a", "5"],
        "ac3" | "eac3" => vec!["-b:a", "384k"],
        _ => vec![],
    }
}

/// Encoder to re-create a stream of `codec`, if the bundled ffmpeg has one.
pub fn video_encoder_for(codec: &str, enc: &Encoders) -> Option<EncoderChoice> {
    video_candidates(codec)
        .iter()
        .find(|e| enc.has(e))
        .map(|&encoder| EncoderChoice {
            encoder,
            args: video_args(encoder),
        })
}

pub fn audio_encoder_for(codec: &str, enc: &Encoders) -> Option<EncoderChoice> {
    audio_candidates(codec)
        .into_iter()
        .find(|e| enc.has(e))
        .map(|encoder| EncoderChoice {
            encoder,
            args: audio_args(encoder),
        })
}

/// H.264 + AAC for MP4 export.
pub fn mp4_video() -> EncoderChoice {
    EncoderChoice {
        encoder: "libx264",
        args: video_args("libx264"),
    }
}

pub fn mp4_audio() -> EncoderChoice {
    EncoderChoice {
        encoder: "aac",
        args: audio_args("aac"),
    }
}

pub fn mp3_audio() -> EncoderChoice {
    EncoderChoice {
        encoder: "libmp3lame",
        args: audio_args("libmp3lame"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n A....D aac                  AAC (Advanced Audio Coding)\n A....D libopus              libopus Opus\n";

    #[test]
    fn parses_encoder_list() {
        let enc = Encoders::parse(SAMPLE);
        assert!(enc.has("libx264") && enc.has("aac") && enc.has("libopus"));
        assert!(!enc.has("V....."));
    }

    #[test]
    fn maps_codecs() {
        let enc = Encoders::parse(SAMPLE);
        assert_eq!(video_encoder_for("h264", &enc).unwrap().encoder, "libx264");
        assert!(video_encoder_for("hevc", &enc).is_none());
        assert_eq!(audio_encoder_for("opus", &enc).unwrap().encoder, "libopus");
    }
}
