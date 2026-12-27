//! The app's screens: finding and pairing with a PC (`connect`), then the MFD itself (`mfd`).

mod connect;
mod mfd;
pub mod touch;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};

use crate::net::{self, Cmd, Event};
use mfd_proto::{ToTablet, VERSION};

/// The colours of one of the app's themes (the PC's deck styles): what the screen is drawn in.
pub(crate) struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub bad: Color32,
    /// the accent: lit buttons, dials, the page name
    pub info: Color32,
    /// the faint grid of the glass, a pressed button's fill, the screen's own fill
    pub grid: Color32,
    pub held: Color32,
    pub glass: Color32,
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// (the PC's style id, its palette): Industrial, Cockpit steel, Glass HUD, Retro CRT, Modern. The
/// colours are the ones the key pictures use in that style.
pub(crate) static THEMES: [(&str, Palette); 5] = [
    ("mfd", Palette { bg: c(0x0c0804), panel: c(0x1a1208), line: c(0x6a4219), text: c(0xffd6a0), dim: c(0xd0965a), ok: c(0x3ddc97), warn: c(0xfad03c), bad: c(0xff6a74), info: c(0xff9224), grid: c(0x160e06), held: c(0x3a2410), glass: c(0x0f0a05) }),
    ("steel", Palette { bg: c(0x101215), panel: c(0x181b1f), line: c(0x60656c), text: c(0xeceff4), dim: c(0x969ea8), ok: c(0x3ddc97), warn: c(0xfac83c), bad: c(0xff6670), info: c(0x54beff), grid: c(0x191c20), held: c(0x2a3038), glass: c(0x14171a) }),
    ("hud", Palette { bg: c(0x03070c), panel: c(0x08131c), line: c(0x1f5a73), text: c(0xdcf4ff), dim: c(0x7fa6ba), ok: c(0x5fe8c4), warn: c(0xffb02e), bad: c(0xff4d4d), info: c(0x4fd8ff), grid: c(0x08121a), held: c(0x0c3042), glass: c(0x060d14) }),
    ("crt", Palette { bg: c(0x020a05), panel: c(0x05160a), line: c(0x146030), text: c(0xdeffe4), dim: c(0x7acc90), ok: c(0x8cffa6), warn: c(0xffd060), bad: c(0xff7a6e), info: c(0x60f082), grid: c(0x051a0b), held: c(0x0f4a24), glass: c(0x031208) }),
    ("modern", Palette { bg: c(0x0e1217), panel: c(0x161c23), line: c(0x3a4450), text: c(0xecf0ee), dim: c(0x8f9dab), ok: c(0x3ddc97), warn: c(0xfac83c), bad: c(0xff6068), info: c(0x54beff), grid: c(0x141a20), held: c(0x223445), glass: c(0x11161c) }),
];

/// Which theme is showing (an index into `THEMES`): the Glass HUD until the PC says otherwise.
static THEME: AtomicUsize = AtomicUsize::new(2);

pub(crate) fn pal() -> &'static Palette {
    &THEMES[THEME.load(Ordering::Relaxed)].1
}

/// Take the PC's style. False if it isn't one of ours (the theme stays).
pub(crate) fn set_theme(id: &str) -> bool {
    match THEMES.iter().position(|(i, _)| *i == id) {
        Some(n) => {
            THEME.store(n, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Paint the window's own defaults (background, lettering) in the theme.
fn restyle(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals.panel_fill = pal().bg;
    style.visuals.override_text_color = Some(pal().text);
    ctx.set_style(style);
}

/// Rajdhani (headings and numbers) and Share Tech Mono (labels), both under the SIL Open Font
/// Licence (assets/fonts): the squared, technical look of the game's own screens.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("rajdhani".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Rajdhani-SemiBold.ttf"))));
    fonts.font_data.insert("sharetech".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/ShareTechMono-Regular.ttf"))));
    for (family, name) in [(egui::FontFamily::Proportional, "rajdhani"), (egui::FontFamily::Monospace, "sharetech")] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.insert(0, name.into()); // the built-in fonts stay behind for any glyph these lack
        }
    }
    ctx.set_fonts(fonts);
}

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
        style.visuals.panel_fill = pal().bg;
        style.visuals.override_text_color = Some(pal().text);
        style.spacing.button_padding = egui::vec2(16.0, 12.0);
        style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(20.0));
        style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(18.0));
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_style(style);
        install_fonts(ctx);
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
                Event::Msg(ToTablet::Theme(id)) => {
                    if set_theme(&id) {
                        restyle(ctx);
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f64 {
        let f = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn every_theme_the_pc_can_send_has_a_palette_and_no_other() {
        let ours: Vec<&str> = THEMES.iter().map(|(id, _)| *id).collect();
        assert_eq!(ours, mfd_proto::STYLES);
    }

    #[test]
    fn all_lettering_reads_on_every_themes_screen() {
        for (id, p) in &THEMES {
            for (name, fg) in [("text", p.text), ("dim", p.dim), ("ok", p.ok), ("warn", p.warn), ("bad", p.bad), ("info", p.info)] {
                for (on, bg) in [("bg", p.bg), ("panel", p.panel), ("glass", p.glass)] {
                    let r = contrast(fg, bg);
                    assert!(r >= 4.5, "{id}: {name} on {on} is {r:.2}:1");
                }
            }
        }
    }

    #[test]
    fn an_unknown_style_leaves_the_theme_alone() {
        assert!(set_theme("steel"));
        assert!(!set_theme("neon"));
        assert!(std::ptr::eq(pal(), &THEMES[1].1));
        set_theme("hud");
    }
}
