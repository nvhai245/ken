//! Main window: layout, actions, import, and preview/playback glue.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk, gio, glib};
use ken_core::Time;
use ken_core::ffmpeg::frames::{VideoFrame, extract_frame, waveform};
use ken_core::ffmpeg::{self, MediaInfo, encoders};
use ken_core::model::MediaId;
use ken_core::playback::{Engine, Scrubber};

use crate::APP_ID;
use crate::state::{AppState, Change, MediaAssets, Shared, WAVEFORM_RATE};
use crate::ui::export_dialog;
use crate::ui::media_bin::MediaBin;
use crate::ui::preview::Preview;
use crate::ui::timeline::Timeline;

pub struct Ui {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    shared: Rc<Shared>,
    media_bin: Rc<MediaBin>,
    preview: Preview,
    timeline: Rc<Timeline>,
    engine: RefCell<Engine>,
    scrubber: Scrubber,
    scrub_seq: Cell<u64>,
    /// Scrub results up to this request are outdated and not shown.
    scrub_floor: Cell<u64>,
    /// `Some` while the playhead is being dragged; `true` if playback should
    /// continue on release.
    resume_after_scrub: Cell<Option<bool>>,
    last_still: RefCell<Option<(PathBuf, Time, (u32, u32))>>,
    play_gen: Cell<u64>,
    actions: RefCell<HashMap<&'static str, gio::SimpleAction>>,
}

pub fn build(app: &adw::Application) -> Option<Rc<Ui>> {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Ken")
        .default_width(1280)
        .default_height(860)
        .width_request(900)
        .height_request(640)
        .build();
    let toasts = adw::ToastOverlay::new();
    window.set_content(Some(&toasts));

    if let Err(e) = ffmpeg::tools() {
        let page = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title("FFmpeg Not Found")
            .description(e.to_string())
            .build();
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&page));
        toasts.set_child(Some(&tv));
        window.present();
        return None;
    }
    // Query encoders off the main thread so the export dialog opens instantly.
    std::thread::spawn(|| {
        encoders::available();
    });

    let shared = Shared::new();
    let media_bin = MediaBin::new(shared.clone());
    let preview = Preview::new();
    let timeline = Timeline::new(shared.clone());

    // Header bar.
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Ken", "")));
    let import = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label("Import")
                .build(),
        )
        .action_name("app.import")
        .tooltip_text("Import Media (Ctrl+O)")
        .build();
    header.pack_start(&import);
    let undo = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .action_name("app.undo")
        .tooltip_text("Undo (Ctrl+Z)")
        .build();
    let redo = gtk::Button::builder()
        .icon_name("edit-redo-symbolic")
        .action_name("app.redo")
        .tooltip_text("Redo (Ctrl+Shift+Z)")
        .build();
    header.pack_start(&undo);
    header.pack_start(&redo);

    let menu = gio::Menu::new();
    menu.append(Some("_About Ken"), Some("app.about"));
    menu.append(Some("_Quit"), Some("app.quit"));
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text("Main Menu")
        .build();
    header.pack_end(&menu_btn);
    let export = gtk::Button::builder()
        .label("Export…")
        .action_name("app.export")
        .tooltip_text("Export (Ctrl+E)")
        .build();
    export.add_css_class("suggested-action");
    header.pack_end(&export);

    // Body.
    let top = gtk::Paned::new(gtk::Orientation::Horizontal);
    top.set_start_child(Some(&media_bin.root));
    top.set_end_child(Some(&preview.root));
    top.set_resize_start_child(false);
    top.set_shrink_start_child(false);
    top.set_shrink_end_child(false);
    top.set_position(340);
    top.set_vexpand(true);

    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&top);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&timeline.root);

    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&body));
    toasts.set_child(Some(&tv));

    let (scrub_tx, scrub_rx) = async_channel::unbounded::<(u64, anyhow::Result<VideoFrame>)>();
    let scrubber = Scrubber::new(move |seq, res| {
        let _ = scrub_tx.send_blocking((seq, res));
    });

    let ui = Rc::new(Ui {
        window,
        toasts,
        shared: shared.clone(),
        media_bin,
        preview,
        timeline,
        engine: RefCell::new(Engine::new()),
        scrubber,
        scrub_seq: Cell::new(0),
        scrub_floor: Cell::new(0),
        resume_after_scrub: Cell::new(None),
        last_still: RefCell::new(None),
        play_gen: Cell::new(0),
        actions: RefCell::new(HashMap::new()),
    });

    // Scrub results.
    let weak = Rc::downgrade(&ui);
    glib::spawn_future_local(async move {
        while let Ok((seq, res)) = scrub_rx.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            // While dragging, newer requests are usually pending already; show
            // every frame that moves forward so scrubbing stays live.
            if seq <= ui.scrub_floor.get() || ui.engine.borrow().is_playing() {
                continue;
            }
            ui.scrub_floor.set(seq);
            match res {
                Ok(frame) => ui.preview.show_frame(&frame),
                Err(e) => {
                    log::debug!("scrub: {e:#}");
                    let (w, h) = ui.engine.borrow().preview_size();
                    ui.preview.show_frame(&VideoFrame::black(w, h));
                }
            }
        }
    });

    let weak = Rc::downgrade(&ui);
    shared.connect(move |c| {
        if let Some(ui) = weak.upgrade() {
            ui.on_change(c);
        }
    });
    let weak = Rc::downgrade(&ui);
    shared.set_import_hook(move |paths| {
        if let Some(ui) = weak.upgrade() {
            ui.import_paths(paths);
        }
    });

    ui.setup_actions(app);
    ui.setup_keys();
    ui.update_actions();
    ui.update_time();

    let weak = Rc::downgrade(&ui);
    ui.window.connect_close_request(move |_| {
        if let Some(ui) = weak.upgrade() {
            ui.engine.borrow_mut().pause();
        }
        glib::Propagation::Proceed
    });
    ui.window.present();
    ui.setup_debug_hooks();
    Some(ui)
}

fn frame_to_surface(f: &VideoFrame) -> Option<cairo::ImageSurface> {
    let mut data = Vec::with_capacity(f.data.len());
    for px in f.data.as_chunks::<4>().0 {
        data.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    cairo::ImageSurface::create_for_data(
        data,
        cairo::Format::ARgb32,
        f.width as i32,
        f.height as i32,
        f.width as i32 * 4,
    )
    .ok()
}

fn frame_to_texture(f: &VideoFrame) -> gdk::Texture {
    gdk::MemoryTexture::new(
        f.width as i32,
        f.height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from(&f.data[..]),
        (f.width * 4) as usize,
    )
    .upcast()
}

impl Ui {
    pub fn present(&self) {
        self.window.present();
    }

    /// Developer aids, driven by environment variables:
    /// `KEN_DEBUG_SNAPSHOT=out.png` renders the window to a PNG after
    /// `KEN_DEBUG_SNAPSHOT_DELAY` ms (default 3000) and quits.
    fn setup_debug_hooks(self: &Rc<Self>) {
        // `KEN_DEBUG_ACTIONS=play-pause@2500,export@6000` activates app actions after delays (ms).
        for item in std::env::var("KEN_DEBUG_ACTIONS").unwrap_or_default().split(',') {
            let Some((name, ms)) = item.split_once('@') else {
                continue;
            };
            let Ok(ms) = ms.parse::<u64>() else { continue };
            let name = name.to_string();
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_millis(ms), move || {
                let Some(ui) = weak.upgrade() else { return };
                let action = ui.actions.borrow().get(name.as_str()).cloned();
                match action {
                    Some(a) => a.activate(None),
                    None => log::warn!("unknown debug action {name}"),
                }
            });
        }
        let Ok(path) = std::env::var("KEN_DEBUG_SNAPSHOT") else {
            return;
        };
        let delay = std::env::var("KEN_DEBUG_SNAPSHOT_DELAY")
            .ok()
            .and_then(|d| d.parse().ok())
            .unwrap_or(3000);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
            let Some(ui) = weak.upgrade() else { return };
            let (w, h) = (ui.window.width() as f64, ui.window.height() as f64);
            let paintable = gtk::WidgetPaintable::new(Some(&ui.window));
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, w, h);
            let renderer = ui.window.native().and_then(|n| n.renderer());
            if let (Some(node), Some(renderer)) = (snapshot.to_node(), renderer) {
                let texture = renderer.render_texture(&node, None);
                match texture.save_to_png(&path) {
                    Ok(()) => log::info!("snapshot written to {path}"),
                    Err(e) => log::error!("snapshot failed: {e}"),
                }
            }
            if let Some(app) = ui.window.application() {
                app.quit();
            }
        });
    }

    fn toast(&self, msg: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(msg));
        toast.set_timeout(4);
        self.toasts.add_toast(toast);
    }

    // ---- change handling ------------------------------------------------

    fn on_change(self: &Rc<Self>, change: Change) {
        match change {
            Change::Project => {
                {
                    let mut s = self.shared.state.borrow_mut();
                    if let Some(id) = s.selected
                        && s.project.clip(id).is_none()
                    {
                        s.selected = None;
                    }
                    let dur = s.project.duration();
                    if s.playhead > dur {
                        s.playhead = dur;
                    }
                }
                {
                    let s = self.shared.state.borrow();
                    self.engine.borrow_mut().set_project(&s.project);
                }
                self.media_bin.refresh();
                self.timeline.refresh();
                self.update_actions();
                self.update_still();
                self.update_time();
            }
            Change::Seek => {
                if self.engine.borrow().is_playing() {
                    self.seek_while_playing();
                }
                self.timeline.redraw();
                self.update_still();
                self.update_time();
            }
            Change::ScrubStart => {
                // Hold playback while dragging so the picture follows the
                // playhead; the transport keeps showing "playing".
                let was_playing = self.engine.borrow().is_playing();
                if was_playing {
                    self.engine.borrow_mut().pause();
                    self.play_gen.set(self.play_gen.get() + 1);
                }
                self.resume_after_scrub.set(Some(was_playing));
            }
            Change::ScrubEnd => {
                if self.resume_after_scrub.take() == Some(true) {
                    let (playhead, dur) = {
                        let s = self.shared.state.borrow();
                        (s.playhead, s.project.duration())
                    };
                    if playhead < dur {
                        self.start_playback(playhead);
                    } else {
                        self.after_stop();
                    }
                }
            }
            Change::Selection => {
                self.timeline.redraw();
                self.update_actions();
            }
            Change::View => {
                self.timeline.snapping_changed();
                self.timeline.redraw();
            }
            Change::Assets => {
                self.media_bin.refresh();
                self.timeline.redraw();
            }
        }
    }

    fn update_actions(&self) {
        let s = self.shared.state.borrow();
        let actions = self.actions.borrow();
        let set = |name: &str, on: bool| {
            if let Some(a) = actions.get(name) {
                a.set_enabled(on);
            }
        };
        set("export", !s.project.is_empty());
        set("delete-clip", s.selected.is_some());
        set("copy-clip", s.selected.is_some());
        set("cut-clip", s.selected.is_some());
        set("paste-clip", self.shared.can_paste());
        set("undo", s.history.can_undo());
        set("redo", s.history.can_redo());
        set("play-pause", !s.project.is_empty());
        set("mark-in", !s.project.is_empty());
        set("mark-out", !s.project.is_empty());
        set(
            "clear-range",
            s.project.range_in.is_some() || s.project.range_out.is_some(),
        );
    }

    fn update_time(&self) {
        let s = self.shared.state.borrow();
        self.preview.set_time(s.playhead, s.project.duration());
    }

    /// Show the frame under the playhead while paused.
    fn update_still(&self) {
        if self.engine.borrow().is_playing() {
            return;
        }
        let s = self.shared.state.borrow();
        let p = &s.project;
        if p.is_empty() {
            self.discard_pending_stills();
            self.preview
                .show_placeholder("video-x-generic-symbolic", "Drag media onto the timeline");
            *self.last_still.borrow_mut() = None;
            return;
        }
        if !p.output_has_video() {
            self.discard_pending_stills();
            self.preview.show_placeholder("audio-x-generic-symbolic", "Audio only");
            *self.last_still.borrow_mut() = None;
            return;
        }
        let size = self.engine.borrow().preview_size();
        match p.video_clip_at(s.playhead) {
            None => {
                self.discard_pending_stills();
                self.preview.show_frame(&VideoFrame::black(size.0, size.1));
                *self.last_still.borrow_mut() = None;
            }
            Some((_, clip, media)) => {
                let fps = media.info.video.as_ref().map(|v| v.fps).unwrap_or(30.0);
                let last_frame = clip.src_out - Time::from_secs_f64(1.0 / fps);
                let src = clip.src_at(s.playhead).min(last_frame).max(clip.src_in);
                let key = (media.info.path.clone(), src, size);
                if self.last_still.borrow().as_ref() == Some(&key) {
                    return;
                }
                let seq = self.scrub_seq.get() + 1;
                self.scrub_seq.set(seq);
                self.scrubber.request(seq, key.0.clone(), src, size);
                *self.last_still.borrow_mut() = Some(key);
            }
        }
    }

    fn discard_pending_stills(&self) {
        self.scrub_floor.set(self.scrub_seq.get());
    }

    // ---- playback -------------------------------------------------------

    fn toggle_play(self: &Rc<Self>) {
        // During a playhead drag this only decides what happens on release.
        if let Some(resume) = self.resume_after_scrub.get() {
            if !self.shared.state.borrow().project.is_empty() {
                self.resume_after_scrub.set(Some(!resume));
                self.shared.state.borrow_mut().playing = !resume;
                self.preview.set_playing(!resume);
            }
            return;
        }
        if self.engine.borrow().is_playing() {
            let pos = self.engine.borrow_mut().pause();
            if let Some(pos) = pos {
                let mut s = self.shared.state.borrow_mut();
                s.playhead = pos.min(s.project.duration());
            }
            self.after_stop();
            return;
        }
        let (empty, playhead, dur) = {
            let s = self.shared.state.borrow();
            (s.project.is_empty(), s.playhead, s.project.duration())
        };
        if empty {
            return;
        }
        self.start_playback(if playhead >= dur { Time::ZERO } else { playhead });
    }

    fn start_playback(self: &Rc<Self>, from: Time) {
        self.discard_pending_stills();
        self.engine.borrow_mut().play(from);
        {
            let mut s = self.shared.state.borrow_mut();
            s.playing = true;
            s.playhead = from;
        }
        *self.last_still.borrow_mut() = None;
        self.preview.set_playing(true);
        let generation = self.play_gen.get() + 1;
        self.play_gen.set(generation);
        let weak = Rc::downgrade(self);
        self.preview.root.add_tick_callback(move |_, _| {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if ui.play_gen.get() != generation {
                return glib::ControlFlow::Break;
            }
            ui.on_tick()
        });
    }

    /// Carry on playing from the new playhead position, or stop if it is at or
    /// past the end.
    fn seek_while_playing(&self) {
        let (playhead, dur) = {
            let s = self.shared.state.borrow();
            (s.playhead, s.project.duration())
        };
        self.engine.borrow_mut().pause();
        if playhead < dur {
            self.engine.borrow_mut().play(playhead);
        } else {
            self.after_stop();
        }
    }

    fn on_tick(&self) -> glib::ControlFlow {
        let tick = self.engine.borrow_mut().tick();
        let Some(tick) = tick else {
            return glib::ControlFlow::Break;
        };
        if let Some(frame) = &tick.frame {
            self.preview.show_frame(frame);
        }
        self.shared.state.borrow_mut().playhead = tick.position;
        self.timeline.follow_playhead();
        self.update_time();
        if tick.ended {
            self.after_stop();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    fn after_stop(&self) {
        self.shared.state.borrow_mut().playing = false;
        self.play_gen.set(self.play_gen.get() + 1);
        self.preview.set_playing(false);
        self.timeline.redraw();
        self.update_time();
        self.update_still();
    }

    // ---- import ---------------------------------------------------------

    fn open_import_dialog(self: &Rc<Self>) {
        let media = gtk::FileFilter::new();
        media.set_name(Some("Audio and Video"));
        media.add_mime_type("video/*");
        media.add_mime_type("audio/*");
        let all = gtk::FileFilter::new();
        all.set_name(Some("All Files"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&media);
        filters.append(&all);
        let fd = gtk::FileDialog::builder()
            .title("Import Media")
            .modal(true)
            .filters(&filters)
            .default_filter(&media)
            .build();
        let weak = Rc::downgrade(self);
        fd.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |res| {
            let (Some(ui), Ok(list)) = (weak.upgrade(), res) else {
                return;
            };
            let paths = (0..list.n_items())
                .filter_map(|i| list.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path())
                .collect();
            ui.import_paths(paths);
        });
    }

    pub fn import_paths(self: &Rc<Self>, paths: Vec<PathBuf>) {
        // Probe in parallel, but add to the project in the order given.
        let probes: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let p = path.clone();
                (path, gio::spawn_blocking(move || ffmpeg::probe(&p)))
            })
            .collect();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            for (path, probe) in probes {
                let res = probe.await;
                let Some(ui) = weak.upgrade() else { return };
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match res {
                    Ok(Ok(info)) => match ui.shared.edit(|s| s.project.add_media(info.clone())) {
                        Ok(id) => {
                            if std::env::var_os("KEN_DEBUG_AUTOPLACE").is_some() {
                                ui.shared.edit(|s| {
                                    let track = s.project.media_index(id).unwrap_or(0);
                                    let _ = s.project.add_clip(track, id, Time::ZERO);
                                });
                            }
                            ui.load_assets(id, info)
                        }
                        Err(e) => ui.toast(&format!("“{name}”: {e}")),
                    },
                    Ok(Err(e)) => ui.toast(&format!("Can't import “{name}”: {e}")),
                    Err(_) => ui.toast(&format!("Can't import “{name}”")),
                }
            }
        });
    }

    fn load_assets(self: &Rc<Self>, id: MediaId, info: MediaInfo) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if info.video.is_some() {
                let i = info.clone();
                let frame = gio::spawn_blocking(move || {
                    let at = Time::from_secs_f64(i.duration.as_secs_f64() * 0.1);
                    extract_frame(&i.path, at, 160, 90).or_else(|_| extract_frame(&i.path, Time::ZERO, 160, 90))
                })
                .await;
                let Some(ui) = weak.upgrade() else { return };
                if let Ok(Ok(frame)) = frame {
                    {
                        let mut s = ui.shared.state.borrow_mut();
                        let a = s.assets.entry(id).or_insert_with(MediaAssets::default);
                        a.thumbnail = Some(frame_to_texture(&frame));
                        a.thumb_surface = frame_to_surface(&frame);
                    }
                    ui.shared.notify(Change::Assets);
                }
            }
            if info.audio.is_some() {
                let path = info.path.clone();
                let peaks = gio::spawn_blocking(move || waveform(&path, WAVEFORM_RATE)).await;
                let Some(ui) = weak.upgrade() else { return };
                if let Ok(Ok(peaks)) = peaks {
                    ui.shared
                        .state
                        .borrow_mut()
                        .assets
                        .entry(id)
                        .or_insert_with(MediaAssets::default)
                        .waveform = Some(Rc::new(peaks));
                    ui.shared.notify(Change::Assets);
                }
            }
        });
    }

    // ---- actions --------------------------------------------------------

    fn add_action(
        self: &Rc<Self>,
        app: &adw::Application,
        name: &'static str,
        accels: &[&str],
        f: impl Fn(&Rc<Ui>) + 'static,
    ) {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            if let Some(ui) = weak.upgrade() {
                f(&ui);
            }
        });
        app.add_action(&action);
        if !accels.is_empty() {
            app.set_accels_for_action(&format!("app.{name}"), accels);
        }
        self.actions.borrow_mut().insert(name, action);
    }

    fn setup_actions(self: &Rc<Self>, app: &adw::Application) {
        self.add_action(app, "import", &["<Control>o"], |ui| ui.open_import_dialog());
        self.add_action(app, "export", &["<Control>e"], |ui| {
            if ui.engine.borrow().is_playing() {
                ui.toggle_play();
            }
            let project = ui.shared.state.borrow().project.clone();
            if let Err(msg) = export_dialog::present(&ui.window, project) {
                ui.toast(&msg);
            }
        });
        self.add_action(app, "undo", &["<Control>z"], |ui| {
            let changed = {
                let mut s = ui.shared.state.borrow_mut();
                let AppState { history, project, .. } = &mut *s;
                history.undo(project)
            };
            if changed {
                ui.shared.notify(Change::Project);
            }
        });
        self.add_action(app, "redo", &["<Control><Shift>z", "<Control>y"], |ui| {
            let changed = {
                let mut s = ui.shared.state.borrow_mut();
                let AppState { history, project, .. } = &mut *s;
                history.redo(project)
            };
            if changed {
                ui.shared.notify(Change::Project);
            }
        });
        self.add_action(app, "play-pause", &[], |ui| ui.toggle_play());
        self.add_action(app, "go-start", &[], |ui| ui.shared.set_playhead(Time::ZERO));
        self.add_action(app, "go-end", &[], |ui| {
            let end = ui.shared.state.borrow().project.duration();
            ui.shared.set_playhead(end);
        });
        self.add_action(app, "delete-clip", &[], |ui| {
            let Some(id) = ui.shared.state.borrow().selected else {
                return;
            };
            ui.shared.edit(|s| {
                let _ = s.project.remove_clip(id);
                s.selected = None;
            });
            ui.shared.notify(Change::Selection);
        });
        self.add_action(app, "copy-clip", &[], |ui| {
            ui.shared.copy_selected();
        });
        self.add_action(app, "cut-clip", &[], |ui| {
            if ui.shared.copy_selected()
                && let Some(a) = ui.actions.borrow().get("delete-clip").cloned()
            {
                a.activate(None);
            }
        });
        // Paste at the playhead, then move the playhead to the end of the
        // pasted clip so that pasting again puts the next copy right after it.
        self.add_action(app, "paste-clip", &[], |ui| {
            let Some(track) = ui.shared.paste_track() else { return };
            let at = ui.shared.state.borrow().playhead;
            if let Some(clip) = ui.shared.paste_at(track, at) {
                ui.shared.set_playhead(clip.end());
            }
        });
        self.add_action(app, "mark-in", &[], |ui| {
            ui.shared.edit(|s| s.project.mark_range_start(s.playhead));
        });
        self.add_action(app, "mark-out", &[], |ui| {
            ui.shared.edit(|s| s.project.mark_range_end(s.playhead));
        });
        self.add_action(app, "clear-range", &["<Alt>x"], |ui| {
            ui.shared.edit(|s| s.project.clear_range());
        });
        self.add_action(app, "about", &[], |ui| {
            let about = adw::AboutDialog::builder()
                .application_name("Ken")
                .application_icon(APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .comments("A lightweight tool to trim and merge video and audio files.")
                .license_type(gtk::License::Gpl30)
                .developer_name("Ken contributors")
                .build();
            about.add_legal_section(
                "FFmpeg",
                Some("© the FFmpeg developers"),
                gtk::License::Gpl30,
                Some("Ken ships the FFmpeg executables, licensed under the GPL. Source code is available at https://ffmpeg.org."),
            );
            about.present(Some(&ui.window));
        });
        self.add_action(app, "quit", &["<Control>q"], |ui| ui.window.close());
    }

    /// Editor-style single-key shortcuts that should win over focused buttons.
    fn setup_keys(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(ui) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if ui.window.visible_dialog().is_some()
                || mods.intersects(
                    gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK,
                )
            {
                return glib::Propagation::Proceed;
            }
            let in_popover = gtk::prelude::GtkWindowExt::focus(&ui.window)
                .is_some_and(|w| w.ancestor(gtk::Popover::static_type()).is_some());
            if in_popover {
                return glib::Propagation::Proceed;
            }
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let step = |ui: &Ui, dir: i64| {
                let (pos, fps) = {
                    let s = ui.shared.state.borrow();
                    (s.playhead, s.project.canvas().map(|c| c.fps).unwrap_or(30.0))
                };
                let delta = if shift {
                    Time::from_secs(1)
                } else {
                    Time::from_secs_f64(1.0 / fps)
                };
                ui.shared.set_playhead(if dir < 0 { pos - delta } else { pos + delta });
            };
            let action = |name: &str| ui.actions.borrow().get(name).cloned();
            match key {
                gdk::Key::space => {
                    if let Some(a) = action("play-pause") {
                        a.activate(None);
                    }
                }
                gdk::Key::Delete | gdk::Key::BackSpace | gdk::Key::KP_Delete => {
                    if let Some(a) = action("delete-clip") {
                        a.activate(None);
                    }
                }
                gdk::Key::Home => ui.shared.set_playhead(Time::ZERO),
                gdk::Key::End => {
                    let end = ui.shared.state.borrow().project.duration();
                    ui.shared.set_playhead(end);
                }
                gdk::Key::Left => step(&ui, -1),
                gdk::Key::Right => step(&ui, 1),
                gdk::Key::i | gdk::Key::I => {
                    if let Some(a) = action("mark-in") {
                        a.activate(None);
                    }
                }
                gdk::Key::o | gdk::Key::O => {
                    if let Some(a) = action("mark-out") {
                        a.activate(None);
                    }
                }
                gdk::Key::s => {
                    let on = !ui.shared.state.borrow().snapping;
                    ui.shared.state.borrow_mut().snapping = on;
                    ui.shared.notify(Change::View);
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);

        // Ctrl+C / Ctrl+X / Ctrl+V for clips. Handled in the bubble phase (not
        // as app accelerators) so that a focused text field keeps them.
        let clip_keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        clip_keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(ui) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let modifiers = mods & gtk::accelerator_get_default_mod_mask();
            if modifiers != gdk::ModifierType::CONTROL_MASK || ui.window.visible_dialog().is_some() {
                return glib::Propagation::Proceed;
            }
            let name = match key.to_lower() {
                gdk::Key::c => "copy-clip",
                gdk::Key::x => "cut-clip",
                gdk::Key::v => "paste-clip",
                _ => return glib::Propagation::Proceed,
            };
            if let Some(a) = ui.actions.borrow().get(name).cloned() {
                a.activate(None);
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(clip_keys);
    }
}
