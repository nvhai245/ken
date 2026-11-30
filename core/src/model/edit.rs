//! Pure edit operations: adding, moving, trimming clips and snapping.

use super::project::*;
use crate::Time;

/// Nearest position to `desired` where a clip of `dur` fits on `track`
/// without overlapping any clip other than `exclude`.
fn fit_in_gap(track: &Track, exclude: Option<ClipId>, desired: Time, dur: Time) -> Time {
    let desired = desired.clamp_min(Time::ZERO);
    let mut gaps = Vec::new();
    let mut prev_end = Time::ZERO;
    for c in track.clips.iter().filter(|c| Some(c.id) != exclude) {
        if c.start > prev_end {
            gaps.push((prev_end, c.start));
        }
        prev_end = prev_end.max(c.end());
    }
    gaps.push((prev_end, Time::MAX));

    gaps.into_iter()
        .filter(|(a, b)| *b - *a >= dur)
        .map(|(a, b)| desired.max(a).min(b - dur))
        .min_by_key(|pos| pos.abs_diff(desired))
        .unwrap_or(prev_end)
}

impl Project {
    fn sort_track(&mut self, track: usize) {
        self.tracks[track].clips.sort_by_key(|c| c.start);
    }

    /// Place the whole of `media` on `track` as close to `start` as possible.
    pub fn add_clip(&mut self, track: usize, media: MediaId, start: Time) -> Result<ClipId, EditError> {
        if track >= self.tracks.len() {
            return Err(EditError::BadTrack);
        }
        let dur = self.media(media).ok_or(EditError::UnknownMedia)?.info.duration;
        let start = fit_in_gap(&self.tracks[track], None, start, dur);
        let id = self.alloc_id();
        self.tracks[track].clips.push(Clip {
            id,
            media,
            start,
            src_in: Time::ZERO,
            src_out: dur,
        });
        self.sort_track(track);
        Ok(id)
    }

    /// Move a clip to `track` at (or as close as possible to) `start`.
    pub fn move_clip(&mut self, id: ClipId, track: usize, start: Time) -> Result<(), EditError> {
        if track >= self.tracks.len() {
            return Err(EditError::BadTrack);
        }
        let (ti, ci) = self.locate_clip(id).ok_or(EditError::UnknownClip)?;
        let mut clip = self.tracks[ti].clips.remove(ci);
        clip.start = fit_in_gap(&self.tracks[track], None, start, clip.duration());
        self.tracks[track].clips.push(clip);
        self.sort_track(track);
        Ok(())
    }

    /// Move the left edge of a clip to `new_start`, keeping its right edge.
    pub fn trim_start(&mut self, id: ClipId, new_start: Time) -> Result<(), EditError> {
        let (ti, ci) = self.locate_clip(id).ok_or(EditError::UnknownClip)?;
        let track = &mut self.tracks[ti];
        let prev_end = if ci > 0 { track.clips[ci - 1].end() } else { Time::ZERO };
        let c = &mut track.clips[ci];
        let lower = prev_end.max(c.start - c.src_in).max(Time::ZERO);
        let upper = c.end() - MIN_CLIP;
        if upper < lower {
            return Ok(());
        }
        let ns = new_start.max(lower).min(upper);
        c.src_in += ns - c.start;
        c.start = ns;
        Ok(())
    }

    /// Move the right edge of a clip to `new_end`, keeping its left edge.
    pub fn trim_end(&mut self, id: ClipId, new_end: Time) -> Result<(), EditError> {
        let (ti, ci) = self.locate_clip(id).ok_or(EditError::UnknownClip)?;
        let media_dur = {
            let media = self.tracks[ti].clips[ci].media;
            self.media(media).ok_or(EditError::UnknownMedia)?.info.duration
        };
        let track = &mut self.tracks[ti];
        let next_start = track.clips.get(ci + 1).map(|n| n.start).unwrap_or(Time::MAX);
        let c = &mut track.clips[ci];
        let upper = next_start.min(c.start + (media_dur - c.src_in));
        let lower = c.start + MIN_CLIP;
        if upper < lower {
            return Ok(());
        }
        let ne = new_end.max(lower).min(upper);
        c.src_out = c.src_in + (ne - c.start);
        Ok(())
    }

    pub fn remove_clip(&mut self, id: ClipId) -> Result<Clip, EditError> {
        let (ti, ci) = self.locate_clip(id).ok_or(EditError::UnknownClip)?;
        Ok(self.tracks[ti].clips.remove(ci))
    }

    /// Paste a copy of `clip` (same media and trim, new id) on `track` as
    /// close to `start` as possible without overlapping other clips.
    pub fn paste_clip(&mut self, track: usize, clip: &Clip, start: Time) -> Result<ClipId, EditError> {
        if track >= self.tracks.len() {
            return Err(EditError::BadTrack);
        }
        if self.media(clip.media).is_none() {
            return Err(EditError::UnknownMedia);
        }
        let start = fit_in_gap(&self.tracks[track], None, start, clip.duration());
        let id = self.alloc_id();
        self.tracks[track].clips.push(Clip {
            id,
            start,
            ..clip.clone()
        });
        self.sort_track(track);
        Ok(id)
    }

    /// Drag the start of the export range, keeping it before the end.
    pub fn set_range_start(&mut self, t: Time) {
        let (_, end) = self.export_range();
        // Forget a stored end that is currently being ignored as invalid.
        if self.range_out.is_some_and(|o| o.min(self.duration()) != end) {
            self.range_out = None;
        }
        let t = t.min(end - MIN_CLIP).clamp_min(Time::ZERO);
        self.range_in = (t > Time::ZERO).then_some(t);
    }

    /// Drag the end of the export range, keeping it after the start. At the end
    /// of the timeline it goes back to following the timeline.
    pub fn set_range_end(&mut self, t: Time) {
        let (start, _) = self.export_range();
        if self.range_in.is_some_and(|i| i != start) {
            self.range_in = None;
        }
        let t = t.max(start + MIN_CLIP).min(self.duration());
        self.range_out = (t < self.duration()).then_some(t);
    }

    /// Start the export range at `t`; an end at or before `t` is reset.
    pub fn mark_range_start(&mut self, t: Time) {
        if t >= self.export_range().1 {
            self.range_out = None;
        }
        self.set_range_start(t);
    }

    /// End the export range at `t`; a start at or after `t` is reset.
    pub fn mark_range_end(&mut self, t: Time) {
        if t <= self.export_range().0 {
            self.range_in = None;
        }
        self.set_range_end(t);
    }

    pub fn clear_range(&mut self) {
        self.range_in = None;
        self.range_out = None;
    }

    /// Times things snap to: zero, the playhead and every clip edge (except
    /// those of `exclude`).
    pub fn snap_targets(&self, exclude: Option<ClipId>, playhead: Time) -> Vec<Time> {
        let mut v = vec![Time::ZERO, playhead];
        for (_, c) in self.clips().filter(|(_, c)| Some(c.id) != exclude) {
            v.push(c.start);
            v.push(c.end());
        }
        v.sort();
        v.dedup();
        v
    }
}

/// Snap `t` to the nearest target within `threshold`.
pub fn snap_to(targets: &[Time], t: Time, threshold: Time) -> Option<Time> {
    targets
        .iter()
        .copied()
        .filter(|x| x.abs_diff(t) <= threshold)
        .min_by_key(|x| x.abs_diff(t))
}

/// Snap a span (a moving clip) by either of its edges. Returns the adjusted
/// start and the time of the snap guide, if any.
pub fn snap_span(targets: &[Time], start: Time, dur: Time, threshold: Time) -> (Time, Option<Time>) {
    let s = snap_to(targets, start, threshold).map(|x| (x.abs_diff(start), x, x));
    let e = snap_to(targets, start + dur, threshold).map(|x| (x.abs_diff(start + dur), x - dur, x));
    match (s, e) {
        (Some(a), Some(b)) => {
            let best = if a.0 <= b.0 { a } else { b };
            (best.1, Some(best.2))
        }
        (Some(a), None) | (None, Some(a)) => (a.1, Some(a.2)),
        (None, None) => (start, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::{AudioInfo, MediaInfo, VideoInfo};
    use std::path::PathBuf;

    fn info(name: &str, secs: i64, video: bool) -> MediaInfo {
        MediaInfo {
            path: PathBuf::from(name),
            duration: Time::from_secs(secs),
            format_name: "mov,mp4".into(),
            format_long_name: String::new(),
            video: video.then(|| VideoInfo {
                codec: "h264".into(),
                width: 1280,
                height: 720,
                fps: 30.0,
            }),
            audio: Some(AudioInfo {
                codec: "aac".into(),
                sample_rate: 48_000,
                channels: 2,
            }),
        }
    }

    fn s(x: i64) -> Time {
        Time::from_secs(x)
    }

    #[test]
    fn unlimited_media_but_no_duplicates() {
        let mut p = Project::new();
        for i in 0..50 {
            p.add_media(info(&format!("{i}.mp4"), 5, true)).unwrap();
        }
        assert_eq!(p.media.len(), 50);
        assert_eq!(p.tracks.len(), NUM_TRACKS);
        let mut p = Project::new();
        p.add_media(info("a.mp4", 5, true)).unwrap();
        assert_eq!(p.add_media(info("a.mp4", 5, true)), Err(EditError::DuplicateMedia));
    }

    #[test]
    fn add_avoids_overlap() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        // Dropping on top of an existing clip pushes to the nearest free gap.
        let b = p.add_clip(0, m, s(3)).unwrap();
        assert_eq!(p.clip(a).unwrap().start, s(0));
        assert_eq!(p.clip(b).unwrap().start, s(10));
    }

    #[test]
    fn paste_keeps_trim_and_avoids_overlap() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        p.trim_start(a, s(2)).unwrap();
        p.trim_end(a, s(6)).unwrap();
        let copied = p.clip(a).unwrap().clone();
        assert_eq!((copied.src_in, copied.src_out), (s(2), s(6)));

        // Pasting on top of the original lands in the nearest gap: [0,2) is too
        // small for the 4s clip, so right after it.
        let b = p.paste_clip(0, &copied, s(3)).unwrap();
        assert_ne!(a, b);
        let pasted = p.clip(b).unwrap();
        assert_eq!((pasted.start, pasted.src_in, pasted.src_out), (s(6), s(2), s(6)));
        let order: Vec<_> = p.tracks[0].clips.iter().map(|c| c.id).collect();
        assert_eq!(order, vec![a, b]);

        // Another track, at the asked position.
        let c = p.paste_clip(3, &copied, s(1)).unwrap();
        assert_eq!(p.locate_clip(c), Some((3, 0)));
        assert_eq!(p.clip(c).unwrap().start, s(1));

        // Works after the original is gone (cut), not after its media is.
        p.remove_clip(a).unwrap();
        let d = p.paste_clip(0, &copied, s(0)).unwrap();
        assert_eq!(p.clip(d).unwrap().start, s(0));
        assert_eq!(p.paste_clip(NUM_TRACKS, &copied, s(0)), Err(EditError::BadTrack));
        p.remove_media(m).unwrap();
        assert_eq!(p.paste_clip(0, &copied, s(0)), Err(EditError::UnknownMedia));
    }

    #[test]
    fn move_into_gap_and_between_tracks() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 4, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        let b = p.add_clip(0, m, s(10)).unwrap();
        let c = p.add_clip(1, m, s(0)).unwrap();
        // Gap [4,10) on track 0 fits the 4s clip; asking for 3 snaps it to 4.
        p.move_clip(c, 0, s(3)).unwrap();
        assert_eq!(p.locate_clip(c), Some((0, 1)));
        assert_eq!(p.clip(c).unwrap().start, s(4));
        // Clips stay sorted.
        let order: Vec<_> = p.tracks[0].clips.iter().map(|c| c.id).collect();
        assert_eq!(order, vec![a, c, b]);
        // Moving a clip onto itself (same track) excludes itself from collisions.
        p.move_clip(b, 0, s(9)).unwrap();
        assert_eq!(p.clip(b).unwrap().start, s(9).max(s(8)));
        // Negative positions clamp to zero on an empty track.
        p.move_clip(a, 2, Time::from_secs(-5)).unwrap();
        assert_eq!(p.clip(a).unwrap().start, s(0));
    }

    #[test]
    fn trimming_clamps() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        let b = p.add_clip(0, m, s(12)).unwrap();

        // Cannot extend past the source start.
        p.trim_start(b, s(5)).unwrap();
        assert_eq!(p.clip(b).unwrap().start, s(12));
        // Trim in, then extend back to the previous clip's end but no further.
        p.trim_start(b, s(15)).unwrap();
        assert_eq!((p.clip(b).unwrap().start, p.clip(b).unwrap().src_in), (s(15), s(3)));
        p.trim_start(b, s(11)).unwrap();
        assert_eq!(p.clip(b).unwrap().start, s(12));

        // Right edge: cannot pass the next clip nor the media length.
        p.trim_end(a, s(3)).unwrap();
        assert_eq!(p.clip(a).unwrap().end(), s(3));
        p.trim_end(a, s(20)).unwrap();
        assert_eq!(p.clip(a).unwrap().end(), s(10));
        p.trim_end(b, s(100)).unwrap();
        assert_eq!(p.clip(b).unwrap().end(), s(22));

        // Minimum length.
        p.trim_end(a, s(0)).unwrap();
        assert_eq!(p.clip(a).unwrap().duration(), MIN_CLIP);
    }

    #[test]
    fn snapping() {
        let targets = vec![s(0), s(5), s(10)];
        let thr = Time::from_millis(200);
        assert_eq!(snap_to(&targets, Time::from_millis(5_150), thr), Some(s(5)));
        assert_eq!(snap_to(&targets, Time::from_millis(5_300), thr), None);
        // A 3s clip whose end is near 10 snaps by its end.
        let (start, guide) = snap_span(&targets, Time::from_millis(7_100), s(3), thr);
        assert_eq!((start, guide), (s(7), Some(s(10))));
        let (start, guide) = snap_span(&targets, Time::from_millis(7_500), s(3), thr);
        assert_eq!((start, guide), (Time::from_millis(7_500), None));
    }

    #[test]
    fn video_picking_respects_order_and_visibility() {
        let mut p = Project::new();
        let v = p.add_media(info("v.mp4", 10, true)).unwrap();
        let a = p.add_media(info("a.mp3", 10, false)).unwrap();
        let top = p.add_clip(0, v, s(0)).unwrap();
        let low = p.add_clip(1, v, s(0)).unwrap();
        p.add_clip(2, a, s(0)).unwrap();
        assert_eq!(p.video_clip_at(s(1)).unwrap().1.id, top);
        p.tracks[0].hidden = true;
        assert_eq!(p.video_clip_at(s(1)).unwrap().1.id, low);
        assert!(p.video_clip_at(s(11)).is_none());
        p.tracks[1].muted = true;
        assert_eq!(p.audible_clips().len(), 2); // hidden track still plays sound
    }

    #[test]
    fn only_tracks_with_video_clips_have_video() {
        let mut p = Project::new();
        let v = p.add_media(info("v.mp4", 5, true)).unwrap();
        let a = p.add_media(info("a.mp3", 5, false)).unwrap();
        let clip = p.add_clip(0, v, s(0)).unwrap();
        p.add_clip(1, a, s(0)).unwrap();
        assert!(p.track_has_video(0));
        assert!(!p.track_has_video(1)); // audio only
        assert!(!p.track_has_video(2)); // empty
        assert!(!p.track_has_video(NUM_TRACKS));
        p.move_clip(clip, 1, s(5)).unwrap();
        assert!(!p.track_has_video(0) && p.track_has_video(1));
    }

    #[test]
    fn export_range_defaults_and_clamping() {
        let mut p = Project::new();
        // Nothing to mark on an empty timeline.
        p.mark_range_start(s(1));
        p.mark_range_end(s(2));
        assert_eq!((p.range_in, p.range_out), (None, None));

        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        assert_eq!(p.export_range(), (s(0), s(10)));
        assert!(!p.has_partial_range());

        // An untouched end follows the timeline.
        p.set_range_start(s(2));
        let b = p.add_clip(0, m, s(10)).unwrap();
        assert_eq!(p.export_range(), (s(2), s(20)));

        // The handles can't cross.
        p.set_range_end(s(0));
        assert_eq!(p.export_range(), (s(2), s(2) + MIN_CLIP));
        p.set_range_end(s(8));
        p.set_range_start(s(30));
        assert_eq!(p.export_range(), (s(8) - MIN_CLIP, s(8)));

        // Dragging back to the edges restores the defaults.
        p.set_range_start(Time::from_secs(-3));
        p.set_range_end(s(99));
        assert_eq!((p.range_in, p.range_out), (None, None));

        // A range left beyond the timeline is ignored, then replaced on edit.
        p.set_range_start(s(12));
        p.set_range_end(s(15));
        p.remove_clip(b).unwrap();
        assert_eq!(p.export_range(), (s(0), s(10)));
        p.set_range_end(s(6));
        assert_eq!((p.range_in, p.range_out), (None, Some(s(6))));
        assert!(p.clip(a).is_some());
    }

    #[test]
    fn marking_past_the_other_end_resets_it() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        p.add_clip(0, m, s(0)).unwrap();
        p.mark_range_start(s(2));
        p.mark_range_end(s(4));
        p.mark_range_start(s(6));
        assert_eq!(p.export_range(), (s(6), s(10)));
        p.mark_range_end(s(3));
        assert_eq!(p.export_range(), (s(0), s(3)));
        p.clear_range();
        assert!(!p.has_partial_range());
    }

    #[test]
    fn cropping_trims_and_shifts_clips() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 10, true)).unwrap();
        let a = p.add_clip(0, m, s(0)).unwrap();
        p.add_clip(0, m, s(20)).unwrap(); // outside the range
        let c = p.add_clip(1, m, s(5)).unwrap();
        p.set_range_start(s(3));
        p.set_range_end(s(8));
        let q = p.cropped_to_range();
        assert_eq!(q.clips().count(), 2);
        let a = q.clip(a).unwrap();
        assert_eq!((a.start, a.src_in, a.src_out), (s(0), s(3), s(8)));
        let c = q.clip(c).unwrap();
        assert_eq!((c.start, c.src_in, c.src_out), (s(2), s(0), s(3)));
        assert!(!q.has_partial_range());
    }

    #[test]
    fn remove_media_removes_clips() {
        let mut p = Project::new();
        let m = p.add_media(info("a.mp4", 5, true)).unwrap();
        p.add_clip(0, m, s(0)).unwrap();
        p.add_clip(3, m, s(0)).unwrap();
        p.remove_media(m).unwrap();
        assert!(p.is_empty() && p.media.is_empty());
    }
}
