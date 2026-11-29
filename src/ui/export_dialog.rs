//! Export dialog: choose format / resolution / output file, then render with
//! progress and cancellation.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use ken_core::export::{self, ExportEvent, ExportHandle, ExportSettings, FormatChoice};
use ken_core::ffmpeg::encoders;
use ken_core::model::{Canvas, Project};

struct ExportDialog {
    dialog: adw::Dialog,
    window: gtk::Window,
    project: Project,
    choices: Vec<FormatChoice>,
    resolutions: Vec<(u32, u32)>,
    rates: Vec<f64>,
    output: RefCell<PathBuf>,
    user_chose_path: Cell<bool>,
    handle: RefCell<Option<ExportHandle>>,

    stack: gtk::Stack,
    banner: adw::Banner,
    format_checks: Vec<gtk::CheckButton>,
    res_row: adw::ComboRow,
    fps_row: adw::ComboRow,
    file_row: adw::ActionRow,
    warning_row: adw::ActionRow,
    progress: gtk::ProgressBar,
    progress_label: gtk::Label,
    done: adw::StatusPage,
}

fn even(v: f64) -> u32 {
    ((v.round() as u32).max(2)) & !1
}

fn resolution_options(c: Canvas) -> Vec<(u32, u32)> {
    let mut v = vec![(c.width, c.height)];
    let short = c.width.min(c.height);
    for p in [2160u32, 1440, 1080, 720, 480, 360] {
        if p < short {
            let f = p as f64 / short as f64;
            v.push((even(c.width as f64 * f), even(c.height as f64 * f)));
        }
    }
    v
}

fn rate_options(c: Canvas) -> Vec<f64> {
    let mut v = vec![c.fps];
    for r in [24.0, 25.0, 30.0, 50.0, 60.0] {
        if (r - c.fps).abs() > 0.05 {
            v.push(r);
        }
    }
    v
}

fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|p| !p.exists())
        .expect("some free name")
}

fn with_extension(path: &Path, ext: &str) -> PathBuf {
    let current = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    if current.as_deref() == Some(ext) {
        path.to_path_buf()
    } else {
        path.with_extension(ext)
    }
}

pub fn present(window: &impl IsA<gtk::Window>, project: Project) -> Result<(), String> {
    let choices = export::format_choices(&project);
    if choices.is_empty() {
        if project.has_partial_range() {
            return Err("Nothing to export in the selected range".into());
        }
        return Err("Nothing to export: add clips to the timeline first".into());
    }
    let has_video = project.output_has_video();
    let canvas = project.canvas().filter(|_| has_video);

    let dialog = adw::Dialog::builder().title("Export").content_width(560).build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let banner = adw::Banner::new("");
    toolbar.add_top_bar(&banner);
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    toolbar.set_content(Some(&stack));
    dialog.set_child(Some(&toolbar));

    // Settings page.
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::builder()
        .title("Format")
        .description(if has_video {
            "All visible tracks are merged into one video"
        } else {
            "All tracks are mixed into one audio file"
        })
        .build();
    // One radio row per format.
    let mut format_checks: Vec<gtk::CheckButton> = Vec::new();
    for c in &choices {
        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Center);
        if let Some(first) = format_checks.first() {
            check.set_group(Some(first));
        } else {
            check.set_active(true);
        }
        let row = adw::ActionRow::builder()
            .title(c.title.as_str())
            .subtitle(c.subtitle.as_str())
            .use_markup(false)
            .build();
        row.add_prefix(&check);
        row.set_activatable_widget(Some(&check));
        group.add(&row);
        format_checks.push(check);
    }
    let warning_row = adw::ActionRow::builder()
        .title("Note")
        .use_markup(false)
        .subtitle_lines(4)
        .visible(false)
        .build();
    warning_row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    group.add(&warning_row);
    page.add(&group);

    let resolutions = canvas.map(resolution_options).unwrap_or_default();
    let rates = canvas.map(rate_options).unwrap_or_default();
    let video_group = adw::PreferencesGroup::builder()
        .title("Video")
        .visible(canvas.is_some())
        .build();
    let res_labels: Vec<String> = resolutions
        .iter()
        .enumerate()
        .map(|(i, (w, h))| {
            if i == 0 {
                format!("{w} × {h} (source)")
            } else {
                format!("{w} × {h}")
            }
        })
        .collect();
    let res_row = adw::ComboRow::builder()
        .title("Resolution")
        .model(&gtk::StringList::new(
            &res_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .build();
    let fps_labels: Vec<String> = rates
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let r = if (r - r.round()).abs() < 0.01 {
                format!("{}", r.round())
            } else {
                format!("{r:.2}")
            };
            if i == 0 {
                format!("{r} fps (source)")
            } else {
                format!("{r} fps")
            }
        })
        .collect();
    let fps_row = adw::ComboRow::builder()
        .title("Frame Rate")
        .model(&gtk::StringList::new(
            &fps_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .build();
    video_group.add(&res_row);
    video_group.add(&fps_row);
    page.add(&video_group);

    let out_group = adw::PreferencesGroup::builder().title("Output").build();
    let range = if project.has_partial_range() {
        let (start, end) = project.export_range();
        format!("{start} – {end} ({} long)", end - start)
    } else {
        "Entire timeline".into()
    };
    let range_row = adw::ActionRow::builder()
        .title("Range")
        .subtitle(range)
        .use_markup(false)
        .build();
    out_group.add(&range_row);
    let file_row = adw::ActionRow::builder()
        .title("Save As")
        .use_markup(false)
        .subtitle_selectable(true)
        .build();
    let choose = gtk::Button::from_icon_name("document-open-symbolic");
    choose.set_tooltip_text(Some("Choose File…"));
    choose.add_css_class("flat");
    choose.set_valign(gtk::Align::Center);
    file_row.add_suffix(&choose);
    file_row.set_activatable_widget(Some(&choose));
    out_group.add(&file_row);
    page.add(&out_group);

    let export_btn = gtk::Button::builder()
        .label("Export")
        .halign(gtk::Align::Center)
        .margin_top(12)
        .build();
    export_btn.add_css_class("pill");
    export_btn.add_css_class("suggested-action");
    let btn_group = adw::PreferencesGroup::new();
    btn_group.add(&export_btn);
    page.add(&btn_group);
    stack.add_named(&page, Some("settings"));

    // Progress page.
    let progress_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
    progress_box.set_valign(gtk::Align::Center);
    progress_box.set_margin_start(36);
    progress_box.set_margin_end(36);
    progress_box.set_margin_top(36);
    progress_box.set_margin_bottom(36);
    let title = gtk::Label::new(Some("Exporting…"));
    title.add_css_class("title-2");
    let progress_label = gtk::Label::new(None);
    progress_label.add_css_class("dim-label");
    progress_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    let progress = gtk::ProgressBar::builder().show_text(true).build();
    let cancel = gtk::Button::builder()
        .label("Cancel")
        .halign(gtk::Align::Center)
        .build();
    cancel.add_css_class("pill");
    progress_box.append(&title);
    progress_box.append(&progress_label);
    progress_box.append(&progress);
    progress_box.append(&cancel);
    stack.add_named(&progress_box, Some("progress"));

    // Done page.
    let done = adw::StatusPage::builder()
        .icon_name("object-select-symbolic")
        .title("Export Complete")
        .build();
    let done_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    done_buttons.set_halign(gtk::Align::Center);
    let open_folder = gtk::Button::builder().label("Open Folder").build();
    open_folder.add_css_class("pill");
    let open_file = gtk::Button::builder().label("Open").build();
    open_file.add_css_class("pill");
    open_file.add_css_class("suggested-action");
    done_buttons.append(&open_folder);
    done_buttons.append(&open_file);
    done.set_child(Some(&done_buttons));
    stack.add_named(&done, Some("done"));

    let d = Rc::new(ExportDialog {
        dialog,
        window: window.clone().upcast(),
        project,
        choices,
        resolutions,
        rates,
        output: RefCell::new(PathBuf::new()),
        user_chose_path: Cell::new(false),
        handle: RefCell::new(None),
        stack,
        banner,
        format_checks,
        res_row,
        fps_row,
        file_row,
        warning_row,
        progress,
        progress_label,
        done,
    });
    d.update_output();
    d.update_warnings();

    for check in &d.format_checks {
        let w = Rc::downgrade(&d);
        check.connect_toggled(move |c| {
            if let (Some(d), true) = (w.upgrade(), c.is_active()) {
                d.update_output();
                d.update_warnings();
            }
        });
    }
    let w = Rc::downgrade(&d);
    choose.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            d.choose_file();
        }
    });
    let w = Rc::downgrade(&d);
    export_btn.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            d.start();
        }
    });
    let w = Rc::downgrade(&d);
    cancel.connect_clicked(move |_| {
        if let Some(d) = w.upgrade()
            && let Some(h) = d.handle.borrow().as_ref()
        {
            h.cancel();
        }
    });
    let w = Rc::downgrade(&d);
    open_folder.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            let file = gio::File::for_path(&*d.output.borrow());
            gtk::FileLauncher::new(Some(&file)).open_containing_folder(Some(&d.window), gio::Cancellable::NONE, |_| {});
        }
    });
    let w = Rc::downgrade(&d);
    open_file.connect_clicked(move |_| {
        if let Some(d) = w.upgrade() {
            let file = gio::File::for_path(&*d.output.borrow());
            gtk::FileLauncher::new(Some(&file)).launch(Some(&d.window), gio::Cancellable::NONE, |_| {});
        }
    });

    // Keep the controller alive as long as the dialog.
    let keep = RefCell::new(Some(d.clone()));
    d.dialog.connect_closed(move |_| {
        keep.borrow_mut().take();
    });
    d.dialog.present(Some(&d.window));
    Ok(())
}

impl ExportDialog {
    fn format(&self) -> &FormatChoice {
        let i = self.format_checks.iter().position(|c| c.is_active()).unwrap_or(0);
        &self.choices[i.min(self.choices.len() - 1)]
    }

    fn settings(&self) -> ExportSettings {
        let (width, height) = self
            .resolutions
            .get(self.res_row.selected() as usize)
            .copied()
            .unwrap_or((0, 0));
        let fps = self
            .rates
            .get(self.fps_row.selected() as usize)
            .copied()
            .unwrap_or(30.0);
        ExportSettings {
            format: self.format().format.clone(),
            width,
            height,
            fps,
            output: self.output.borrow().clone(),
        }
    }

    fn update_output(&self) {
        let ext = self.format().format.extension().to_string();
        let path = if self.user_chose_path.get() {
            with_extension(&self.output.borrow(), &ext)
        } else {
            let video = self.project.output_has_video();
            let dir = glib::user_special_dir(if video {
                glib::UserDirectory::Videos
            } else {
                glib::UserDirectory::Music
            })
            .filter(|d| d.is_dir())
            .unwrap_or_else(glib::home_dir);
            let in_range = self.project.cropped_to_range();
            let stem = in_range
                .timeline_order()
                .first()
                .and_then(|(_, c)| self.project.media(c.media))
                .and_then(|m| m.info.path.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "export".into());
            unique_path(dir.join(format!("{stem}-edited.{ext}")))
        };
        self.file_row.set_subtitle(&path.display().to_string());
        *self.output.borrow_mut() = path;
    }

    fn update_warnings(&self) {
        let warnings = export::build(&self.project, &self.settings(), encoders::available())
            .map(|p| p.warnings)
            .unwrap_or_else(|e| vec![e.to_string()]);
        self.warning_row.set_visible(!warnings.is_empty());
        self.warning_row.set_subtitle(&warnings.join("\n"));
    }

    fn choose_file(self: &Rc<Self>) {
        let current = self.output.borrow().clone();
        let fd = gtk::FileDialog::builder().title("Export As").modal(true).build();
        if let Some(name) = current.file_name() {
            fd.set_initial_name(Some(&name.to_string_lossy()));
        }
        if let Some(dir) = current.parent() {
            fd.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        let w = Rc::downgrade(self);
        fd.save(Some(&self.window), gio::Cancellable::NONE, move |res| {
            let (Some(d), Ok(file)) = (w.upgrade(), res) else {
                return;
            };
            let Some(path) = file.path() else { return };
            let path = with_extension(&path, d.format().format.extension());
            d.user_chose_path.set(true);
            d.file_row.set_subtitle(&path.display().to_string());
            *d.output.borrow_mut() = path;
        });
    }

    fn fail(&self, msg: &str) {
        log::error!("export failed: {msg}");
        let first = msg.lines().last().unwrap_or(msg);
        self.banner
            .set_title(&glib::markup_escape_text(&format!("Export failed: {first}")));
        self.banner.set_revealed(true);
        self.stack.set_visible_child_name("settings");
        self.dialog.set_can_close(true);
    }

    fn start(self: &Rc<Self>) {
        self.banner.set_revealed(false);
        let settings = self.settings();
        let plan = match export::build(&self.project, &settings, encoders::available()) {
            Ok(p) => p,
            Err(e) => return self.fail(&e.to_string()),
        };
        log::info!("export: ffmpeg {}", plan.args_lossy().join(" "));
        let (tx, rx) = async_channel::unbounded::<ExportEvent>();
        let handle = match export::start(plan, settings.output.clone(), move |ev| {
            let _ = tx.send_blocking(ev);
        }) {
            Ok(h) => h,
            Err(e) => return self.fail(&format!("{e:#}")),
        };
        *self.handle.borrow_mut() = Some(handle);
        self.progress.set_fraction(0.0);
        self.progress.set_text(Some("0 %"));
        self.progress_label.set_label(&settings.output.display().to_string());
        self.stack.set_visible_child_name("progress");
        self.dialog.set_can_close(false);

        let d = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                match ev {
                    ExportEvent::Progress(f) => {
                        d.progress.set_fraction(f);
                        d.progress.set_text(Some(&format!("{:.0} %", f * 100.0)));
                    }
                    ExportEvent::Finished(path) => {
                        d.done.set_description(Some(&glib::markup_escape_text(
                            &path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )));
                        d.stack.set_visible_child_name("done");
                        d.dialog.set_can_close(true);
                        break;
                    }
                    ExportEvent::Cancelled => {
                        d.stack.set_visible_child_name("settings");
                        d.dialog.set_can_close(true);
                        break;
                    }
                    ExportEvent::Failed(msg) => {
                        d.fail(&msg);
                        break;
                    }
                }
            }
            d.handle.borrow_mut().take();
        });
    }
}
