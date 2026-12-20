//! `asweep-desktop` — native GUI over the public `asweep_lib` API (eframe/egui).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod logic;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([800.0, 600.0])
            .with_min_inner_size([800.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("asweep", options, Box::new(|cc| Ok(Box::new(app::DesktopApp::new(cc)))))
}
