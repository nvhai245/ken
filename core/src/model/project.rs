use std::fmt;

use crate::Time;
use crate::ffmpeg::MediaInfo;

pub type MediaId = u32;
pub type ClipId = u32;

pub const NUM_TRACKS: usize = 5;
/// Clips can't be trimmed shorter than this.
pub const MIN_CLIP: Time = Time::from_millis(100);

#[derive(Clone, Debug, PartialEq)]
pub struct MediaItem {
    pub id: MediaId,
    pub info: MediaInfo,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub id: ClipId,
    pub media: MediaId,
    /// Position on the timeline.
    pub start: Time,
    /// In/out points inside the source media.
    pub src_in: Time,
    pub src_out: Time,
}

impl Clip {
    pub fn duration(&self) -> Time {
        self.src_out - self.src_in
    }

    pub fn end(&self) -> Time {
        self.start + self.duration()
    }

    pub fn contains(&self, t: Time) -> bool {
        self.start <= t && t < self.end()
    }

    /// Source time corresponding to timeline time `t`.
    pub fn src_at(&self, t: Time) -> Time {
        self.src_in + (t - self.start)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub muted: bool,
    pub hidden: bool,
    /// Linear gain, 0.0 – 2.0.
    pub volume: f32,
    /// Sorted by `start`, never overlapping.
    pub clips: Vec<Clip>,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            muted: false,
            hidden: false,
            volume: 1.0,
            clips: Vec::new(),
        }
    }
}

impl Track {
    pub fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl Canvas {
    /// A smaller canvas with the same aspect ratio, for previews.
    pub fn scaled_to_width(&self, width: u32) -> (u32, u32) {
        let w = width.min(self.width).max(2) & !1;
        let h = ((w as f64 * self.height as f64 / self.width as f64).round() as u32).max(2) & !1;
        (w, h)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    DuplicateMedia,
    UnknownMedia,
    UnknownClip,
    BadTrack,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EditError::DuplicateMedia => "This file has already been imported",
            EditError::UnknownMedia => "Unknown media",
            EditError::UnknownClip => "Unknown clip",
            EditError::BadTrack => "Invalid track",
        })
    }
}

impl std::error::Error for EditError {}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub media: Vec<MediaItem>,
    pub tracks: Vec<Track>,
    /// Export range start; `None` = start of the timeline.
    pub range_in: Option<Time>,
    /// Export range end; `None` = follows the end of the timeline.
    pub range_out: Option<Time>,
    next_id: u32,
}

impl Default for Project {
    fn default() -> Self {
        Self::new()
    }
}

impl Project {
    pub fn new() -> Self {
        Self {
            media: Vec::new(),
            tracks: vec![Track::default(); NUM_TRACKS],
            range_in: None,
            range_out: None,
            next_id: 1,
        }
    }

    pub(crate) fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_media(&mut self, info: MediaInfo) -> Result<MediaId, EditError> {
        if self.media.iter().any(|m| m.info.path == info.path) {
            return Err(EditError::DuplicateMedia);
        }
        let id = self.alloc_id();
        self.media.push(MediaItem { id, info });
        Ok(id)
    }

    /// Remove a media item and every clip that uses it.
    pub fn remove_media(&mut self, id: MediaId) -> Result<(), EditError> {
        let idx = self
            .media
            .iter()
            .position(|m| m.id == id)
            .ok_or(EditError::UnknownMedia)?;
        self.media.remove(idx);
        for t in &mut self.tracks {
            t.clips.retain(|c| c.media != id);
        }
        Ok(())
    }

    pub fn media(&self, id: MediaId) -> Option<&MediaItem> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn media_index(&self, id: MediaId) -> Option<usize> {
        self.media.iter().position(|m| m.id == id)
    }

    pub fn clips_using(&self, media: MediaId) -> usize {
        self.clips().filter(|(_, c)| c.media == media).count()
    }

    /// `(track index, clip index)` of a clip.
    pub fn locate_clip(&self, id: ClipId) -> Option<(usize, usize)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(ti, t)| t.clips.iter().position(|c| c.id == id).map(|ci| (ti, ci)))
    }

    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        self.locate_clip(id).map(|(t, c)| &self.tracks[t].clips[c])
    }

    pub fn clips(&self) -> impl Iterator<Item = (usize, &Clip)> {
        self.tracks
            .iter()
            .enumerate()
            .flat_map(|(ti, t)| t.clips.iter().map(move |c| (ti, c)))
    }

    /// Clips sorted by timeline position, top track first on ties.
    pub fn timeline_order(&self) -> Vec<(usize, &Clip)> {
        let mut v: Vec<_> = self.clips().collect();
        v.sort_by_key(|(t, c)| (c.start, *t));
        v
    }

    pub fn duration(&self) -> Time {
        self.clips().map(|(_, c)| c.end()).max().unwrap_or(Time::ZERO)
    }

    /// `(start, end)` of the part of the timeline that gets exported. A stored
    /// range that no longer fits the timeline (e.g. after deleting clips)
    /// falls back to the whole timeline.
    pub fn export_range(&self) -> (Time, Time) {
        let duration = self.duration();
        let start = self.range_in.unwrap_or(Time::ZERO);
        let end = self.range_out.map_or(duration, |t| t.min(duration));
        if start < end {
            (start, end)
        } else {
            (Time::ZERO, duration)
        }
    }

    /// Whether only part of the timeline gets exported.
    pub fn has_partial_range(&self) -> bool {
        self.export_range() != (Time::ZERO, self.duration())
    }

    /// A copy holding only what lies within [`Self::export_range`], shifted so
    /// that the range starts at zero.
    pub fn cropped_to_range(&self) -> Project {
        let (start, end) = self.export_range();
        let mut out = self.clone();
        out.range_in = None;
        out.range_out = None;
        for track in &mut out.tracks {
            track.clips.retain(|c| c.end() > start && c.start < end);
            for c in &mut track.clips {
                let head = (start - c.start).clamp_min(Time::ZERO);
                let tail = (c.end() - end).clamp_min(Time::ZERO);
                c.src_in += head;
                c.src_out -= tail;
                c.start = (c.start - start).clamp_min(Time::ZERO);
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.clips().next().is_none()
    }

    pub fn clip_has_video(&self, c: &Clip) -> bool {
        self.media(c.media).is_some_and(|m| m.info.video.is_some())
    }

    pub fn clip_has_audio(&self, c: &Clip) -> bool {
        self.media(c.media).is_some_and(|m| m.info.audio.is_some())
    }

    pub fn track_has_video(&self, track: usize) -> bool {
        self.tracks
            .get(track)
            .is_some_and(|t| t.clips.iter().any(|c| self.clip_has_video(c)))
    }

    /// The clip whose picture is visible at `t`: the top-most visible track wins.
    pub fn video_clip_at(&self, t: Time) -> Option<(usize, &Clip, &MediaItem)> {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, tr)| !tr.hidden)
            .find_map(|(ti, tr)| {
                tr.clips.iter().find(|c| c.contains(t)).and_then(|c| {
                    let m = self.media(c.media)?;
                    m.info.video.is_some().then_some((ti, c, m))
                })
            })
    }

    /// Clips that contribute picture to the output, bottom track first.
    pub fn visible_video_clips(&self) -> Vec<(usize, &Clip)> {
        let mut v: Vec<_> = self
            .clips()
            .filter(|(ti, c)| !self.tracks[*ti].hidden && self.clip_has_video(c))
            .collect();
        v.sort_by_key(|(ti, c)| (std::cmp::Reverse(*ti), c.start));
        v
    }

    /// Clips that contribute sound to the output.
    pub fn audible_clips(&self) -> Vec<(usize, &Clip)> {
        self.clips()
            .filter(|(ti, c)| self.tracks[*ti].gain() > 0.0 && self.clip_has_audio(c))
            .collect()
    }

    pub fn output_has_video(&self) -> bool {
        !self.visible_video_clips().is_empty()
    }

    /// Output canvas: taken from the first video clip on the timeline (or the
    /// first imported video when the timeline has none).
    pub fn canvas(&self) -> Option<Canvas> {
        let from_timeline = self
            .timeline_order()
            .into_iter()
            .find_map(|(_, c)| self.media(c.media).and_then(|m| m.info.video.clone()));
        let video = from_timeline.or_else(|| self.media.iter().find_map(|m| m.info.video.clone()))?;
        Some(Canvas {
            width: (video.width.max(2)) & !1,
            height: (video.height.max(2)) & !1,
            fps: video.fps,
        })
    }

    /// Restore id allocation after replacing state wholesale (e.g. undo).
    pub fn ensure_ids_above(&mut self, other: &Project) {
        self.next_id = self.next_id.max(other.next_id);
    }
}
