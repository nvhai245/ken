//! Ken — a lightweight video/audio trimmer and merger for GNOME.

// No console window next to the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod state;
mod ui;
mod window;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

pub const APP_ID: &str = "io.github.ken.Ken";

thread_local! {
    static UI: RefCell<Option<Rc<window::Ui>>> = const { RefCell::new(None) };
}

fn ensure_window(app: &adw::Application) -> Option<Rc<window::Ui>> {
    UI.with(|cell| {
        if let Some(ui) = cell.borrow().as_ref() {
            ui.present();
            return Some(ui.clone());
        }
        let ui = window::build(app)?;
        *cell.borrow_mut() = Some(ui.clone());
        Some(ui)
    })
}

fn main() -> glib::ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    gio::resources_register_include!("ken.gresource").expect("failed to register resources");

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .resource_base_path("/io/github/ken/Ken")
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_activate(|app| {
        ensure_window(app);
    });
    // `ken file1.mp4 file2.mp3` imports the given files.
    app.connect_open(|app, files, _| {
        if let Some(ui) = ensure_window(app) {
            ui.import_paths(files.iter().filter_map(|f| f.path()).collect());
        }
    });
    app.run()
}
