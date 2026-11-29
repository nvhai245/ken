//! End-to-end checks against a real ffmpeg (bundled, `KEN_FFMPEG_DIR`, or PATH).
//! Skipped when no ffmpeg can be found.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use ken_core::Time;
use ken_core::export::{self, ExportEvent, ExportSettings, OutputFormat};
use ken_core::ffmpeg::{encoders, frames, probe, tools};
use ken_core::model::Project;

fn have_ffmpeg() -> bool {
    tools().is_ok()
}

fn make_media(dir: &Path, name: &str, lavfi_args: &[&str]) -> PathBuf {
    let out = dir.join(name);
    let status = Command::new(&tools().unwrap().ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(lavfi_args)
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success(), "generating {name}");
    out
}

fn video(dir: &Path, name: &str, secs: u32, size: &str, extra: &[&str]) -> PathBuf {
    let src = format!("testsrc2=duration={secs}:size={size}:rate=25");
    let sine = format!("sine=frequency=440:duration={secs}");
    let mut args = vec!["-f", "lavfi", "-i", &src, "-f", "lavfi", "-i", &sine];
    args.extend_from_slice(extra);
    make_media(dir, name, &args)
}

fn audio(dir: &Path, name: &str, secs: u32) -> PathBuf {
    let sine = format!("sine=frequency=330:duration={secs}");
    make_media(dir, name, &["-f", "lavfi", "-i", &sine])
}

fn export(p: &Project, format: OutputFormat, out: PathBuf) -> PathBuf {
    let canvas = p.canvas();
    let settings = ExportSettings {
        format,
        width: canvas.map(|c| c.width).unwrap_or(0),
        height: canvas.map(|c| c.height).unwrap_or(0),
        fps: canvas.map(|c| c.fps).unwrap_or(30.0),
        output: out.clone(),
    };
    let plan = export::build(p, &settings, encoders::available()).unwrap();
    let (tx, rx) = mpsc::channel();
    let _handle = export::start(plan, out.clone(), move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    loop {
        match rx.recv_timeout(Duration::from_secs(120)).expect("export timed out") {
            ExportEvent::Progress(_) => {}
            ExportEvent::Finished(path) => return path,
            other => panic!("export failed: {other:?}"),
        }
    }
}

fn add(p: &mut Project, path: &Path) -> u32 {
    p.add_media(probe(path).unwrap()).unwrap()
}

#[test]
fn exports_video_mp4_and_original() {
    if !have_ffmpeg() {
        eprintln!("skipping: no ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = video(
        dir.path(),
        "a.mp4",
        3,
        "320x240",
        &["-c:v", "libx264", "-c:a", "aac", "-shortest"],
    );
    let b = video(
        dir.path(),
        "b.mkv",
        2,
        "640x360",
        &["-c:v", "libx264", "-c:a", "flac", "-shortest"],
    );
    let s = audio(dir.path(), "s.wav", 4);

    let mut p = Project::new();
    let (ma, mb, ms) = (add(&mut p, &a), add(&mut p, &b), add(&mut p, &s));
    // Track 0: a, trimmed to [0.5, 2.5) at t=0 ; then b right after (concatenation).
    let ca = p.add_clip(0, ma, Time::ZERO).unwrap();
    p.trim_start(ca, Time::from_millis(500)).unwrap();
    p.move_clip(ca, 0, Time::ZERO).unwrap();
    p.trim_end(ca, Time::from_secs(2)).unwrap();
    p.add_clip(0, mb, Time::from_secs(2)).unwrap();
    // Track 1: music under everything, muted track 2 holds a second copy.
    p.add_clip(1, ms, Time::ZERO).unwrap();
    p.add_clip(2, ms, Time::ZERO).unwrap();
    p.tracks[2].muted = true;

    let out = export(&p, OutputFormat::Mp4, dir.path().join("out.mp4"));
    let info = probe(&out).unwrap();
    assert!(
        (info.duration.as_secs_f64() - 4.0).abs() < 0.15,
        "duration {}",
        info.duration
    );
    let v = info.video.unwrap();
    assert_eq!((v.codec.as_str(), v.width, v.height), ("h264", 320, 240));
    assert_eq!(info.audio.unwrap().codec, "aac");

    // Original format of the first clip (mp4 / h264 / aac).
    let choices = export::format_choices(&p);
    assert!(choices[0].label.contains("MP4 (h264 / aac)"), "{:?}", choices[0]);
    let out = export(&p, choices[0].format.clone(), dir.path().join("orig.mp4"));
    assert_eq!(probe(&out).unwrap().video.unwrap().codec, "h264");

    // Second original: mkv with flac audio.
    let mkv = choices.iter().find(|c| c.format.extension() == "mkv").unwrap();
    let out = export(&p, mkv.format.clone(), dir.path().join("orig.mkv"));
    assert_eq!(probe(&out).unwrap().audio.unwrap().codec, "flac");
}

#[test]
fn exports_audio_only() {
    if !have_ffmpeg() {
        eprintln!("skipping: no ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let s1 = audio(dir.path(), "one.flac", 2);
    let s2 = audio(dir.path(), "two.ogg", 2);
    let mut p = Project::new();
    let (m1, m2) = (add(&mut p, &s1), add(&mut p, &s2));
    p.add_clip(0, m1, Time::ZERO).unwrap();
    p.add_clip(1, m2, Time::from_secs(1)).unwrap();

    let out = export(&p, OutputFormat::Mp3, dir.path().join("mix.mp3"));
    let info = probe(&out).unwrap();
    assert!(info.video.is_none());
    assert_eq!(info.audio.unwrap().codec, "mp3");
    assert!(
        (info.duration.as_secs_f64() - 3.0).abs() < 0.15,
        "duration {}",
        info.duration
    );

    let orig = export::format_choices(&p)[0].format.clone();
    assert_eq!(orig.extension(), "flac");
    let out = export(&p, orig, dir.path().join("mix.flac"));
    assert_eq!(probe(&out).unwrap().audio.unwrap().codec, "flac");
}

#[test]
fn exports_only_the_selected_range() {
    if !have_ffmpeg() {
        eprintln!("skipping: no ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = video(
        dir.path(),
        "a.mp4",
        3,
        "320x240",
        &["-c:v", "libx264", "-c:a", "aac", "-shortest"],
    );
    let s = audio(dir.path(), "s.wav", 2);
    let mut p = Project::new();
    let (ma, ms) = (add(&mut p, &a), add(&mut p, &s));
    p.add_clip(0, ma, Time::ZERO).unwrap();
    p.add_clip(1, ms, Time::from_secs(5)).unwrap();

    let check = |p: &Project, name: &str, secs: f64| {
        let out = export(p, OutputFormat::Mp4, dir.path().join(name));
        let info = probe(&out).unwrap();
        assert!(
            (info.duration.as_secs_f64() - secs).abs() < 0.15,
            "{name}: duration {}",
            info.duration
        );
        assert!(info.video.is_some(), "{name}: no video");
    };

    // Cuts into the video and ends in the following gap.
    p.set_range_start(Time::from_secs(1));
    p.set_range_end(Time::from_millis(4_500));
    check(&p, "cut.mp4", 3.5);

    // Only audio in range: the picture is black.
    p.mark_range_start(Time::from_millis(5_500));
    p.mark_range_end(Time::from_millis(6_500));
    check(&p, "black.mp4", 1.0);
}

#[test]
fn decodes_frames_and_pcm() {
    if !have_ffmpeg() {
        eprintln!("skipping: no ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let a = video(
        dir.path(),
        "a.mp4",
        2,
        "320x240",
        &["-c:v", "libx264", "-c:a", "aac", "-shortest"],
    );
    let f = frames::extract_frame(&a, Time::from_millis(500), 160, 90).unwrap();
    assert_eq!(f.data.len(), 160 * 90 * 4);

    let s = frames::VideoStream::spawn(&a, Time::ZERO, Time::from_secs(1), Time::from_secs(5), 25.0, 64, 48).unwrap();
    let mut got = Vec::new();
    loop {
        match s.poll() {
            frames::StreamPoll::Ready(f) => got.push(f.pts),
            frames::StreamPoll::Pending => std::thread::sleep(Duration::from_millis(5)),
            frames::StreamPoll::Finished => break,
        }
    }
    assert!((24..=26).contains(&got.len()), "{} frames", got.len());
    assert_eq!(got[0], Time::from_secs(5));
    assert_eq!(got[1], Time::from_secs(5) + Time::from_millis(40));

    let mut pcm = frames::PcmStream::spawn(&a, Time::ZERO, Time::from_secs(1), 48_000, 2).unwrap();
    let mut buf = vec![1.0f32; 48_000 * 2];
    pcm.read(&mut buf, Duration::from_secs(5));
    assert!(buf.iter().any(|s| s.abs() > 0.01), "expected sine samples");
}
