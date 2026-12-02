//! LineWork — a clean-room 2D CAD application. GPL-3.0-or-later.

mod app;
mod autosave;
mod view;

fn main() -> eframe::Result {
    let open = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("LineWork")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native("LineWork", options, Box::new(move |cc| Ok(Box::new(app::LineWorkApp::new(cc, open)))))
}
