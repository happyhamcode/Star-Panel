//! The MFD: the PC's key pictures round the edge, the ship's levels and information keys on the
//! screen in the middle, and the pages along the bottom.

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind, TextureHandle};
use mfd_proto::{PageId, Slot, ToPc, ToTablet, Vitals};

use super::touch::{bezel_rects, centre_rect, Phase, Touches};
use super::{BAD, DIM, INFO, LINE, OK, PANEL, TEXT, WARN};
use crate::net::Cmd;

const TABS: f32 = 64.0;

#[derive(Default)]
pub(super) struct Mfd {
    pc: String,
    online: bool,
    game: bool,
    auto: bool,
    page: Option<PageId>,
    bezel: Vec<Slot>,
    tiles: Vec<Slot>,
    pictures: HashMap<Slot, TextureHandle>,
    vitals: Option<Vitals>,
    touches: Touches,
    /// this screen sends real touch events; until one arrives, the mouse stands in
    real_touch: bool,
}

impl Mfd {
    pub(super) fn connected(pc: String) -> Mfd {
        Mfd { pc, online: true, auto: true, ..Default::default() }
    }

    /// The PC is gone (it lets go of held keys itself).
    pub(super) fn lost(&mut self) {
        self.online = false;
        self.touches = Touches::default();
    }

    pub(super) fn message(&mut self, ctx: &egui::Context, m: ToTablet) {
        match m {
            ToTablet::Page { page, bezel, tiles } => {
                (self.page, self.bezel, self.tiles) = (Some(page), bezel, tiles);
                self.pictures.clear();
            }
            ToTablet::Picture { page, slot, png } if Some(page) == self.page => {
                if let Ok(img) = image::load_from_memory(&png) {
                    let img = img.to_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    let colour = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    self.pictures.insert(slot, ctx.load_texture(format!("key{}", slot.0), colour, egui::TextureOptions::LINEAR));
                }
            }
            ToTablet::Vitals(v) => self.vitals = v,
            ToTablet::Status { game, auto } => (self.game, self.auto) = (game, auto),
            _ => {}
        }
    }

    /// Draw and handle touches. True: the user wants another PC.
    pub(super) fn show(&mut self, ctx: &egui::Context, cmd: &Sender<Cmd>) -> bool {
        let screen = ctx.screen_rect();
        let body = Rect::from_min_max(screen.min, pos2(screen.right(), screen.bottom() - TABS));
        let buttons: Vec<(Slot, Rect)> = self.bezel.iter().copied().zip(bezel_rects(body, self.bezel.len())).collect();

        let send = |m: ToPc| {
            let _ = cmd.send(Cmd::Send(m));
        };
        if let Some(page) = self.page {
            self.touches.page(page).into_iter().for_each(send);
            let under = |p: egui::Pos2| buttons.iter().find(|(_, r)| r.contains(p)).map(|(s, _)| (page, *s));
            let (events, focused) = ctx.input(|i| {
                let mut events = Vec::new();
                for e in &i.events {
                    if let egui::Event::Touch { id, phase, pos, .. } = e {
                        self.real_touch = true;
                        let phase = match phase {
                            egui::TouchPhase::Start => Phase::Start,
                            egui::TouchPhase::Move => Phase::Move,
                            egui::TouchPhase::End => Phase::End,
                            egui::TouchPhase::Cancel => Phase::Cancel,
                        };
                        events.push((id.0, phase, under(*pos)));
                    }
                }
                if !self.real_touch {
                    for e in &i.events {
                        match e {
                            egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, .. } => {
                                events.push((0, if *pressed { Phase::Start } else { Phase::End }, under(*pos)));
                            }
                            egui::Event::PointerMoved(pos) => events.push((0, Phase::Move, under(*pos))),
                            egui::Event::PointerGone => events.push((0, Phase::Cancel, None)),
                            _ => {}
                        }
                    }
                }
                (events, i.focused)
            });
            self.touches.update(&events, focused && self.online).into_iter().for_each(send);
        }
        if self.touches.holding() {
            let _ = cmd.send(Cmd::Holding);
            ctx.request_repaint();
        }

        let mut leave = false;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(super::BG)).show(ctx, |ui| {
            let p = ui.painter();
            for (slot, r) in &buttons {
                let held = self.page.is_some_and(|page| self.touches.holds((page, *slot)));
                p.rect_filled(*r, 6.0, PANEL);
                if let Some(t) = self.pictures.get(slot) {
                    let tint = if self.online { Color32::WHITE } else { Color32::from_gray(90) };
                    p.image(t.id(), r.shrink(3.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
                }
                p.rect_stroke(*r, 6.0, Stroke::new(if held { 4.0_f32 } else { 1.0 }, if held { INFO } else { LINE }), StrokeKind::Inside);
            }

            let middle = centre_rect(body).shrink(8.0);
            p.rect_filled(middle, 8.0, PANEL);
            p.rect_stroke(middle, 8.0, Stroke::new(2.0_f32, LINE), StrokeKind::Inside);
            self.centre(p, middle.shrink(12.0));

            let tabs = Rect::from_min_max(pos2(screen.left(), body.bottom()), screen.max);
            let width = tabs.width() / (PageId::ALL.len() + 2) as f32;
            let tab = |ui: &mut egui::Ui, i: usize, label: &str, on: bool| {
                let r = Rect::from_min_size(pos2(tabs.left() + i as f32 * width, tabs.top()), vec2(width, tabs.height())).shrink(3.0);
                let hit = ui.interact(r, ui.id().with(("tab", i)), Sense::click());
                ui.painter().rect_filled(r, 4.0, if on { INFO } else { PANEL });
                ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(14.0), if on { super::BG } else { TEXT });
                hit.clicked()
            };
            for (i, page) in PageId::ALL.into_iter().enumerate() {
                if tab(ui, i, page.label(), self.page == Some(page)) {
                    let _ = cmd.send(Cmd::Send(ToPc::SelectPage(page)));
                }
            }
            if tab(ui, PageId::ALL.len(), if self.auto { "AUTO ON" } else { "AUTO OFF" }, self.auto) {
                let _ = cmd.send(Cmd::Send(ToPc::SetAuto(!self.auto)));
            }
            leave = tab(ui, PageId::ALL.len() + 1, "PCs", false);
        });
        leave
    }

    fn centre(&self, p: &egui::Painter, area: Rect) {
        let banner = match (self.online, self.game) {
            (false, _) => Some(("NO PC: trying again", BAD)),
            (true, false) => Some(("WAITING FOR GAME", WARN)),
            _ => None,
        };
        let (text, colour) = banner.map_or((self.pc.as_str(), DIM), |(t, c)| (t, c));
        p.text(area.center_top(), Align2::CENTER_TOP, text, FontId::proportional(18.0), colour);

        // information keys along the bottom, the ship above them
        let n = self.tiles.len().max(1) as f32;
        let side = (area.width() / n.max(4.0)).min(area.height() * 0.36);
        let start = area.center().x - side * self.tiles.len() as f32 / 2.0;
        for (i, slot) in self.tiles.iter().enumerate() {
            let r = Rect::from_min_size(pos2(start + i as f32 * side, area.bottom() - side), vec2(side, side)).shrink(4.0);
            if let Some(t) = self.pictures.get(slot) {
                p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
        if let Some(v) = self.vitals {
            ship(p, Rect::from_min_max(pos2(area.left(), area.top() + 32.0), pos2(area.right(), area.bottom() - side - 8.0)), &v);
        }
    }
}

fn level_colour(x: f32) -> Color32 {
    match x {
        x if x <= 0.15 => BAD,
        x if x <= 0.4 => WARN,
        _ => OK,
    }
}

/// Speed, altitude and g, in the units a pilot reads them in.
fn readouts(v: &Vitals) -> String {
    let speed = v.speed.map_or("—".into(), |s| if s >= 100_000.0 { format!("{:.0} km/s", s / 1000.0) } else { format!("{s:.0} m/s") });
    let altitude = v.altitude.map_or("—".into(), |a| if a >= 1000.0 { format!("{:.1} km", a / 1000.0) } else { format!("{a:.0} m") });
    let g = v.g.map_or("—".into(), |g| format!("{g:.1}"));
    format!("SPD {speed}    ALT {altitude}    G {g}")
}

/// Shields drawn as seen in game (front at the top), with hull and fuel bars beside them.
fn ship(p: &egui::Painter, area: Rect, v: &Vitals) {
    let font = FontId::monospace(16.0);
    p.text(pos2(area.center().x, area.bottom() - 6.0), Align2::CENTER_BOTTOM, readouts(v), font.clone(), TEXT);
    let area = Rect::from_min_max(area.min, pos2(area.max.x, area.bottom() - 28.0));
    let ring = Rect::from_min_max(area.min, pos2(area.center().x, area.bottom()));
    let c = ring.center();
    let r = (ring.width().min(ring.height()) / 2.0 - 24.0).max(20.0);
    p.text(c, Align2::CENTER_CENTER, "SHIELDS", font.clone(), DIM);
    // front, back, left, right: where they sit and which way the bar lies
    for (i, at, flat) in [(0, vec2(0.0, -r), true), (1, vec2(0.0, r), true), (2, vec2(-r, 0.0), false), (3, vec2(r, 0.0), false)] {
        let Some(x) = v.shields[i] else { continue };
        let size = if flat { vec2(r, 10.0) } else { vec2(10.0, r) };
        let bar = Rect::from_center_size(c + at, size);
        p.rect_filled(bar, 3.0, level_colour(x).gamma_multiply(0.25 + 0.75 * x));
        let off = at * 0.62;
        p.text(c + off, Align2::CENTER_CENTER, format!("{:.0}", x * 100.0), font.clone(), TEXT);
    }
    for (i, label) in [(4, "TOP"), (5, "BOTTOM")] {
        if let Some(x) = v.shields[i] {
            let y = if i == 4 { ring.top() } else { ring.bottom() - 16.0 };
            p.text(pos2(ring.left(), y), Align2::LEFT_TOP, format!("{label} {:.0}", x * 100.0), font.clone(), level_colour(x));
        }
    }

    let bars = Rect::from_min_max(pos2(area.center().x + 16.0, area.top()), area.max);
    let height = (bars.height() / 3.0).min(64.0);
    for (i, (label, value)) in [("HULL", v.hull), ("H2", v.hydrogen), ("QT", v.quantum)].into_iter().enumerate() {
        let top = bars.center().y - 1.5 * height + i as f32 * height;
        let text = value.map_or(format!("{label}  —"), |x| format!("{label}  {:.0}%", x * 100.0));
        p.text(pos2(bars.left(), top), Align2::LEFT_TOP, text, font.clone(), TEXT);
        let track = Rect::from_min_size(pos2(bars.left(), top + 20.0), vec2(bars.width(), (height - 30.0).max(6.0)));
        p.rect_filled(track, 3.0, LINE);
        if let Some(x) = value {
            p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * x, track.height())), 3.0, level_colour(x));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(speed: Option<f32>, altitude: Option<f32>, g: Option<f32>) -> Vitals {
        Vitals { shields: [None; 6], hull: None, hydrogen: None, quantum: None, speed, altitude, g }
    }

    #[test]
    fn readouts_use_the_units_a_pilot_expects() {
        assert_eq!(readouts(&v(Some(213.0), Some(1200.0), Some(2.3))), "SPD 213 m/s    ALT 1.2 km    G 2.3");
        assert_eq!(readouts(&v(Some(0.0), Some(80.0), None)), "SPD 0 m/s    ALT 80 m    G —");
        assert_eq!(readouts(&v(Some(3.0e7), None, None)), "SPD 30000 km/s    ALT —    G —");
        assert_eq!(readouts(&v(None, None, None)), "SPD —    ALT —    G —");
    }
}
