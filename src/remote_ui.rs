//! Options > Game PC: follow the game on another PC (this PC shows its data in place of its own).

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, RichText};

use crate::remote::{self, Remote, Status};
use crate::telemetry::Live;

pub struct RemoteUi {
    pub open: bool,
    remote: Remote,
    /// what is typed in the address box
    typed: String,
    bad_address: bool,
}

/// "192.168.1.5" or "192.168.1.5:7943"; the port defaults to the tablet port.
fn parse_addr(text: &str) -> Option<SocketAddr> {
    let t = text.trim();
    t.parse::<SocketAddr>().ok().or_else(|| t.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, mfd_proto::PORT)))
}

/// One line for the window, saying where the link stands and what to do about it.
fn describe(s: &Status) -> String {
    match s {
        Status::Idle => "Not following a game PC.".into(),
        Status::Connecting => "Connecting…".into(),
        Status::Code(c) => format!("Click Allow on the game PC if it shows this number: {c}"),
        Status::Connected(name) => format!("Showing the game on {name}."),
        Status::Denied => "The game PC said no.".into(),
        Status::Unreachable => "The game PC does not answer. Is Star-Panel running there with Options > Tablet on?".into(),
        Status::Unproven => "Something answers under that PC's name but can't prove it is that PC. Not connecting.".into(),
        Status::Forgotten => "The game PC has forgotten this one. Pick it again to pair.".into(),
        Status::Version(v) => format!("The game PC speaks tablet protocol {v}; update Star-Panel on both."),
        Status::Lost => "Lost the game PC. Trying again…".into(),
    }
}

impl RemoteUi {
    pub fn load(live: Arc<Mutex<Live>>) -> Self {
        RemoteUi { open: false, remote: remote::start(crate::dirs::config(), live), typed: String::new(), bad_address: false }
    }

    /// For the Options row.
    pub fn status(&self) -> &'static str {
        match self.remote.status() {
            Status::Connected(_) => "on",
            Status::Idle => "off",
            _ => "problem",
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let mut open = true;
        egui::Window::new("Game PC").open(&mut open).collapsible(false).resizable(false).default_width(360.0).show(ctx, |ui| {
            ui.label("Show the game that runs on another PC. On that PC, turn on Options > Tablet.");
            ui.separator();
            ui.label(describe(&self.remote.status()));
            if let Some(name) = self.remote.paired() {
                ui.horizontal(|ui| {
                    ui.label(format!("Following: {name}"));
                    if ui.button("Stop and forget").clicked() {
                        self.remote.forget();
                    }
                });
            }
            ui.separator();
            if ui.button("Look for game PCs").clicked() {
                self.remote.find();
            }
            for (name, addr) in self.remote.found() {
                if ui.button(format!("{name}  ({})", addr.ip())).clicked() {
                    self.remote.connect(addr);
                }
            }
            ui.horizontal(|ui| {
                ui.label("Or its address:");
                ui.text_edit_singleline(&mut self.typed);
                if ui.button("Connect").clicked() {
                    match parse_addr(&self.typed) {
                        Some(addr) => {
                            self.bad_address = false;
                            self.remote.connect(addr);
                        }
                        None => self.bad_address = true,
                    }
                }
            });
            if self.bad_address {
                ui.label(RichText::new("That is not an address like 192.168.1.5").color(egui::Color32::from_rgb(0xff, 0x5d, 0x6c)));
            }
        });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_may_leave_out_the_port() {
        assert_eq!(parse_addr(" 192.168.1.5 "), Some("192.168.1.5:7943".parse().unwrap()));
        assert_eq!(parse_addr("10.0.0.2:9000"), Some("10.0.0.2:9000".parse().unwrap()));
        assert_eq!(parse_addr("game-pc"), None);
        assert_eq!(parse_addr(""), None);
    }

    #[test]
    fn every_state_says_something_and_the_code_is_shown() {
        assert!(describe(&Status::Code("1234".into())).contains("1234"));
        for s in [Status::Idle, Status::Connecting, Status::Denied, Status::Unreachable, Status::Unproven, Status::Forgotten, Status::Lost, Status::Version(2), Status::Connected("A".into())] {
            assert!(!describe(&s).is_empty());
        }
    }
}
