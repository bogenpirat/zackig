// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod devices;
mod log;
mod session_view;
mod settings;
mod settings_view;
mod talk_key;
mod theme;

use eframe::egui;
use log::LogFile;
use std::sync::Arc;

/// `zackig [server]` connects immediately, for example from a desktop shortcut.
fn main() -> eframe::Result {
    let server = std::env::args().nth(1);
    let log = Arc::new(LogFile::open(settings::folder().as_deref()));
    log.write(concat!("Zackig ", env!("CARGO_PKG_VERSION"), " started"));
    log_panics(&log);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Zackig")
            .with_inner_size([420.0, 640.0])
            .with_min_inner_size([360.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Zackig",
        options,
        Box::new(|creation| Ok(Box::new(app::App::new(&creation.egui_ctx, server, log)))),
    )
}

/// Audio threads are restarted after a panic, so without this nobody would ever know.
fn log_panics(log: &Arc<LogFile>) {
    let log = Arc::clone(log);
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        log.write(&format!("internal error: {panic}"));
        default(panic);
    }));
}
