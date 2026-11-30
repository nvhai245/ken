//! The multi-track timeline (bottom).
//!
//! The canvas is a viewport-sized `DrawingArea` with its own horizontal
//! adjustment (never a huge widget inside a `ScrolledWindow`), drawn with
//! cairo. Track headers on the left are regular widgets.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk, gio, glib, pango};
use ken_core::Time;
use ken_core::model::{ClipId, MediaId, NUM_TRACKS, Project, snap_span, snap_to};

use super::media_bin::DRAG_PREFIX;
use crate::state::{Change, Shared, WAVEFORM_RATE};

/// Height of the time scale, where the playhead is dragged.
const SCALE_H: f64 = 28.0;
/// Height of the strip below it holding the export range handles.
const RANGE_H: f64 = 14.0;
pub const RULER_H: f64 = SCALE_H + RANGE_H;
/// Width of an export range handle.
const HANDLE_W: f64 = 7.0;
pub const TRACK_H: f64 = 60.0;
const PAD: f64 = 12.0;
const EDGE: f64 = 8.0;
const SNAP_PX: f64 = 8.0;
const MIN_ZOOM: f64 = 1.0;
const MAX_ZOOM: f64 = 400.0;

/// Clip colours, by media index (GNOME palette).
const PALETTE: [(f64, f64, f64); 5] = [
    (0.208, 0.518, 0.894), // blue 3
    (0.149, 0.635, 0.412), // green 4
    (0.902, 0.380, 0.000), // orange 4
    (0.569, 0.255, 0.675), // purple 3
    (0.753, 0.110, 0.157), // red 4
];
const PLAYHEAD: (f64, f64, f64) = (0.878, 0.106, 0.141);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Body,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeEnd {
    Start,
    End,
}

#[derive(Clone, Copy)]
enum Hit {
    Ruler,
    Range(RangeEnd),
    Lane,
    Clip { clip: ClipId, part: Part },
    Outside,
}

#[derive(Clone, Copy)]
enum Drag {
    None,
    Scrub,
    Range { end: RangeEnd, orig: Time },
    Move { clip: ClipId, dur: Time, orig_start: Time },
    TrimStart { clip: ClipId, orig: Time },
    TrimEnd { clip: ClipId, orig: Time },
}

struct Interaction {
    drag: Drag,
    start: (f64, f64),
    before: Option<Project>,
    guide: Option<Time>,
    /// Drop preview: track, start, duration.
    ghost: Option<(usize, Time, Time)>,
}

struct TrackHeader {
    root: gtk::Box,
    hide: gtk::ToggleButton,
    mute: gtk::ToggleButton,
    volume: gtk::MenuButton,
    popover: gtk::Popover,
    scale: gtk::Scale,
}

pub struct Timeline {
    pub root: gtk::Box,
    area: gtk::DrawingArea,
    hadj: gtk::Adjustment,
    headers: Vec<TrackHeader>,
    zoom_scale: gtk::Scale,
    snap: gtk::ToggleButton,
    shared: Rc<Shared>,
    ia: RefCell<Interaction>,
    syncing: Cell<bool>,
    pointer_x: Cell<f64>,
    volume_before: RefCell<Option<Project>>,
    /// Right-click menu, and where "Paste" from it puts the clip.
    menu: gtk::PopoverMenu,
    paste_here: gio::SimpleAction,
    menu_at: Cell<(usize, Time)>,
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tooltip));
    b.add_css_class("flat");
    b
}

fn make_header() -> TrackHeader {
    let root = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    root.add_css_class("track-header");
    root.set_size_request(-1, TRACK_H as i32);
    root.set_valign(gtk::Align::Start);

    let hide = gtk::ToggleButton::builder()
        .icon_name("view-reveal-symbolic")
        .tooltip_text("Hide Video")
        .valign(gtk::Align::Center)
        .build();
    hide.add_css_class("flat");
    hide.add_css_class("circular");
    let mute = gtk::ToggleButton::builder()
        .icon_name("audio-volume-high-symbolic")
        .tooltip_text("Mute")
        .valign(gtk::Align::Center)
        .build();
    mute.add_css_class("flat");
    mute.add_css_class("circular");

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 200.0, 1.0);
    scale.set_value(100.0);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_digits(0);
    scale.add_mark(100.0, gtk::PositionType::Bottom, None);
    scale.set_width_request(200);
    let pop_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    pop_box.set_margin_top(6);
    pop_box.set_margin_bottom(6);
    pop_box.set_margin_start(6);
    pop_box.set_margin_end(6);
    let title = gtk::Label::builder().label("Volume (%)").xalign(0.0).build();
    title.add_css_class("heading");
    pop_box.append(&title);
    pop_box.append(&scale);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&pop_box));
    let volume = gtk::MenuButton::builder()
        .label("100%")
        .tooltip_text("Volume")
        .valign(gtk::Align::Center)
        .popover(&popover)
        .build();
    volume.add_css_class("flat");
    volume.set_width_request(58);

    root.append(&hide);
    root.append(&mute);
    root.append(&volume);
    TrackHeader {
        root,
        hide,
        mute,
        volume,
        popover,
        scale,
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

/// Major and minor ruler spacing in seconds for a zoom level.
fn tick_steps(zoom: f64) -> (f64, f64) {
    const STEPS: [f64; 14] = [
        0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0,
    ];
    let major = STEPS.iter().copied().find(|s| s * zoom >= 80.0).unwrap_or(3600.0);
    let minor = if major * zoom / 5.0 >= 10.0 {
        major / 5.0
    } else {
        major / 2.0
    };
    (major, minor)
}

fn tick_label(t: f64, major: f64) -> String {
    let total = t.round() as i64;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if major < 1.0 {
        let tenths = ((t * 10.0).round() as i64) % 10;
        let whole = (t * 10.0).round() as i64 / 10;
        format!("{}:{:02}.{tenths}", whole / 60, whole % 60)
    } else if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        self.menu.unparent();
    }
}

impl Timeline {
    pub fn new(shared: Rc<Shared>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("timeline-pane");

        // Toolbar.
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.add_css_class("timeline-toolbar");
        let snap = gtk::ToggleButton::builder()
            .icon_name("ken-snap-symbolic")
            .tooltip_text("Snapping (hold Shift to bypass)")
            .active(true)
            .build();
        snap.add_css_class("flat");
        let delete = icon_button("user-trash-symbolic", "Delete Clip (Delete)");
        delete.set_action_name(Some("app.delete-clip"));
        toolbar.append(&snap);
        toolbar.append(&delete);
        let clear_range = icon_button("edit-clear-symbolic", "Reset Export Range (Alt+X)");
        clear_range.set_action_name(Some("app.clear-range"));
        toolbar.append(&clear_range);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        toolbar.append(&spacer);
        let zoom_out = icon_button("zoom-out-symbolic", "Zoom Out (Ctrl+Scroll)");
        let zoom_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, MIN_ZOOM.ln(), MAX_ZOOM.ln(), 0.01);
        zoom_scale.set_draw_value(false);
        zoom_scale.set_width_request(160);
        let zoom_in = icon_button("zoom-in-symbolic", "Zoom In (Ctrl+Scroll)");
        let zoom_fit = icon_button("zoom-fit-best-symbolic", "Zoom to Fit");
        toolbar.append(&zoom_out);
        toolbar.append(&zoom_scale);
        toolbar.append(&zoom_in);
        toolbar.append(&zoom_fit);
        root.append(&toolbar);

        // Headers + canvas.
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let header_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
        header_col.add_css_class("track-headers");
        header_col.set_hexpand(false);
        let ruler_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ruler_spacer.set_size_request(-1, RULER_H as i32);
        header_col.append(&ruler_spacer);
        let headers: Vec<TrackHeader> = (0..NUM_TRACKS).map(|_| make_header()).collect();
        for h in &headers {
            header_col.append(&h.root);
        }
        body.append(&header_col);

        let canvas_col = gtk::Box::new(gtk::Orientation::Vertical, 0);
        canvas_col.set_hexpand(true);
        let area = gtk::DrawingArea::new();
        area.set_content_height((RULER_H + NUM_TRACKS as f64 * TRACK_H) as i32);
        area.set_hexpand(true);
        area.set_focusable(true);
        let hadj = gtk::Adjustment::new(0.0, 0.0, 1.0, 20.0, 200.0, 1.0);
        let scrollbar = gtk::Scrollbar::new(gtk::Orientation::Horizontal, Some(&hadj));
        canvas_col.append(&area);
        canvas_col.append(&scrollbar);
        body.append(&canvas_col);
        root.append(&body);

        let menu = gtk::PopoverMenu::from_model(None::<&gio::MenuModel>);
        menu.set_parent(&area);
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);
        let paste_here = gio::SimpleAction::new("paste-here", None);
        let group = gio::SimpleActionGroup::new();
        group.add_action(&paste_here);
        area.insert_action_group("timeline", Some(&group));

        let tl = Rc::new(Self {
            root,
            area,
            hadj,
            headers,
            zoom_scale,
            snap,
            shared,
            ia: RefCell::new(Interaction {
                drag: Drag::None,
                start: (0.0, 0.0),
                before: None,
                guide: None,
                ghost: None,
            }),
            syncing: Cell::new(false),
            pointer_x: Cell::new(0.0),
            volume_before: RefCell::new(None),
            menu,
            paste_here,
            menu_at: Cell::new((0, Time::ZERO)),
        });

        tl.connect_toolbar(&zoom_out, &zoom_in, &zoom_fit);
        tl.connect_headers();
        tl.connect_canvas();
        tl.sync_zoom_scale();
        tl.refresh();
        tl
    }

    // ---- geometry -------------------------------------------------------

    fn zoom(&self) -> f64 {
        self.shared.state.borrow().zoom
    }

    fn x_to_time(&self, x: f64) -> Time {
        Time::from_secs_f64(((x + self.hadj.value() - PAD) / self.zoom()).max(0.0))
    }

    fn time_to_x(&self, t: Time, zoom: f64) -> f64 {
        PAD + t.as_secs_f64() * zoom - self.hadj.value()
    }

    fn track_at(y: f64) -> Option<usize> {
        if y < RULER_H {
            return None;
        }
        let i = ((y - RULER_H) / TRACK_H) as usize;
        (i < NUM_TRACKS).then_some(i)
    }

    fn hit(&self, x: f64, y: f64) -> Hit {
        if y < RULER_H {
            return match self.range_handle_at(x).filter(|_| y >= SCALE_H) {
                Some(end) => Hit::Range(end),
                None => Hit::Ruler,
            };
        }
        let Some(track) = Self::track_at(y) else {
            return Hit::Outside;
        };
        let s = self.shared.state.borrow();
        for c in &s.project.tracks[track].clips {
            let (x0, x1) = (self.time_to_x(c.start, s.zoom), self.time_to_x(c.end(), s.zoom));
            if x >= x0 && x <= x1 {
                let edge = EDGE.min((x1 - x0) / 3.0);
                let part = if x - x0 <= edge {
                    Part::Left
                } else if x1 - x <= edge {
                    Part::Right
                } else {
                    Part::Body
                };
                return Hit::Clip { clip: c.id, part };
            }
        }
        Hit::Lane
    }

    /// The export range handle under `x`. The start handle extends right of
    /// its time and the end handle left of it, so both stay reachable.
    fn range_handle_at(&self, x: f64) -> Option<RangeEnd> {
        const SLOP: f64 = 4.0;
        let s = self.shared.state.borrow();
        if s.project.is_empty() {
            return None;
        }
        let (start, end) = s.project.export_range();
        let (x0, x1) = (self.time_to_x(start, s.zoom), self.time_to_x(end, s.zoom));
        [
            (RangeEnd::Start, x0 + HANDLE_W / 2.0),
            (RangeEnd::End, x1 - HANDLE_W / 2.0),
        ]
        .into_iter()
        .map(|(which, center)| (which, (x - center).abs()))
        .filter(|(_, dist)| *dist <= HANDLE_W / 2.0 + SLOP)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(which, _)| which)
    }

    // ---- public API -----------------------------------------------------

    /// Project changed: update scroll range and headers, redraw.
    pub fn refresh(&self) {
        self.update_range();
        self.sync_headers();
        self.area.queue_draw();
    }

    pub fn redraw(&self) {
        self.area.queue_draw();
    }

    /// Keep the playhead in view during playback.
    pub fn follow_playhead(&self) {
        let (playhead, zoom) = {
            let s = self.shared.state.borrow();
            (s.playhead, s.zoom)
        };
        let x = self.time_to_x(playhead, zoom);
        let w = self.area.width() as f64;
        if x > w - 40.0 || x < 0.0 {
            self.hadj.set_value((self.hadj.value() + x - 40.0).max(0.0));
        }
        self.area.queue_draw();
    }

    pub fn snapping_changed(&self) {
        let on = self.shared.state.borrow().snapping;
        if self.snap.is_active() != on {
            self.snap.set_active(on);
        }
    }

    fn update_range(&self) {
        let (dur, zoom) = {
            let s = self.shared.state.borrow();
            (s.project.duration().as_secs_f64(), s.zoom)
        };
        let width = (self.area.width() as f64).max(1.0);
        let content = PAD * 2.0 + (dur + 30.0).max(60.0) * zoom;
        let upper = content.max(width);
        let value = self.hadj.value().min(upper - width).max(0.0);
        self.hadj.configure(value, 0.0, upper, 20.0, width * 0.8, width);
    }

    fn sync_zoom_scale(&self) {
        self.syncing.set(true);
        self.zoom_scale.set_value(self.zoom().ln());
        self.syncing.set(false);
    }

    fn set_zoom(&self, zoom: f64, anchor_x: f64) {
        let old = self.zoom();
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let t = (anchor_x + self.hadj.value() - PAD) / old;
        self.shared.state.borrow_mut().zoom = zoom;
        self.update_range();
        self.hadj.set_value((PAD + t * zoom - anchor_x).max(0.0));
        self.sync_zoom_scale();
        self.area.queue_draw();
    }

    fn zoom_to_fit(&self) {
        let dur = self.shared.state.borrow().project.duration().as_secs_f64().max(1.0);
        let width = self.area.width() as f64;
        self.set_zoom((width - PAD * 2.0 - 40.0) / dur, 0.0);
        self.hadj.set_value(0.0);
    }

    fn sync_headers(&self) {
        self.syncing.set(true);
        let s = self.shared.state.borrow();
        for (i, (h, t)) in self.headers.iter().zip(&s.project.tracks).enumerate() {
            // Only tracks with video can be hidden; the saved flag is kept for
            // when a video clip comes back.
            let has_video = s.project.track_has_video(i);
            let hidden = has_video && t.hidden;
            h.hide.set_sensitive(has_video);
            h.hide.set_active(hidden);
            h.hide.set_icon_name(if hidden {
                "view-conceal-symbolic"
            } else {
                "view-reveal-symbolic"
            });
            h.hide
                .set_tooltip_text(Some(if hidden { "Show Video" } else { "Hide Video" }));
            h.mute.set_active(t.muted);
            h.mute.set_icon_name(if t.muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
            h.mute.set_tooltip_text(Some(if t.muted { "Unmute" } else { "Mute" }));
            let pct = (t.volume * 100.0).round();
            if (h.scale.value() - pct as f64).abs() > 0.5 {
                h.scale.set_value(pct as f64);
            }
            h.volume.set_label(&format!("{pct}%"));
        }
        self.syncing.set(false);
    }

    // ---- wiring ---------------------------------------------------------

    fn connect_toolbar(self: &Rc<Self>, zoom_out: &gtk::Button, zoom_in: &gtk::Button, zoom_fit: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.snap.connect_toggled(move |b| {
            let Some(tl) = weak.upgrade() else { return };
            tl.shared.state.borrow_mut().snapping = b.is_active();
            tl.shared.notify(Change::View);
        });
        let weak = Rc::downgrade(self);
        zoom_out.connect_clicked(move |_| {
            if let Some(tl) = weak.upgrade() {
                tl.set_zoom(tl.zoom() / 1.5, tl.area.width() as f64 / 2.0);
            }
        });
        let weak = Rc::downgrade(self);
        zoom_in.connect_clicked(move |_| {
            if let Some(tl) = weak.upgrade() {
                tl.set_zoom(tl.zoom() * 1.5, tl.area.width() as f64 / 2.0);
            }
        });
        let weak = Rc::downgrade(self);
        zoom_fit.connect_clicked(move |_| {
            if let Some(tl) = weak.upgrade() {
                tl.zoom_to_fit();
            }
        });
        let weak = Rc::downgrade(self);
        self.zoom_scale.connect_value_changed(move |sc| {
            let Some(tl) = weak.upgrade() else { return };
            if !tl.syncing.get() {
                tl.set_zoom(sc.value().exp(), tl.area.width() as f64 / 2.0);
            }
        });
    }

    fn connect_headers(self: &Rc<Self>) {
        for (i, h) in self.headers.iter().enumerate() {
            let weak = Rc::downgrade(self);
            h.hide.connect_toggled(move |b| {
                let Some(tl) = weak.upgrade() else { return };
                if tl.syncing.get() {
                    return;
                }
                let active = b.is_active();
                tl.shared.edit(|s| s.project.tracks[i].hidden = active);
            });
            let weak = Rc::downgrade(self);
            h.mute.connect_toggled(move |b| {
                let Some(tl) = weak.upgrade() else { return };
                if tl.syncing.get() {
                    return;
                }
                let active = b.is_active();
                tl.shared.edit(|s| s.project.tracks[i].muted = active);
            });
            let weak = Rc::downgrade(self);
            h.popover.connect_show(move |_| {
                let Some(tl) = weak.upgrade() else { return };
                let p = tl.shared.state.borrow().project.clone();
                *tl.volume_before.borrow_mut() = Some(p);
            });
            let weak = Rc::downgrade(self);
            h.popover.connect_closed(move |_| {
                let Some(tl) = weak.upgrade() else { return };
                let before = tl.volume_before.borrow_mut().take();
                if let Some(before) = before {
                    tl.shared.commit_from(&before);
                }
            });
            let weak = Rc::downgrade(self);
            h.scale.connect_value_changed(move |sc| {
                let Some(tl) = weak.upgrade() else { return };
                if tl.syncing.get() {
                    return;
                }
                tl.shared.state.borrow_mut().project.tracks[i].volume = (sc.value() / 100.0) as f32;
                tl.shared.notify(Change::Project);
            });
        }
    }

    fn connect_canvas(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.area.set_draw_func(move |area, cr, w, h| {
            if let Some(tl) = weak.upgrade() {
                tl.draw(area, cr, w as f64, h as f64);
            }
        });
        let weak = Rc::downgrade(self);
        self.area.connect_resize(move |_, _, _| {
            if let Some(tl) = weak.upgrade() {
                tl.update_range();
            }
        });
        let weak = Rc::downgrade(self);
        self.hadj.connect_value_changed(move |_| {
            if let Some(tl) = weak.upgrade() {
                tl.area.queue_draw();
            }
        });

        // Clicking, dragging, trimming.
        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(tl) = weak.upgrade() {
                tl.area.grab_focus();
                tl.drag_begin(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |g, dx, dy| {
            if let Some(tl) = weak.upgrade() {
                let shift = g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
                tl.drag_update(dx, dy, shift);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(tl) = weak.upgrade() {
                tl.drag_end();
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(tl) = weak.upgrade() {
                tl.drag_end();
            }
        });
        self.area.add_controller(drag);

        // Right click: Cut / Copy / Paste / Delete.
        let context = gtk::GestureClick::new();
        context.set_button(gdk::BUTTON_SECONDARY);
        let weak = Rc::downgrade(self);
        context.connect_pressed(move |g, _, x, y| {
            if let Some(tl) = weak.upgrade() {
                g.set_state(gtk::EventSequenceState::Claimed);
                tl.area.grab_focus();
                tl.show_menu(x, y);
            }
        });
        self.area.add_controller(context);
        let weak = Rc::downgrade(self);
        self.paste_here.connect_activate(move |_, _| {
            if let Some(tl) = weak.upgrade() {
                let (track, at) = tl.menu_at.get();
                tl.shared.paste_at(track, at);
            }
        });

        // Hover cursor.
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            let Some(tl) = weak.upgrade() else { return };
            tl.pointer_x.set(x);
            if !matches!(tl.ia.borrow().drag, Drag::None) {
                return;
            }
            let cursor = match tl.hit(x, y) {
                Hit::Range(_) => Some("ew-resize"),
                Hit::Clip {
                    part: Part::Left | Part::Right,
                    ..
                } => Some("ew-resize"),
                Hit::Clip { part: Part::Body, .. } => Some("grab"),
                _ => None,
            };
            tl.area.set_cursor_from_name(cursor);
        });
        self.area.add_controller(motion);

        // Scroll = pan, Ctrl+scroll = zoom.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let weak = Rc::downgrade(self);
        scroll.connect_scroll(move |c, dx, dy| {
            let Some(tl) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let ctrl = c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            let unit = if c.unit() == gdk::ScrollUnit::Wheel { 40.0 } else { 1.0 };
            if ctrl {
                let steps = if c.unit() == gdk::ScrollUnit::Wheel {
                    dy
                } else {
                    dy / 20.0
                };
                tl.set_zoom(tl.zoom() * 1.15f64.powf(-steps), tl.pointer_x.get());
            } else {
                let delta = if dx.abs() > dy.abs() { dx } else { dy };
                tl.hadj.set_value(tl.hadj.value() + delta * unit);
            }
            glib::Propagation::Stop
        });
        self.area.add_controller(scroll);

        // Media dropped from the bin.
        let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
        drop.set_preload(true);
        let weak = Rc::downgrade(self);
        drop.connect_motion(move |t, x, y| {
            let Some(tl) = weak.upgrade() else {
                return gdk::DragAction::empty();
            };
            let media = t
                .value()
                .and_then(|v| v.get::<String>().ok())
                .and_then(|s| parse_payload(&s));
            match media.and_then(|m| tl.drop_position(m, x, y)) {
                Some(ghost) => {
                    tl.ia.borrow_mut().ghost = Some(ghost);
                    tl.area.queue_draw();
                    gdk::DragAction::COPY
                }
                None => gdk::DragAction::empty(),
            }
        });
        let weak = Rc::downgrade(self);
        drop.connect_leave(move |_| {
            if let Some(tl) = weak.upgrade() {
                tl.ia.borrow_mut().ghost = None;
                tl.area.queue_draw();
            }
        });
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, x, y| {
            let Some(tl) = weak.upgrade() else { return false };
            tl.ia.borrow_mut().ghost = None;
            let Some(media) = value.get::<String>().ok().and_then(|s| parse_payload(&s)) else {
                return false;
            };
            let Some((track, start, _)) = tl.drop_position(media, x, y) else {
                return false;
            };
            let clip = tl.shared.edit(|s| s.project.add_clip(track, media, start).ok());
            tl.shared.select(clip);
            true
        });
        self.area.add_controller(drop);
    }

    fn show_menu(&self, x: f64, y: f64) {
        let Some(track) = Self::track_at(y) else { return };
        if !matches!(self.ia.borrow().drag, Drag::None) {
            return;
        }
        let on_clip = match self.hit(x, y) {
            Hit::Clip { clip, .. } => {
                self.shared.select(Some(clip));
                true
            }
            _ => false,
        };
        self.menu_at.set((track, self.x_to_time(x)));
        self.paste_here.set_enabled(self.shared.can_paste());

        let item = |label: &str, action: &str, accel: &str| {
            let item = gio::MenuItem::new(Some(label), Some(action));
            item.set_attribute_value("accel", Some(&accel.to_variant()));
            item
        };
        let menu = gio::Menu::new();
        if on_clip {
            let edit = gio::Menu::new();
            edit.append_item(&item("Cu_t", "app.cut-clip", "<Control>x"));
            edit.append_item(&item("_Copy", "app.copy-clip", "<Control>c"));
            edit.append_item(&item("_Paste", "timeline.paste-here", "<Control>v"));
            menu.append_section(None, &edit);
            let delete = gio::Menu::new();
            delete.append_item(&item("_Delete", "app.delete-clip", "Delete"));
            menu.append_section(None, &delete);
        } else {
            menu.append_item(&item("_Paste", "timeline.paste-here", "<Control>v"));
        }
        self.menu.set_menu_model(Some(&menu));
        self.menu
            .set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        self.menu.popup();
    }

    fn drop_position(&self, media: MediaId, x: f64, y: f64) -> Option<(usize, Time, Time)> {
        let track = Self::track_at(y)?;
        let s = self.shared.state.borrow();
        let dur = s.project.media(media)?.info.duration;
        let mut start = self.x_to_time(x);
        if s.snapping {
            let targets = s.project.snap_targets(None, s.playhead);
            start = snap_span(&targets, start, dur, Time::from_secs_f64(SNAP_PX / s.zoom)).0;
        }
        Some((track, start, dur))
    }

    // ---- interaction ----------------------------------------------------

    fn drag_begin(&self, x: f64, y: f64) {
        let hit = self.hit(x, y);
        {
            let mut ia = self.ia.borrow_mut();
            ia.start = (x, y);
            ia.guide = None;
            ia.before = None;
            ia.drag = Drag::None;
        }
        match hit {
            Hit::Clip { clip, part } => {
                let (c, project) = {
                    let s = self.shared.state.borrow();
                    let Some(c) = s.project.clip(clip).cloned() else { return };
                    (c, s.project.clone())
                };
                {
                    let mut ia = self.ia.borrow_mut();
                    ia.before = Some(project);
                    ia.drag = match part {
                        Part::Body => Drag::Move {
                            clip,
                            dur: c.duration(),
                            orig_start: c.start,
                        },
                        Part::Left => Drag::TrimStart { clip, orig: c.start },
                        Part::Right => Drag::TrimEnd { clip, orig: c.end() },
                    };
                }
                if part == Part::Body {
                    self.area.set_cursor_from_name(Some("grabbing"));
                }
                self.shared.select(Some(clip));
            }
            Hit::Lane => {
                self.shared.select(None);
                self.start_scrub(x);
            }
            Hit::Range(end) => {
                let project = self.shared.state.borrow().project.clone();
                let (start, stop) = project.export_range();
                let mut ia = self.ia.borrow_mut();
                ia.drag = Drag::Range {
                    end,
                    orig: if end == RangeEnd::Start { start } else { stop },
                };
                ia.before = Some(project);
            }
            Hit::Ruler | Hit::Outside => self.start_scrub(x),
        }
    }

    fn start_scrub(&self, x: f64) {
        self.ia.borrow_mut().drag = Drag::Scrub;
        self.shared.notify(Change::ScrubStart);
        self.shared.set_playhead(self.x_to_time(x));
    }

    fn drag_update(&self, dx: f64, dy: f64, shift: bool) {
        let (drag, (sx, sy)) = {
            let ia = self.ia.borrow();
            (ia.drag, ia.start)
        };
        let (x, y) = (sx + dx, sy + dy);
        let zoom = self.zoom();
        let delta = Time::from_secs_f64(dx / zoom);
        let threshold = Time::from_secs_f64(SNAP_PX / zoom);

        if let Drag::Scrub = drag {
            let mut t = self.x_to_time(x);
            let s = self.shared.state.borrow();
            if s.snapping && !shift {
                let targets = s.project.snap_targets(None, Time::from_secs(-1));
                t = snap_to(&targets, t, threshold).unwrap_or(t);
            }
            drop(s);
            self.shared.set_playhead(t);
            return;
        }

        let mut guide = None;
        {
            let mut s = self.shared.state.borrow_mut();
            let snapping = s.snapping && !shift;
            let playhead = s.playhead;
            match drag {
                Drag::Move { clip, dur, orig_start } => {
                    let mut start = orig_start + delta;
                    let current = s.project.locate_clip(clip).map(|(t, _)| t).unwrap_or(0);
                    let track = Self::track_at(y.clamp(RULER_H, RULER_H + NUM_TRACKS as f64 * TRACK_H - 1.0))
                        .unwrap_or(current);
                    if snapping {
                        let targets = s.project.snap_targets(Some(clip), playhead);
                        let (snapped, g) = snap_span(&targets, start, dur, threshold);
                        start = snapped;
                        guide = g;
                    }
                    let _ = s.project.move_clip(clip, track, start);
                }
                Drag::TrimStart { clip, orig } => {
                    let mut t = orig + delta;
                    if snapping {
                        let targets = s.project.snap_targets(Some(clip), playhead);
                        if let Some(x) = snap_to(&targets, t, threshold) {
                            t = x;
                            guide = Some(x);
                        }
                    }
                    let _ = s.project.trim_start(clip, t);
                }
                Drag::TrimEnd { clip, orig } => {
                    let mut t = orig + delta;
                    if snapping {
                        let targets = s.project.snap_targets(Some(clip), playhead);
                        if let Some(x) = snap_to(&targets, t, threshold) {
                            t = x;
                            guide = Some(x);
                        }
                    }
                    let _ = s.project.trim_end(clip, t);
                }
                Drag::Range { end, orig } => {
                    let mut t = orig + delta;
                    if snapping {
                        let targets = s.project.snap_targets(None, playhead);
                        if let Some(x) = snap_to(&targets, t, threshold) {
                            t = x;
                            guide = Some(x);
                        }
                    }
                    match end {
                        RangeEnd::Start => s.project.set_range_start(t),
                        RangeEnd::End => s.project.set_range_end(t),
                    }
                    // Only show the guide if the handle really ended up on it.
                    let (start, stop) = s.project.export_range();
                    guide = guide.filter(|g| *g == if end == RangeEnd::Start { start } else { stop });
                }
                Drag::None | Drag::Scrub => {}
            }
            // Only show the guide if the clip really ended up on it.
            let clip_id = match drag {
                Drag::Move { clip, .. } | Drag::TrimStart { clip, .. } | Drag::TrimEnd { clip, .. } => Some(clip),
                _ => None,
            };
            if let (Some(g), Some(c)) = (guide, clip_id.and_then(|id| s.project.clip(id)))
                && c.start != g
                && c.end() != g
            {
                guide = None;
            }
        }
        self.ia.borrow_mut().guide = guide;
        self.area.queue_draw();
    }

    fn drag_end(&self) {
        let (drag, before) = {
            let mut ia = self.ia.borrow_mut();
            ia.guide = None;
            (std::mem::replace(&mut ia.drag, Drag::None), ia.before.take())
        };
        self.area.set_cursor_from_name(None);
        if let Drag::Scrub = drag {
            self.shared.notify(Change::ScrubEnd);
        }
        if let Some(before) = before {
            self.shared.commit_from(&before);
        }
        self.update_range();
        self.area.queue_draw();
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&self, area: &gtk::DrawingArea, cr: &cairo::Context, w: f64, h: f64) {
        let s = self.shared.state.borrow();
        let ia = self.ia.borrow();
        let fg = area.color();
        let (fr, fgc, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
        let style = adw::StyleManager::default();
        let accent = style.accent_color_rgba();
        let zoom = s.zoom;
        let off = self.hadj.value();
        let tx = |t: Time| PAD + t.as_secs_f64() * zoom - off;
        let lanes_bottom = RULER_H + NUM_TRACKS as f64 * TRACK_H;

        let mut font = area.pango_context().font_description().unwrap_or_default();
        font.set_size(8 * pango::SCALE);
        let mut bold = font.clone();
        bold.set_weight(pango::Weight::Bold);

        // Lanes.
        for i in 0..NUM_TRACKS {
            let y = RULER_H + i as f64 * TRACK_H;
            cr.set_source_rgba(fr, fgc, fb, if i % 2 == 0 { 0.02 } else { 0.045 });
            cr.rectangle(0.0, y, w, TRACK_H);
            let _ = cr.fill();
        }

        // Ruler.
        cr.set_source_rgba(fr, fgc, fb, 0.06);
        cr.rectangle(0.0, 0.0, w, RULER_H);
        let _ = cr.fill();
        let (major, minor) = tick_steps(zoom);
        let t0 = ((off - PAD) / zoom).max(0.0);
        let t1 = (off + w - PAD) / zoom;
        let mut k = (t0 / minor).floor() as i64;
        loop {
            let t = k as f64 * minor;
            if t > t1 {
                break;
            }
            let x = (PAD + t * zoom - off).round() + 0.5;
            let is_major = ((t / major) - (t / major).round()).abs() < 1e-6;
            cr.set_source_rgba(fr, fgc, fb, if is_major { 0.45 } else { 0.25 });
            cr.set_line_width(1.0);
            cr.move_to(x, SCALE_H - if is_major { 10.0 } else { 5.0 });
            cr.line_to(x, SCALE_H);
            let _ = cr.stroke();
            if is_major {
                cr.set_source_rgba(fr, fgc, fb, 0.05);
                cr.move_to(x, RULER_H);
                cr.line_to(x, lanes_bottom);
                let _ = cr.stroke();
                let layout = area.create_pango_layout(Some(&tick_label(t, major)));
                layout.set_font_description(Some(&font));
                cr.set_source_rgba(fr, fgc, fb, 0.7);
                cr.move_to(x + 3.0, 3.0);
                pangocairo::functions::show_layout(cr, &layout);
            }
            k += 1;
        }
        cr.set_source_rgba(fr, fgc, fb, 0.15);
        cr.rectangle(0.0, RULER_H - 1.0, w, 1.0);
        let _ = cr.fill();

        // Clips.
        for (ti, track) in s.project.tracks.iter().enumerate() {
            for c in &track.clips {
                let (x0, x1) = (tx(c.start), tx(c.end()));
                if x1 < 0.0 || x0 > w {
                    continue;
                }
                let Some(media) = s.project.media(c.media) else {
                    continue;
                };
                let has_video = media.info.video.is_some();
                let has_audio = media.info.audio.is_some();
                let idx = s.project.media_index(c.media).unwrap_or(0);
                let (r, g, b) = PALETTE[idx % PALETTE.len()];
                let y = RULER_H + ti as f64 * TRACK_H + 3.0;
                let ch = TRACK_H - 6.0;
                let cw = (x1 - x0).max(2.0);
                let dimmed = track.hidden && has_video;
                let selected = s.selected == Some(c.id);

                rounded_rect(cr, x0, y, cw, ch, 6.0);
                cr.set_source_rgba(r, g, b, if dimmed { 0.35 } else { 0.92 });
                let _ = cr.fill_preserve();
                if selected {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                    cr.set_line_width(2.0);
                } else {
                    cr.set_source_rgba(0.0, 0.0, 0.0, 0.25);
                    cr.set_line_width(1.0);
                }
                let _ = cr.stroke();

                let _ = cr.save();
                rounded_rect(cr, x0 + 1.0, y + 1.0, cw - 2.0, ch - 2.0, 5.0);
                cr.clip();

                // Title.
                let lx = x0.max(0.0) + 6.0;
                let layout = area.create_pango_layout(Some(&media.info.file_name()));
                layout.set_font_description(Some(&bold));
                layout.set_width((((x1.min(w) - lx) - 6.0).max(0.0) * pango::SCALE as f64) as i32);
                layout.set_ellipsize(pango::EllipsizeMode::End);
                cr.set_source_rgba(1.0, 1.0, 1.0, if dimmed { 0.6 } else { 0.95 });
                cr.move_to(lx, y + 3.0);
                pangocairo::functions::show_layout(cr, &layout);

                let body_y = y + 19.0;
                let body_h = ch - 22.0;
                let mut wave_x0 = x0;

                // Thumbnail.
                if let (true, Some(surf)) = (has_video, s.assets.get(&c.media).and_then(|a| a.thumb_surface.as_ref())) {
                    let th = body_h;
                    let tw = th * surf.width() as f64 / surf.height().max(1) as f64;
                    if cw > tw + 12.0 {
                        let _ = cr.save();
                        cr.translate(x0 + 4.0, body_y);
                        cr.scale(tw / surf.width() as f64, th / surf.height() as f64);
                        let _ = cr.set_source_surface(surf, 0.0, 0.0);
                        let _ = cr.paint_with_alpha(if dimmed { 0.4 } else { 1.0 });
                        let _ = cr.restore();
                        wave_x0 = x0 + tw + 8.0;
                    }
                }

                // Waveform.
                if let (true, Some(peaks)) = (has_audio, s.assets.get(&c.media).and_then(|a| a.waveform.clone())) {
                    let mid = body_y + body_h / 2.0;
                    let a = if track.muted { 0.25 } else { 0.6 };
                    cr.set_source_rgba(1.0, 1.0, 1.0, a);
                    let start_px = wave_x0.max(0.0).floor() as i64;
                    let end_px = x1.min(w).ceil() as i64;
                    let rate = WAVEFORM_RATE as f64;
                    for px in start_px..end_px {
                        let src = c.src_in.as_secs_f64() + (px as f64 - x0) / zoom;
                        let i0 = (src * rate).floor().max(0.0) as usize;
                        let i1 = (((src + 1.0 / zoom) * rate).ceil() as usize).max(i0 + 1);
                        let peak = peaks
                            .get(i0..i1.min(peaks.len()))
                            .and_then(|sl| sl.iter().copied().reduce(f32::max))
                            .unwrap_or(0.0) as f64;
                        let hh = (peak * body_h / 2.0).max(0.5);
                        cr.rectangle(px as f64, mid - hh, 1.0, hh * 2.0);
                    }
                    let _ = cr.fill();
                }
                if track.muted && has_audio {
                    let layout = area.create_pango_layout(Some("muted"));
                    layout.set_font_description(Some(&font));
                    let (lw, _) = layout.pixel_size();
                    if cw > lw as f64 + 80.0 {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.8);
                        cr.move_to(x1.min(w) - lw as f64 - 8.0, y + 3.0);
                        pangocairo::functions::show_layout(cr, &layout);
                    }
                }
                let _ = cr.restore();

                // Trim handles on the selected clip.
                if selected && cw > 24.0 {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
                    rounded_rect(cr, x0 + 3.0, y + ch / 2.0 - 9.0, 3.0, 18.0, 1.5);
                    rounded_rect(cr, x1 - 6.0, y + ch / 2.0 - 9.0, 3.0, 18.0, 1.5);
                    let _ = cr.fill();
                }
            }
        }

        // Export range: handles in their strip, with the rest dimmed.
        if !s.project.is_empty() {
            let (start, end) = s.project.export_range();
            let (x0, x1) = (tx(start), tx(end));
            let (ar, ag, ab) = (accent.red() as f64, accent.green() as f64, accent.blue() as f64);
            let partial = s.project.has_partial_range();

            if partial {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
                if start > Time::ZERO {
                    cr.rectangle(0.0, RULER_H, x0.max(0.0), lanes_bottom - RULER_H);
                }
                // Anything past the end of the timeline is outside too.
                cr.rectangle(x1.max(0.0), RULER_H, (w - x1.max(0.0)).max(0.0), lanes_bottom - RULER_H);
                let _ = cr.fill();
                cr.set_source_rgba(ar, ag, ab, 0.9);
                cr.set_line_width(1.0);
                for x in [x0, x1] {
                    cr.move_to(x.round() + 0.5, RULER_H);
                    cr.line_to(x.round() + 0.5, lanes_bottom);
                }
                let _ = cr.stroke();
            }

            cr.set_source_rgba(ar, ag, ab, 0.35);
            cr.rectangle(x0, SCALE_H + 4.0, (x1 - x0).max(0.0), RANGE_H - 8.0);
            let _ = cr.fill();
            cr.set_source_rgba(ar, ag, ab, 1.0);
            rounded_rect(cr, x0, SCALE_H + 1.0, HANDLE_W, RANGE_H - 3.0, 2.0);
            rounded_rect(cr, x1 - HANDLE_W, SCALE_H + 1.0, HANDLE_W, RANGE_H - 3.0, 2.0);
            let _ = cr.fill();
        }

        // Drop preview.
        if let Some((track, start, dur)) = ia.ghost {
            let (x0, x1) = (tx(start), tx(start + dur));
            let y = RULER_H + track as f64 * TRACK_H + 3.0;
            rounded_rect(cr, x0, y, (x1 - x0).max(2.0), TRACK_H - 6.0, 6.0);
            cr.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 0.3);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 0.9);
            cr.set_line_width(1.5);
            cr.set_dash(&[5.0, 3.0], 0.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }

        // Snap guide.
        if let Some(g) = ia.guide {
            let x = tx(g).round() + 0.5;
            cr.set_source_rgba(0.965, 0.827, 0.176, 0.95);
            cr.set_line_width(1.0);
            cr.set_dash(&[4.0, 3.0], 0.0);
            cr.move_to(x, RULER_H);
            cr.line_to(x, lanes_bottom);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }

        // Playhead.
        let x = tx(s.playhead).round() + 0.5;
        if x >= -8.0 && x <= w + 8.0 {
            let (r, g, b) = PLAYHEAD;
            cr.set_source_rgb(r, g, b);
            cr.set_line_width(1.5);
            cr.move_to(x, SCALE_H - 6.0);
            cr.line_to(x, h);
            let _ = cr.stroke();
            cr.move_to(x - 6.0, 2.0);
            cr.line_to(x + 6.0, 2.0);
            cr.line_to(x + 6.0, SCALE_H - 12.0);
            cr.line_to(x, SCALE_H - 5.0);
            cr.line_to(x - 6.0, SCALE_H - 12.0);
            cr.close_path();
            let _ = cr.fill();
        }
    }
}

fn parse_payload(s: &str) -> Option<MediaId> {
    s.strip_prefix(DRAG_PREFIX)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks() {
        assert_eq!(tick_steps(40.0).0, 2.0);
        assert_eq!(tick_steps(400.0).0, 0.2);
        assert_eq!(tick_label(65.0, 5.0), "1:05");
        assert_eq!(tick_label(1.5, 0.5), "0:01.5");
    }
}
