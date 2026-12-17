//! The app's screens: finding and pairing with a PC (`connect`), then the MFD itself (`mfd`).

mod connect;
mod mfd;
pub mod touch;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};

use crate::net::{self, Cmd, Event};
use mfd_proto::VERSION;

pub(crate) const BG: Color32 = Color32::from_rgb(0x0b, 0x0f, 0x14);
pub(crate) const PANEL: Color32 = Color32::from_rgb(0x12, 0x18, 0x21);
pub(crate) const LINE: Color32 = Color32::from_rgb(0x24, 0x30, 0x42);
pub(crate) const TEXT: Color32 = Color32::from_rgb(0xd8, 0xe1, 0xec);
pub(crate) const DIM: Color32 = Color32::from_rgb(0x87, 0x96, 0xa8);
pub(crate) const OK: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x97);
pub(crate) const WARN: Color32 = Color32::from_rgb(0xf5, 0xb9, 0x42);
pub(crate) const BAD: Color32 = Color32::from_rgb(0xff, 0x5d, 0x6c);
pub(crate) const INFO: Color32 = Color32::from_rgb(0x4c, 0xc3, 0xff);

enum Screen {
    Find,
    Keypad(String),
    /// waiting for Allow on the PC
    Code(String),
    Mfd,
}

pub struct App {
    cmd: Sender<Cmd>,
    events: Receiver<Event>,
    screen: Screen,
    found: Vec<(String, SocketAddr)>,
    looked: Option<Instant>,
    /// why we're back on the Find screen
    notice: Option<String>,
    mfd: mfd::Mfd,
}

impl App {
    pub fn new(ctx: &egui::Context, data: PathBuf) -> App {
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.override_text_color = Some(TEXT);
        style.spacing.button_padding = egui::vec2(16.0, 12.0);
        style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(20.0));
        style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(18.0));
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_style(style);
        let wake = ctx.clone();
        let (cmd, events) = net::spawn(data, move || wake.request_repaint());
        App { cmd, events, screen: Screen::Find, found: Vec::new(), looked: None, notice: None, mfd: Default::default() }
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.cmd.send(cmd); // the worker lives as long as we do
    }

    fn back_to_find(&mut self, notice: &str) {
        self.screen = Screen::Find;
        self.notice = Some(notice.into());
    }

    fn hear(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Found { name, addr } => {
                    self.found.retain(|(n, _)| *n != name);
                    self.found.push((name, addr));
                }
                Event::Code(code) => self.screen = Screen::Code(code),
                Event::Connected(pc) => {
                    self.notice = None;
                    self.mfd = mfd::Mfd::connected(pc);
                    self.screen = Screen::Mfd;
                }
                Event::Denied => self.back_to_find("Denied on the PC."),
                Event::Forgotten => self.back_to_find("This PC no longer knows this tablet. Tap it to pair again."),
                Event::Unreachable(a) => self.back_to_find(&format!("Can't reach {} on port {}. Check the address, and that the PC's firewall allows Star-Panel on this network.", a.ip(), a.port())),
                Event::Unproven => self.back_to_find("That PC couldn't prove it is yours. If it is, press Forget for this tablet on its Tablet page, then tap it again."),
                Event::Version { pc } => self.back_to_find(if pc < VERSION { "Update the PC: its Star-Panel is older than this app." } else { "Update the app: the PC's Star-Panel is newer." }),
                Event::Lost => match self.screen {
                    Screen::Mfd => self.mfd.lost(),
                    _ => self.back_to_find("Lost the connection to the PC."),
                },
                Event::Msg(m) => self.mfd.message(ctx, m),
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.hear(ctx);
        if matches!(self.screen, Screen::Find) {
            if self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                self.looked = Some(Instant::now());
                self.send(Cmd::Discover);
            }
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        match &self.screen {
            Screen::Mfd => {
                if self.mfd.show(ctx, &self.cmd) {
                    self.send(Cmd::Disconnect);
                    self.screen = Screen::Find;
                }
            }
            _ => connect::show(self, ctx),
        }
    }
}
