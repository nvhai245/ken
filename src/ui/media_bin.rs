//! The list of imported media (top-left).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio};
use ken_core::Time;
use ken_core::model::{MAX_MEDIA, MediaId};

use crate::state::Shared;

/// Drag payload prefix for media dragged from the bin to the timeline.
pub const DRAG_PREFIX: &str = "ken-media:";

pub struct MediaBin {
    pub root: gtk::Box,
    list: gtk::ListBox,
    stack: gtk::Stack,
    count: gtk::Label,
    shared: Rc<Shared>,
}

impl MediaBin {
    pub fn new(shared: Rc<Shared>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("media-panel");
        root.set_size_request(280, -1);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = gtk::Label::builder().label("Media").xalign(0.0).hexpand(true).build();
        title.add_css_class("heading");
        let count = gtk::Label::new(None);
        count.add_css_class("dim-label");
        count.add_css_class("caption");
        header.append(&title);
        header.append(&count);
        root.append(&header);

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .build();
        list.add_css_class("boxed-list");
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();

        let import_btn = gtk::Button::builder()
            .label("Import Media…")
            .action_name("app.import")
            .halign(gtk::Align::Center)
            .build();
        import_btn.add_css_class("pill");
        import_btn.add_css_class("suggested-action");
        let empty = adw::StatusPage::builder()
            .icon_name("folder-videos-symbolic")
            .title("No Media")
            .description(format!("Import or drop up to {MAX_MEDIA} video or audio files"))
            .child(&import_btn)
            .vexpand(true)
            .build();
        empty.add_css_class("compact");

        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&scroller, Some("list"));
        root.append(&stack);

        // Accept files dropped from the file manager.
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        {
            let shared = shared.clone();
            drop.connect_drop(move |_, value, _, _| {
                let Ok(files) = value.get::<gdk::FileList>() else {
                    return false;
                };
                let paths: Vec<_> = files.files().iter().filter_map(|f| f.path()).collect();
                shared.import(paths);
                true
            });
        }
        root.add_controller(drop);

        let bin = Rc::new(Self {
            root,
            list,
            stack,
            count,
            shared,
        });
        bin.refresh();
        bin
    }

    pub fn refresh(self: &Rc<Self>) {
        let state = self.shared.state.borrow();
        let media = &state.project.media;
        self.count.set_label(&format!("{} / {MAX_MEDIA}", media.len()));
        self.stack
            .set_visible_child_name(if media.is_empty() { "empty" } else { "list" });
        self.list.remove_all();

        for item in media {
            let row = adw::ActionRow::builder()
                .title(item.info.file_name())
                .subtitle(item.info.summary())
                .use_markup(false)
                .title_lines(1)
                .tooltip_text(item.info.path.display().to_string())
                .build();

            let thumb: gtk::Widget = match state.assets.get(&item.id).and_then(|a| a.thumbnail.clone()) {
                Some(tex) => {
                    let pic = gtk::Picture::for_paintable(&tex);
                    pic.set_content_fit(gtk::ContentFit::Cover);
                    pic.set_size_request(64, 36);
                    pic.add_css_class("media-thumb");
                    pic.set_overflow(gtk::Overflow::Hidden);
                    pic.upcast()
                }
                None => {
                    let icon = if item.info.video.is_some() {
                        "video-x-generic-symbolic"
                    } else {
                        "audio-x-generic-symbolic"
                    };
                    let img = gtk::Image::from_icon_name(icon);
                    img.set_pixel_size(24);
                    img.set_size_request(64, 36);
                    img.upcast()
                }
            };
            thumb.set_valign(gtk::Align::Center);
            row.add_prefix(&thumb);

            let add = gtk::Button::from_icon_name("list-add-symbolic");
            add.set_tooltip_text(Some("Append to Timeline"));
            add.add_css_class("flat");
            add.set_valign(gtk::Align::Center);
            {
                let shared = self.shared.clone();
                let id = item.id;
                add.connect_clicked(move |_| append_to_timeline(&shared, id));
            }
            row.add_suffix(&add);

            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.set_tooltip_text(Some("Remove from Project"));
            remove.add_css_class("flat");
            remove.set_valign(gtk::Align::Center);
            {
                let shared = self.shared.clone();
                let id = item.id;
                remove.connect_clicked(move |btn| confirm_remove(&shared, id, btn));
            }
            row.add_suffix(&remove);

            // Drag the row onto the timeline.
            let source = gtk::DragSource::new();
            source.set_actions(gdk::DragAction::COPY);
            let payload = format!("{DRAG_PREFIX}{}", item.id);
            source.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&payload.to_value())));
            if let Some(tex) = state.assets.get(&item.id).and_then(|a| a.thumbnail.clone()) {
                source.connect_drag_begin(move |src, _| src.set_icon(Some(&tex), 32, 18));
            }
            row.add_controller(source);

            self.list.append(&row);
        }
    }
}

fn append_to_timeline(shared: &Rc<Shared>, id: MediaId) {
    let clip = shared.edit(|s| {
        let end = s.project.tracks[0].clips.last().map(|c| c.end()).unwrap_or(Time::ZERO);
        s.project.add_clip(0, id, end).ok()
    });
    if clip.is_some() {
        shared.select(clip);
    }
}

fn confirm_remove(shared: &Rc<Shared>, id: MediaId, parent: &gtk::Button) {
    let (name, used) = {
        let s = shared.state.borrow();
        let Some(m) = s.project.media(id) else { return };
        (m.info.file_name(), s.project.clips_using(id))
    };
    if used == 0 {
        shared.edit(|s| s.project.remove_media(id).ok());
        return;
    }
    let dialog = adw::AlertDialog::new(
        Some(&format!("Remove “{name}”?")),
        Some(&format!(
            "It is used by {used} clip{} on the timeline, which will also be removed.",
            if used == 1 { "" } else { "s" }
        )),
    );
    dialog.add_responses(&[("cancel", "_Cancel"), ("remove", "_Remove")]);
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let shared = shared.clone();
    dialog.choose(Some(parent), gio::Cancellable::NONE, move |response| {
        if response == "remove" {
            shared.edit(|s| s.project.remove_media(id).ok());
        }
    });
}
