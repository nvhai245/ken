//! Application state shared by all UI components, plus a tiny change bus.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::{cairo, gdk};
use ken_core::Time;
use ken_core::model::{Clip, ClipId, History, MediaId, Project};

/// What changed, so listeners can do the minimum amount of work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The project (media, clips or track settings) was edited.
    Project,
    /// The user moved the playhead.
    Seek,
    /// The user started dragging the playhead.
    ScrubStart,
    /// The playhead drag finished.
    ScrubEnd,
    /// The selected clip or the clipboard changed.
    Selection,
    /// Zoom / snapping / scroll changed (redraw only).
    View,
    /// Thumbnails or waveforms finished loading.
    Assets,
}

/// Decoded helpers for drawing a media item.
#[derive(Default)]
pub struct MediaAssets {
    pub thumbnail: Option<gdk::Texture>,
    pub thumb_surface: Option<cairo::ImageSurface>,
    /// Peak amplitudes, [`WAVEFORM_RATE`] per second.
    pub waveform: Option<Rc<Vec<f32>>>,
}

pub const WAVEFORM_RATE: u32 = 50;

pub struct AppState {
    pub project: Project,
    pub history: History,
    pub selected: Option<ClipId>,
    /// Copied clip and the track it was copied from.
    pub clipboard: Option<(usize, Clip)>,
    pub playhead: Time,
    pub playing: bool,
    pub snapping: bool,
    /// Timeline zoom in pixels per second.
    pub zoom: f64,
    pub assets: HashMap<MediaId, MediaAssets>,
}

type Listener = Rc<dyn Fn(Change)>;

#[derive(Default)]
struct Hooks {
    import: Option<Rc<dyn Fn(Vec<PathBuf>)>>,
}

pub struct Shared {
    pub state: RefCell<AppState>,
    listeners: RefCell<Vec<Listener>>,
    hooks: RefCell<Hooks>,
}

impl Shared {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(AppState {
                project: Project::new(),
                history: History::default(),
                selected: None,
                clipboard: None,
                playhead: Time::ZERO,
                playing: false,
                snapping: true,
                zoom: 40.0,
                assets: HashMap::new(),
            }),
            listeners: RefCell::new(Vec::new()),
            hooks: RefCell::new(Hooks::default()),
        })
    }

    pub fn connect(&self, f: impl Fn(Change) + 'static) {
        self.listeners.borrow_mut().push(Rc::new(f));
    }

    pub fn notify(&self, change: Change) {
        let listeners: Vec<Listener> = self.listeners.borrow().clone();
        for l in listeners {
            l(change);
        }
    }

    /// Apply an edit; records undo history if the project changed.
    pub fn edit<R>(&self, f: impl FnOnce(&mut AppState) -> R) -> R {
        let (r, changed) = {
            let mut s = self.state.borrow_mut();
            let before = s.project.clone();
            let r = f(&mut s);
            let changed = s.project != before;
            if changed {
                s.history.checkpoint(&before);
            }
            (r, changed)
        };
        if changed {
            self.notify(Change::Project);
        }
        r
    }

    /// Record `before` as an undo step if the project differs from it now
    /// (used by interactive drags that mutate the project continuously).
    pub fn commit_from(&self, before: &Project) {
        let changed = {
            let mut s = self.state.borrow_mut();
            let changed = s.project != *before;
            if changed {
                s.history.checkpoint(before);
            }
            changed
        };
        if changed {
            self.notify(Change::Project);
        }
    }

    pub fn set_playhead(&self, t: Time) {
        {
            let mut s = self.state.borrow_mut();
            s.playhead = t.clamp_min(Time::ZERO);
        }
        self.notify(Change::Seek);
    }

    pub fn select(&self, clip: Option<ClipId>) {
        let changed = {
            let mut s = self.state.borrow_mut();
            std::mem::replace(&mut s.selected, clip) != clip
        };
        if changed {
            self.notify(Change::Selection);
        }
    }

    /// Put the selected clip on the clipboard. Returns whether there was one.
    pub fn copy_selected(&self) -> bool {
        let copied = {
            let mut s = self.state.borrow_mut();
            let found = s
                .selected
                .and_then(|id| s.project.locate_clip(id))
                .map(|(ti, ci)| (ti, s.project.tracks[ti].clips[ci].clone()));
            found.map(|c| s.clipboard = Some(c)).is_some()
        };
        if copied {
            self.notify(Change::Selection);
        }
        copied
    }

    /// Whether there is a clip to paste (its media may have been removed since).
    pub fn can_paste(&self) -> bool {
        let s = self.state.borrow();
        s.clipboard
            .as_ref()
            .is_some_and(|(_, c)| s.project.media(c.media).is_some())
    }

    /// Track a keyboard paste goes to: the selected clip's, else the one the
    /// clipboard clip was copied from.
    pub fn paste_track(&self) -> Option<usize> {
        let s = self.state.borrow();
        let (from, _) = s.clipboard.as_ref()?;
        Some(
            s.selected
                .and_then(|id| s.project.locate_clip(id))
                .map_or(*from, |(t, _)| t),
        )
    }

    /// Paste the clipboard clip on `track` as close to `at` as possible and
    /// select it. Returns the pasted clip.
    pub fn paste_at(&self, track: usize, at: Time) -> Option<Clip> {
        let clip = self.state.borrow().clipboard.as_ref().map(|(_, c)| c.clone())?;
        let pasted = self.edit(|s| {
            let id = s.project.paste_clip(track, &clip, at).ok()?;
            s.project.clip(id).cloned()
        })?;
        self.select(Some(pasted.id));
        Some(pasted)
    }

    pub fn set_import_hook(&self, f: impl Fn(Vec<PathBuf>) + 'static) {
        self.hooks.borrow_mut().import = Some(Rc::new(f));
    }

    pub fn import(&self, paths: Vec<PathBuf>) {
        let hook = self.hooks.borrow().import.clone();
        if let Some(h) = hook {
            h(paths);
        }
    }
}
