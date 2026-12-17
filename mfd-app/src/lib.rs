//! Star-Panel MFD: the tablet app.

pub mod net;
pub mod store;
mod ui;

/// `data`: where the app keeps what it remembers.
pub fn run(options: eframe::NativeOptions, data: std::path::PathBuf) -> eframe::Result<()> {
    eframe::run_native("Star-Panel MFD", options, Box::new(|cc| Ok(Box::new(ui::App::new(&cc.egui_ctx, data)))))
}

#[cfg(target_os = "android")]
mod android;
