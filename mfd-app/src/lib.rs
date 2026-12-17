//! Star-Panel MFD: the tablet app.

pub mod net;
pub mod store;

struct App {
    taps: u32,
}

impl eframe::App for App {
    fn update(&mut self, ctx: &eframe::egui::Context, _: &mut eframe::Frame) {
        eframe::egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Star-Panel MFD");
            let button = eframe::egui::Button::new(format!("Tapped {}", self.taps)).min_size([240.0, 96.0].into());
            if ui.add(button).clicked() {
                self.taps += 1;
            }
        });
    }
}

pub fn run(options: eframe::NativeOptions) -> eframe::Result<()> {
    eframe::run_native("Star-Panel MFD", options, Box::new(|_| Ok(Box::new(App { taps: 0 }))))
}

#[cfg(target_os = "android")]
mod android;
