//! Choosing a PC: the ones that answered, or an address typed on our own keypad (there's no
//! on-screen keyboard to rely on).

use std::net::{IpAddr, SocketAddr};

use eframe::egui::{self, Button, RichText};
use mfd_proto::PORT;

use super::{pal, App, Screen};
use crate::net::Cmd;

enum Do {
    Connect(SocketAddr),
    Screen(Screen),
    Cancel,
    Type(String),
}

pub(super) fn show(app: &mut App, ctx: &egui::Context) {
    let mut todo = None;
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.08);
            ui.label(RichText::new("STAR-PANEL MFD").size(30.0).color(pal().info));
            ui.add_space(16.0);
            if let Some(n) = &app.notice {
                ui.label(RichText::new(n).color(pal().warn));
                ui.add_space(8.0);
            }
            match &app.screen {
                Screen::Code(code) => {
                    ui.label("Check that your PC shows the same number, then click Allow there.");
                    ui.label(RichText::new(code).size(96.0).monospace());
                    if ui.button("Cancel").clicked() {
                        todo = Some(Do::Cancel);
                    }
                }
                Screen::Keypad(typed) => keypad(ui, typed, &mut todo),
                _ => {
                    ui.label(RichText::new("On the PC: Star-Panel, Options, Tablet: on. Then tap your PC here.").color(pal().dim));
                    ui.add_space(12.0);
                    if app.found.is_empty() {
                        ui.label("Looking for your PC…");
                    }
                    for (name, addr) in &app.found {
                        if ui.add(Button::new(format!("{name}   {}", addr.ip())).min_size([420.0, 64.0].into())).clicked() {
                            todo = Some(Do::Connect(*addr));
                        }
                    }
                    ui.add_space(20.0);
                    if ui.button("Enter the PC's IP address").clicked() {
                        todo = Some(Do::Screen(Screen::Keypad(String::new())));
                    }
                }
            }
        });
    });
    match todo {
        Some(Do::Connect(addr)) => {
            app.notice = None;
            app.screen = Screen::Find;
            app.send(Cmd::Connect(addr));
        }
        Some(Do::Screen(s)) => app.screen = s,
        Some(Do::Type(t)) => app.screen = Screen::Keypad(t),
        Some(Do::Cancel) => {
            app.send(Cmd::Disconnect);
            app.screen = Screen::Find;
        }
        None => {}
    }
}

fn keypad(ui: &mut egui::Ui, typed: &str, todo: &mut Option<Do>) {
    ui.label(RichText::new(if typed.is_empty() { "the address the PC's Tablet page shows" } else { typed }).size(30.0).monospace());
    ui.add_space(8.0);
    let width = 3.0 * 96.0 + 2.0 * ui.spacing().item_spacing.x;
    for row in [["1", "2", "3"], ["4", "5", "6"], ["7", "8", "9"], [".", "0", "DEL"]] {
        ui.allocate_ui_with_layout([width, 56.0].into(), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            for k in row {
                if ui.add(Button::new(k).min_size([96.0, 56.0].into())).clicked() {
                    let mut t = typed.to_string();
                    if k == "DEL" {
                        t.pop();
                    } else if t.len() < 15 {
                        t.push_str(k);
                    }
                    *todo = Some(Do::Type(t));
                }
            }
        });
    }
    ui.add_space(8.0);
    let ip = typed.parse::<IpAddr>().ok();
    if ui.add_enabled(ip.is_some(), Button::new("Connect").min_size([width, 56.0].into())).clicked() {
        *todo = ip.map(|ip| Do::Connect(SocketAddr::new(ip, PORT)));
    }
    if ui.button("Back").clicked() {
        *todo = Some(Do::Screen(Screen::Find));
    }
}
