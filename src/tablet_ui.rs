//! Options > Tablet: the tablet server's on/off switch, this PC's addresses, the paired tablets,
//! and the Allow / Deny question for a new one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, RichText};
use serde_json::{json, Value};

use crate::gameactions::Tap;
use crate::opendeck::tablet::{self, Handle, Options};
use crate::telemetry::Live;

fn settings() -> PathBuf {
    crate::dirs::config().join("tablet.json")
}

/// Off unless the file says on.
fn enabled(file: &Path) -> bool {
    std::fs::read(file).ok().and_then(|t| serde_json::from_slice::<Value>(&t).ok()).is_some_and(|v| v["enabled"] == Value::Bool(true))
}

fn set_enabled(file: &Path, on: bool) {
    if let Err(e) = crate::dirs::save(file, json!({ "enabled": on }).to_string()) {
        eprintln!("star-panel: could not save {}: {e}", file.display());
    }
}

pub struct TabletUi {
    pub open: bool,
    live: Arc<Mutex<Live>>,
    state: Arc<Mutex<String>>,
    server: Option<Handle>,
    tap: Arc<dyn Tap>,
    on: bool,
    error: Option<String>,
    addresses: Vec<std::net::Ipv4Addr>,
    /// the request the window has already opened itself for
    asked: Option<u64>,
}

impl TabletUi {
    /// `live` and `state`: the window's own telemetry and monitor snapshot.
    pub fn load(live: Arc<Mutex<Live>>, state: Arc<Mutex<String>>, tap: Arc<dyn Tap>) -> Self {
        let mut ui = TabletUi { open: false, live, state, server: None, tap, on: enabled(&settings()), error: None, addresses: Vec::new(), asked: None };
        if ui.on {
            ui.start();
        }
        ui
    }

    fn start(&mut self) {
        let opts = Options { port: mfd_proto::PORT, demo: false, tap: Some(Arc::clone(&self.tap)) };
        match tablet::start(Arc::clone(&self.live), Arc::clone(&self.state), opts) {
            Ok(h) => {
                self.addresses = h.addresses();
                (self.server, self.error) = (Some(h), None);
            }
            Err(e) => self.error = Some(format!("Could not open port {}: {e}. Is Star-Panel already serving the tablet?", mfd_proto::PORT)),
        }
    }

    pub fn status(&self) -> &'static str {
        match (self.on, &self.server) {
            (true, Some(_)) => "on",
            (true, None) => "problem",
            _ => "off",
        }
    }

    /// Call every frame: a new tablet's question opens the window by itself.
    pub fn show(&mut self, ctx: &egui::Context) {
        let pending = self.server.as_ref().and_then(Handle::pending);
        if self.server.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if let Some(p) = pending.as_ref().filter(|p| self.asked != Some(p.id)) {
            (self.asked, self.open) = (Some(p.id), true);
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        if !self.open {
            return;
        }
        let mut open = true;
        let mut switch = None;
        egui::Window::new("Tablet").open(&mut open).collapsible(false).resizable(false).default_width(360.0).show(ctx, |ui| {
            let mut on = self.on;
            if ui.checkbox(&mut on, "Serve the Star-Panel MFD app on this network").changed() {
                switch = Some(on);
            }
            if let Some(e) = &self.error {
                ui.colored_label(egui::Color32::from_rgb(0xff, 0x5d, 0x6c), e);
            }
            let Some(server) = &self.server else { return };
            if let Some(p) = &pending {
                ui.separator();
                ui.label(format!("{} wants to press your keys. Allow it only if it shows this number:", p.name));
                ui.label(RichText::new(&p.code).size(40.0).monospace());
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        server.answer(p.id, true);
                    }
                    if ui.button("Deny").clicked() {
                        server.answer(p.id, false);
                    }
                });
            }
            ui.separator();
            let addresses: Vec<String> = self.addresses.iter().map(ToString::to_string).collect();
            ui.label(format!("The app finds this PC by itself. If it can't, enter: {}", addresses.join("  or  ")));
            ui.separator();
            let paired = server.paired();
            ui.label(if paired.is_empty() { "No tablets paired yet." } else { "Paired tablets:" });
            for (id, name) in paired {
                ui.horizontal(|ui| {
                    ui.label(name);
                    if ui.button("Forget").clicked() {
                        server.forget(id);
                    }
                });
            }
        });
        self.open = open;
        if let Some(on) = switch {
            self.on = on;
            set_enabled(&settings(), on);
            (self.server, self.error) = (None, None); // dropping the handle stops it
            if on {
                self.start();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_flag_round_trips_and_defaults_off() {
        let file = std::env::temp_dir().join(format!("sp-tablet-ui-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(!enabled(&file));
        set_enabled(&file, true);
        assert!(enabled(&file));
        set_enabled(&file, false);
        assert!(!enabled(&file));
        std::fs::write(&file, "{not json").unwrap();
        assert!(!enabled(&file));
        let _ = std::fs::remove_file(&file);
    }
}
