//! `asweep-desktop` — native GUI over the public `asweep_lib` API (eframe/egui).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod logic;
mod theme;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([960.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native("asweep", options, Box::new(|cc| Ok(Box::new(app::DesktopApp::new(cc)))))
}
