//! The preview monitor with transport controls (top-right).

use gtk::prelude::*;
use gtk::{gdk, glib};
use ken_core::Time;
use ken_core::ffmpeg::frames::VideoFrame;

pub struct Preview {
    pub root: gtk::Box,
    picture: gtk::Picture,
    placeholder: gtk::Box,
    placeholder_icon: gtk::Image,
    placeholder_label: gtk::Label,
    play: gtk::Button,
    time: gtk::Label,
}

impl Preview {
    pub fn new() -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.set_margin_top(12);
        root.set_margin_bottom(8);
        root.set_margin_start(6);
        root.set_margin_end(12);

        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.set_can_shrink(true);

        let placeholder_icon = gtk::Image::from_icon_name("video-x-generic-symbolic");
        placeholder_icon.set_pixel_size(64);
        let placeholder_label = gtk::Label::new(None);
        placeholder_label.add_css_class("title-4");
        let placeholder = gtk::Box::new(gtk::Orientation::Vertical, 12);
        placeholder.set_halign(gtk::Align::Center);
        placeholder.set_valign(gtk::Align::Center);
        placeholder.add_css_class("preview-placeholder");
        placeholder.append(&placeholder_icon);
        placeholder.append(&placeholder_label);

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&picture));
        overlay.add_overlay(&placeholder);
        overlay.add_css_class("preview-surface");
        overlay.set_overflow(gtk::Overflow::Hidden);
        overlay.set_size_request(320, 180);
        root.append(&overlay);

        // Transport bar.
        let bar = gtk::CenterBox::new();
        let time = gtk::Label::new(Some("00:00.00 / 00:00.00"));
        time.add_css_class("timecode");
        time.add_css_class("dim-label");
        bar.set_start_widget(Some(&time));

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let to_start = gtk::Button::builder()
            .icon_name("media-skip-backward-symbolic")
            .tooltip_text("Go to Start (Home)")
            .action_name("app.go-start")
            .build();
        to_start.add_css_class("flat");
        to_start.add_css_class("circular");
        let play = gtk::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .tooltip_text("Play (Space)")
            .action_name("app.play-pause")
            .build();
        play.add_css_class("circular");
        play.add_css_class("suggested-action");
        play.set_size_request(42, 42);
        let to_end = gtk::Button::builder()
            .icon_name("media-skip-forward-symbolic")
            .tooltip_text("Go to End (End)")
            .action_name("app.go-end")
            .build();
        to_end.add_css_class("flat");
        to_end.add_css_class("circular");
        controls.append(&to_start);
        controls.append(&play);
        controls.append(&to_end);
        bar.set_center_widget(Some(&controls));
        root.append(&bar);

        let p = Self {
            root,
            picture,
            placeholder,
            placeholder_icon,
            placeholder_label,
            play,
            time,
        };
        p.show_placeholder("video-x-generic-symbolic", "Drag media onto the timeline");
        p
    }

    pub fn show_frame(&self, frame: &VideoFrame) {
        let bytes = glib::Bytes::from(&frame.data[..]);
        let tex = gdk::MemoryTexture::new(
            frame.width as i32,
            frame.height as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            (frame.width * 4) as usize,
        );
        self.picture.set_paintable(Some(&tex));
        self.placeholder.set_visible(false);
    }

    pub fn show_placeholder(&self, icon: &str, text: &str) {
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.placeholder_icon.set_icon_name(Some(icon));
        self.placeholder_label.set_label(text);
        self.placeholder.set_visible(true);
    }

    pub fn set_time(&self, pos: Time, total: Time) {
        self.time
            .set_label(&format!("{} / {}", pos.timecode(), total.timecode()));
    }

    pub fn set_playing(&self, playing: bool) {
        if playing {
            self.play.set_icon_name("media-playback-pause-symbolic");
            self.play.set_tooltip_text(Some("Pause (Space)"));
        } else {
            self.play.set_icon_name("media-playback-start-symbolic");
            self.play.set_tooltip_text(Some("Play (Space)"));
        }
    }
}
