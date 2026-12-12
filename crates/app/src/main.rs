// Without this, Windows opens a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod devices;
mod session_view;
mod settings;
mod settings_view;
mod talk_key;
mod theme;

use eframe::egui;

/// `zackig [server]` connects immediately, for example from a desktop shortcut.
fn main() -> eframe::Result {
    let server = std::env::args().nth(1);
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
        Box::new(|creation| Ok(Box::new(app::App::new(&creation.egui_ctx, server)))),
    )
}
