use std::sync::atomic::Ordering;
use std::time::Instant;

use super::PREVIEW_WIDTH;
use super::audio::{AudioOutput, Gains, MixClip, new_gains};
use crate::Time;
use crate::ffmpeg::frames::{StreamPoll, VideoFrame, VideoStream};
use crate::model::{ClipId, Project};

const LOOKAHEAD: Time = Time::from_millis(800);
const MAX_PREVIEW_FPS: f64 = 30.0;

/// Result of one UI tick while playing.
pub struct Tick {
    pub position: Time,
    /// A new frame to show (`None` = keep the current picture).
    pub frame: Option<VideoFrame>,
    /// Playback reached the end of the timeline and stopped.
    pub ended: bool,
}

struct ClipStream {
    clip: ClipId,
    stream: VideoStream,
    pending: Option<VideoFrame>,
}

#[derive(PartialEq)]
enum Shown {
    Nothing,
    Black,
    Clip(ClipId),
}

struct Playing {
    from: Time,
    started: Instant,
    audio: Option<AudioOutput>,
    current: Option<ClipStream>,
    next: Option<ClipStream>,
    shown: Shown,
}

pub struct Engine {
    project: Project,
    gains: Gains,
    size: (u32, u32),
    fps: f64,
    playing: Option<Playing>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// The project without per-track mute/volume (those are applied live) and the
/// export range (which doesn't affect playback).
fn structural(p: &Project) -> Project {
    let mut p = p.clone();
    p.clear_range();
    for t in &mut p.tracks {
        t.muted = false;
        t.volume = 1.0;
    }
    p
}

impl Engine {
    pub fn new() -> Self {
        Self {
            project: Project::new(),
            gains: new_gains(),
            size: (PREVIEW_WIDTH, 360),
            fps: 30.0,
            playing: None,
        }
    }

    /// Preview frame size for the current canvas.
    pub fn preview_size(&self) -> (u32, u32) {
        self.size
    }

    pub fn is_playing(&self) -> bool {
        self.playing.is_some()
    }

    /// Update the project being played. Mute/volume changes apply instantly;
    /// structural edits restart playback at the current position.
    pub fn set_project(&mut self, project: &Project) {
        for (g, t) in self.gains.iter().zip(&project.tracks) {
            g.store(t.gain().to_bits(), Ordering::Relaxed);
        }
        let restart = self.playing.is_some() && structural(&self.project) != structural(project);
        self.project = project.clone();
        if let Some(c) = project.canvas() {
            self.size = c.scaled_to_width(PREVIEW_WIDTH);
            self.fps = c.fps.min(MAX_PREVIEW_FPS);
        }
        if restart {
            let pos = self.pause().unwrap_or(Time::ZERO);
            self.play(pos);
        }
    }

    pub fn play(&mut self, from: Time) {
        let end = self.project.duration();
        let from = if from >= end { Time::ZERO } else { from };
        let clips: Vec<MixClip> = self
            .project
            .clips()
            .filter_map(|(track, c)| {
                let m = self.project.media(c.media)?;
                m.info.audio.as_ref()?;
                Some(MixClip {
                    track,
                    path: m.info.path.clone(),
                    start: c.start,
                    src_in: c.src_in,
                    duration: c.duration(),
                })
            })
            .collect();
        let audio = if clips.is_empty() {
            None
        } else {
            match AudioOutput::start(clips, from, self.gains.clone()) {
                Ok(a) => Some(a),
                Err(e) => {
                    log::error!("audio playback unavailable: {e:#}");
                    None
                }
            }
        };
        self.playing = Some(Playing {
            from,
            started: Instant::now(),
            audio,
            current: None,
            next: None,
            shown: Shown::Nothing,
        });
    }

    /// Stop and return the position playback stopped at.
    pub fn pause(&mut self) -> Option<Time> {
        let pos = self.position();
        self.playing = None;
        pos
    }

    pub fn position(&self) -> Option<Time> {
        let p = self.playing.as_ref()?;
        let elapsed = match &p.audio {
            Some(a) => a.elapsed(),
            None => Time::from_micros(p.started.elapsed().as_micros() as i64),
        };
        Some(p.from + elapsed)
    }

    fn spawn_stream(&self, clip: ClipId, at: Time) -> Option<ClipStream> {
        let c = self.project.clip(clip)?;
        let m = self.project.media(c.media)?;
        let (w, h) = self.size;
        match VideoStream::spawn(&m.info.path, c.src_at(at), c.end() - at, at, self.fps, w, h) {
            Ok(stream) => Some(ClipStream {
                clip,
                stream,
                pending: None,
            }),
            Err(e) => {
                log::error!("video decode failed: {e:#}");
                None
            }
        }
    }

    /// Advance playback; call once per displayed frame.
    pub fn tick(&mut self) -> Option<Tick> {
        let t = self.position()?;
        if t >= self.project.duration() {
            self.playing = None;
            return Some(Tick {
                position: self.project.duration(),
                frame: None,
                ended: true,
            });
        }

        let top = self.project.video_clip_at(t).map(|(_, c, _)| c.id);
        let mut frame = None;
        let mut playing = self.playing.take().expect("checked above");

        match top {
            None => {
                playing.current = None;
                if playing.shown != Shown::Black {
                    playing.shown = Shown::Black;
                    frame = Some(VideoFrame::black(self.size.0, self.size.1));
                }
            }
            Some(id) => {
                if playing.current.as_ref().map(|c| c.clip) != Some(id) {
                    playing.current = match playing.next.take() {
                        Some(n) if n.clip == id => Some(n),
                        _ => self.spawn_stream(id, t),
                    };
                }
                if let Some(cur) = playing.current.as_mut() {
                    let mut best = None;
                    if cur.pending.as_ref().is_some_and(|f| f.pts <= t) {
                        best = cur.pending.take();
                    }
                    if cur.pending.is_none() {
                        loop {
                            match cur.stream.poll() {
                                StreamPoll::Ready(f) if f.pts <= t => best = Some(f),
                                StreamPoll::Ready(f) => {
                                    cur.pending = Some(f);
                                    break;
                                }
                                StreamPoll::Pending | StreamPoll::Finished => break,
                            }
                        }
                    }
                    if best.is_some() {
                        playing.shown = Shown::Clip(id);
                        frame = best;
                    }
                }
            }
        }

        // Pre-start the decoder of whatever becomes visible next.
        if playing.next.is_none() {
            let mut edges: Vec<Time> = self
                .project
                .clips()
                .flat_map(|(_, c)| [c.start, c.end()])
                .filter(|e| *e > t && *e <= t + LOOKAHEAD)
                .collect();
            edges.sort();
            for e in edges {
                let after = self.project.video_clip_at(e).map(|(_, c, _)| c.id);
                if after != top {
                    if let Some(id) = after {
                        playing.next = self.spawn_stream(id, e);
                    }
                    break;
                }
            }
        }

        self.playing = Some(playing);
        Some(Tick {
            position: t,
            frame,
            ended: false,
        })
    }
}
