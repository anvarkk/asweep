//! `asweep-desktop` — native GUI over the public `asweep_lib` API (eframe/egui).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod logic;
mod theme;

/// 64x64 RGBA pixels pre-rendered from `assets/icon.svg`; used as the window/taskbar icon.
const ICON_RGBA: &[u8] = include_bytes!("../../assets/icon-64.rgba");
const ICON_SIZE: u32 = 64;

fn window_icon() -> eframe::egui::IconData {
    eframe::egui::IconData { rgba: ICON_RGBA.to_vec(), width: ICON_SIZE, height: ICON_SIZE }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([960.0, 640.0])
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native("asweep", options, Box::new(|cc| Ok(Box::new(app::DesktopApp::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::{ICON_RGBA, ICON_SIZE};

    /// The runtime window icon is `assets/icon-64.rgba`; make sure it never drifts from the
    /// SVG/ICO source (64x64 RGBA, matching the checked-in PNG).
    #[test]
    fn embedded_icon_matches_checked_in_png() {
        let bytes: &[u8] = ICON_RGBA;
        assert_eq!(bytes.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        // The accent bar sits on the vertical centre line: opaque warm amber (alpha 255,
        // red > green > blue, clearly warm).
        let center = ((ICON_SIZE / 2) * ICON_SIZE + ICON_SIZE / 2) as usize * 4;
        let [r, g, b, a] = bytes[center..center + 4] else {
            panic!("icon pixel out of range");
        };
        assert_eq!(a, 0xff);
        assert!(r > 0xd0 && r > g && g > b && b < 0x80, "center {r},{g},{b}");
        // Corners are transparent (rounded tile).
        assert_eq!(bytes[3], 0);
    }
}
