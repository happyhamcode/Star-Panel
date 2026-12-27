//! The MFD: buttons down the left and right edges like the real thing, the ship's levels and
//! readouts in the middle, and the pages along the bottom.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, TextureHandle};
use mfd_proto::{PageId, Pressed, Slot, ToPc, ToTablet, Vitals};

use super::touch::{bezel_rects, centre_rect, Phase, Touches};
use super::pal;
use crate::net::Cmd;

const TABS: f32 = 54.0;
/// The questions on the ASK screen: (the label on the chip, what is asked). There is no keyboard here.
const QUESTIONS: [(&str, &str); 8] = [
    ("RESPAWN", "Where can I set a respawn?"),
    ("BEST HAULER", "What is the best ship for hauling?"),
    ("BEST MINER", "What is the best ship for mining?"),
    ("BEST SALVAGE", "What is the best ship for salvage?"),
    ("QUANTANIUM", "Where do I mine Quantanium?"),
    ("TARANITE", "Where do I mine Taranite?"),
    ("QT PRICE", "What is the Quantanium price?"),
    ("MEDBED", "What is a medbed?"),
];
/// Longest wait for an answer before the screen gives up on it.
const ASK_WAIT: Duration = Duration::from_secs(45);
/// How long a button keeps saying what its press came to.
const FLASH: Duration = Duration::from_millis(1400);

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
    /// what the last press of each button came to, as the PC reported
    flash: HashMap<Slot, (Pressed, Instant)>,
    /// the ASK screen is showing instead of the ship
    ask_open: bool,
    /// the question being answered, and since when
    asking: Option<(String, Instant)>,
    /// the last answer: (question, text, worded by a model, found one)
    answer: Option<(String, String, bool, bool)>,
    /// the PC's clock when it last said (unix seconds, offset from UTC) and when that was, counted on from there
    clock: Option<(i64, i32, Instant)>,
}

/// Where the question chips go: four across, two rows, along the top of the screen.
fn chip_rects(area: Rect) -> Vec<Rect> {
    let (w, h, gap) = (area.width() / 4.0, 46.0, 6.0);
    (0..QUESTIONS.len())
        .map(|i| Rect::from_min_size(pos2(area.left() + (i % 4) as f32 * w, area.top() + (i / 4) as f32 * (h + gap)), vec2(w, h)).shrink2(vec2(3.0, 0.0)))
        .collect()
}

/// The colour and short word for what a press came to.
fn flash_style(how: Pressed) -> (Color32, String) {
    match how {
        Pressed::Game => (pal().info, "SENT TO GAME".into()),
        Pressed::Key => (pal().text, "KEY PRESSED".into()),
        Pressed::NoKey => (pal().bad, "NO KEY BOUND".into()),
        Pressed::Refused(code) => (pal().warn, format!("GAME: {}", refusal(code))),
        Pressed::Skipped => (pal().warn, "ALREADY ON".into()),
    }
}

/// The game's reason for turning an action down.
fn refusal(code: u8) -> &'static str {
    match code {
        2 => "UNKNOWN ACTION",
        3 => "OPEN THE MAP",
        4 => "TOO FAST",
        5 => "FAILED",
        6 => "CAN'T HOLD",
        7 => "FILTERED",
        _ => "SAID NO",
    }
}

fn chamfer(r: Rect, c: f32) -> Vec<Pos2> {
    vec![pos2(r.left() + c, r.top()), pos2(r.right(), r.top()), pos2(r.right(), r.bottom() - c), pos2(r.right() - c, r.bottom()), pos2(r.left(), r.bottom()), pos2(r.left(), r.top() + c)]
}

/// A cut-corner panel with a thin line round it.
fn panel(p: &egui::Painter, r: Rect, cut: f32, fill: Color32, stroke: Stroke) {
    p.add(Shape::convex_polygon(chamfer(r, cut), fill, stroke));
}

/// Short bracket marks on the four corners of a screen.
fn brackets(p: &egui::Painter, r: Rect, len: f32, stroke: Stroke) {
    for (corner, dx, dy) in [(r.left_top(), 1.0, 1.0), (r.right_top(), -1.0, 1.0), (r.left_bottom(), 1.0, -1.0), (r.right_bottom(), -1.0, -1.0)] {
        p.line_segment([corner, corner + vec2(len * dx, 0.0)], stroke);
        p.line_segment([corner, corner + vec2(0.0, len * dy)], stroke);
    }
}

impl Mfd {
    pub(super) fn connected(pc: String) -> Mfd {
        Mfd { pc, online: true, auto: true, ..Default::default() }
    }

    /// The PC is gone (it lets go of held keys itself).
    pub(super) fn lost(&mut self) {
        self.online = false;
        self.asking = None;
        self.touches = Touches::default();
    }

    pub(super) fn message(&mut self, ctx: &egui::Context, m: ToTablet) {
        match m {
            ToTablet::Page { page, bezel, tiles } => {
                (self.page, self.bezel, self.tiles) = (Some(page), bezel, tiles);
                self.pictures.clear();
                self.flash.clear();
            }
            ToTablet::Picture { page, slot, png } if Some(page) == self.page => {
                if let Ok(img) = image::load_from_memory(&png) {
                    let img = img.to_rgba8();
                    let size = [img.width() as usize, img.height() as usize];
                    let colour = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    self.pictures.insert(slot, ctx.load_texture(format!("key{}", slot.0), colour, egui::TextureOptions::LINEAR));
                }
            }
            ToTablet::Pressed { page, slot, how } if Some(page) == self.page => {
                self.flash.insert(slot, (how, Instant::now()));
                ctx.request_repaint_after(FLASH);
            }
            ToTablet::Answer { question, text, ai, ok } => {
                if self.asking.as_ref().is_some_and(|(q, _)| *q == question) {
                    self.asking = None;
                }
                // "still working on the last one" must not wipe the answer that is coming for it
                if ok || self.asking.is_none() {
                    self.answer = Some((question, text, ai, ok));
                }
            }
            ToTablet::Clock { unix, offset } => self.clock = Some((unix, offset, Instant::now())),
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
        self.flash.retain(|_, (_, at)| at.elapsed() < FLASH);
        ctx.request_repaint_after(Duration::from_millis(500)); // the clock

        let mut leave = false;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal().bg)).show(ctx, |ui| {
            let p = ui.painter();
            // a faint grid, like the glass of an MFD
            let grid = Stroke::new(1.0_f32, pal().grid);
            let mut x = screen.left();
            while x < screen.right() {
                p.line_segment([pos2(x, screen.top()), pos2(x, body.bottom())], grid);
                x += 48.0;
            }
            let mut y = screen.top();
            while y < body.bottom() {
                p.line_segment([pos2(screen.left(), y), pos2(screen.right(), y)], grid);
                y += 48.0;
            }

            let middle = centre_rect(body, self.bezel.len()).shrink(6.0);
            for (slot, r) in &buttons {
                let held = self.page.is_some_and(|page| self.touches.holds((page, *slot)));
                let said = self.flash.get(slot).map(|(how, _)| flash_style(*how));
                // the line from the button to the screen, as on a real MFD
                let (from, to) = if r.center().x < middle.center().x { (r.right(), middle.left()) } else { (middle.right(), r.left()) };
                p.line_segment([pos2(from, r.center().y), pos2(to, r.center().y)], Stroke::new(1.5_f32, if held { pal().info } else { pal().line }));
                let edge = match (&said, held) {
                    (Some((c, _)), _) => *c,
                    (None, true) => pal().info,
                    _ => pal().line,
                };
                let fill = if held { pal().held } else { pal().panel };
                panel(p, *r, 10.0, fill, Stroke::new(if held || said.is_some() { 3.0_f32 } else { 1.5_f32 }, edge));
                if let Some(t) = self.pictures.get(slot) {
                    let tint = if self.online { Color32::WHITE } else { Color32::from_gray(90) };
                    p.image(t.id(), r.shrink(5.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
                }
                if let Some((c, word)) = said {
                    // over the bottom of the picture, wide enough to read and short enough not to hide it
                    let band = Rect::from_min_max(pos2(r.left(), r.bottom() - 22.0), r.max);
                    p.rect_filled(band, 0.0, pal().bg.gamma_multiply(0.92));
                    p.text(band.center(), Align2::CENTER_CENTER, word, FontId::monospace(11.0), c);
                }
            }

            panel(p, middle, 22.0, pal().glass, Stroke::new(1.5_f32, pal().line));
            brackets(p, middle.shrink(5.0), 16.0, Stroke::new(2.0_f32, pal().info));
            self.centre(p, middle.shrink(18.0));
            if self.ask_open {
                self.ask_view(ui, middle.shrink(18.0), cmd);
            }

            let tabs = Rect::from_min_max(pos2(screen.left(), body.bottom()), screen.max);
            let width = tabs.width() / (PageId::ALL.len() + 3) as f32;
            let tab = |ui: &mut egui::Ui, i: usize, label: &str, on: bool| {
                let r = Rect::from_min_size(pos2(tabs.left() + i as f32 * width, tabs.top()), vec2(width, tabs.height())).shrink2(vec2(3.0, 5.0));
                let hit = ui.interact(r, ui.id().with(("tab", i)), Sense::click());
                panel(ui.painter(), r, 8.0, if on { pal().info } else { pal().panel }, Stroke::new(1.5_f32, if on { pal().info } else { pal().line }));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::monospace(12.5), if on { pal().bg } else { pal().text });
                hit.clicked()
            };
            for (i, page) in PageId::ALL.into_iter().enumerate() {
                if tab(ui, i, page.label(), self.page == Some(page) && !self.ask_open) {
                    self.ask_open = false;
                    let _ = cmd.send(Cmd::Send(ToPc::SelectPage(page)));
                }
            }
            if tab(ui, PageId::ALL.len(), "ASK", self.ask_open) {
                self.ask_open = !self.ask_open;
            }
            if tab(ui, PageId::ALL.len() + 1, if self.auto { "AUTO ON" } else { "AUTO OFF" }, self.auto) {
                let _ = cmd.send(Cmd::Send(ToPc::SetAuto(!self.auto)));
            }
            leave = tab(ui, PageId::ALL.len() + 2, "PCs", false);
        });
        leave
    }

    /// The ASK screen: questions to tap, and what came back.
    fn ask_view(&mut self, ui: &mut egui::Ui, area: Rect, cmd: &Sender<Cmd>) {
        if self.asking.as_ref().is_some_and(|(_, at)| at.elapsed() > ASK_WAIT) {
            let q = self.asking.take().map(|(q, _)| q).unwrap_or_default();
            self.answer = Some((q, "The PC didn't answer in time.".into(), false, false));
        }
        let top = Rect::from_min_max(pos2(area.left(), area.top() + 40.0), area.max);
        for (r, (label, question)) in chip_rects(top).into_iter().zip(QUESTIONS) {
            let hit = ui.interact(r, ui.id().with(("ask", label)), Sense::click());
            let busy = self.asking.is_some();
            let mine = self.asking.as_ref().is_some_and(|(q, _)| q == question);
            let edge = if mine { pal().info } else { pal().line };
            panel(ui.painter(), r, 8.0, if mine { pal().held } else { pal().panel }, Stroke::new(1.5_f32, edge));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, FontId::monospace(14.0), if busy && !mine { pal().dim } else { pal().text });
            if hit.clicked() && self.online && !busy {
                self.answer = None;
                self.asking = Some((question.to_string(), Instant::now()));
                let _ = cmd.send(Cmd::Send(ToPc::Ask(question.to_string())));
            }
        }
        if self.asking.is_some() {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let box_ = Rect::from_min_max(pos2(area.left(), top.top() + 2.0 * 46.0 + 18.0), area.max);
        panel(ui.painter(), box_, 14.0, pal().panel, Stroke::new(1.0_f32, pal().line));
        let inside = box_.shrink(14.0);
        let (question, body, tag, colour) = match (&self.asking, &self.answer) {
            (Some((q, _)), _) => (q.as_str(), "ASKING…".to_string(), "", pal().info),
            (None, Some((q, t, ai, ok))) => (q.as_str(), t.clone(), if !ok { "NO ANSWER" } else if *ai { "WORDED BY A MODEL FROM MELFINA'S NOTES" } else { "MELFINA'S OWN ANSWER" }, if *ok { pal().text } else { pal().warn }),
            _ => ("", "Tap a question.".to_string(), "", pal().dim),
        };
        let p = ui.painter();
        p.text(inside.left_top(), Align2::LEFT_TOP, question.to_uppercase(), FontId::monospace(12.0), pal().dim);
        let mut job = egui::text::LayoutJob::simple(body, FontId::proportional(24.0), colour, inside.width());
        job.wrap.max_rows = ((inside.height() - 52.0) / 28.0).max(1.0) as usize;
        let galley = p.layout_job(job);
        p.galley(inside.left_top() + vec2(0.0, 22.0), galley, colour);
        p.text(inside.left_bottom(), Align2::LEFT_BOTTOM, tag, FontId::monospace(12.0), if colour == pal().warn { pal().warn } else { pal().info });
    }

    /// The PC's time and date, counted on since it last said.
    fn clock_text(&self) -> (String, String) {
        match self.clock {
            Some((unix, offset, at)) => mfd_proto::clock::show(unix + at.elapsed().as_secs() as i64, offset),
            None => ("--:--:--".into(), String::new()),
        }
    }

    fn centre(&self, p: &egui::Painter, area: Rect) {
        // the header: the PC on the left, the page in the middle, how it stands on the right
        let banner = match (self.online, self.game) {
            (false, _) => Some(("NO PC: TRYING AGAIN", pal().bad)),
            (true, false) => Some(("WAITING FOR GAME", pal().warn)),
            _ => None,
        };
        p.text(area.left_top(), Align2::LEFT_TOP, self.pc.to_uppercase(), FontId::monospace(13.0), pal().dim);
        if self.ask_open {
            p.text(area.center_top() - vec2(0.0, 4.0), Align2::CENTER_TOP, "ASK", FontId::proportional(26.0), pal().info);
        } else if let Some(page) = self.page {
            p.text(area.center_top() - vec2(0.0, 4.0), Align2::CENTER_TOP, page.label(), FontId::proportional(26.0), pal().info);
        }
        let nav = self.vitals.is_some_and(|v| v.nav);
        let (state, colour) = banner.unwrap_or(if nav { ("NAV MODE", pal().info) } else { ("GAME LINKED", pal().ok) });
        p.text(area.right_top(), Align2::RIGHT_TOP, state, FontId::monospace(13.0), colour);
        let (time, date) = self.clock_text();
        p.text(area.right_top() + vec2(0.0, 16.0), Align2::RIGHT_TOP, format!("{time}  {date}"), FontId::monospace(13.0), pal().text);
        p.line_segment([pos2(area.left(), area.top() + 30.0), pos2(area.right(), area.top() + 30.0)], Stroke::new(1.0_f32, pal().line));

        if self.ask_open {
            return; // the ASK screen is drawn over the rest
        }
        // information keys along the bottom, the ship and its readouts above them
        let n = self.tiles.len().max(1) as f32;
        let side = (area.width() / n.max(4.0)).min(area.height() * if nav { 0.38 } else { 0.30 });
        let start = area.center().x - side * self.tiles.len() as f32 / 2.0;
        for (i, slot) in self.tiles.iter().enumerate() {
            let r = Rect::from_min_size(pos2(start + i as f32 * side, area.bottom() - side), vec2(side, side)).shrink(4.0);
            panel(p, r, 8.0, pal().panel, Stroke::new(1.0_f32, pal().line));
            if let Some(t) = self.pictures.get(slot) {
                p.image(t.id(), r.shrink(2.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        }
        if let Some(v) = self.vitals {
            ship(p, Rect::from_min_max(pos2(area.left(), area.top() + 38.0), pos2(area.right(), area.bottom() - side - 8.0)), &v);
        }
    }
}

/// Speed, altitude and g, in the units a pilot reads them in.
fn readouts(v: &Vitals) -> [(&'static str, String); 3] {
    let speed = v.speed.map_or("—".into(), |s| if s >= 100_000.0 { format!("{:.0} km/s", s / 1000.0) } else { format!("{s:.0} m/s") });
    let altitude = v.altitude.map_or("—".into(), |a| if a >= 1000.0 { format!("{:.1} km", a / 1000.0) } else { format!("{a:.0} m") });
    let g = v.g.map_or("—".into(), |g| format!("{g:.1} G"));
    [("SPEED", speed), ("ALTITUDE", altitude), ("G-FORCE", g)]
}

fn level_colour(x: f32) -> Color32 {
    match x {
        x if x <= 0.15 => pal().bad,
        x if x <= 0.4 => pal().warn,
        _ => pal().info,
    }
}

/// Half the width of one shield arc, in degrees: four arcs with a gap between, as on the ship screen.
const SHIELD_HALF: f32 = 38.0;

/// Points on a circle from one angle to another, in degrees clockwise from straight up.
fn arc(c: Pos2, r: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = (((to - from).abs() / 4.0).ceil() as usize).max(8);
    (0..=steps)
        .map(|i| {
            let a = (from + (to - from) * i as f32 / steps as f32).to_radians();
            c + vec2(a.sin(), -a.cos()) * r
        })
        .collect()
}

fn stroke_arc(p: &egui::Painter, c: Pos2, r: f32, from: f32, to: f32, width: f32, colour: Color32) {
    p.add(Shape::line(arc(c, r, from, to), Stroke::new(width, colour)));
}

/// The part of a shield's arc that is lit: from its middle outwards, as much as is left of it.
fn shield_span(middle: f32, level: f32) -> (f32, f32) {
    let half = SHIELD_HALF * level.clamp(0.0, 1.0);
    (middle - half, middle + half)
}

/// Where a gauge's needle points for a level: a 270 degree dial, the gap at the bottom.
fn dial_angle(level: f32) -> f32 {
    -135.0 + 270.0 * level.clamp(0.0, 1.0)
}

/// A round gauge: the level as a lit arc and a needle, the number inside, the name beneath.
fn gauge(p: &egui::Painter, c: Pos2, r: f32, label: &str, value: Option<f32>) {
    stroke_arc(p, c, r, -135.0, 135.0, 7.0, pal().line);
    for tick in 0..=4 {
        let a = dial_angle(tick as f32 / 4.0).to_radians();
        let dir = vec2(a.sin(), -a.cos());
        p.line_segment([c + dir * (r - 12.0), c + dir * (r + 5.0)], Stroke::new(1.5_f32, pal().dim));
    }
    if let Some(x) = value {
        let colour = level_colour(x);
        if x > 0.0 {
            stroke_arc(p, c, r, -135.0, dial_angle(x), 7.0, colour);
        }
        let a = dial_angle(x).to_radians();
        let dir = vec2(a.sin(), -a.cos());
        p.line_segment([c + dir * (r * 0.25), c + dir * (r - 14.0)], Stroke::new(3.0_f32, pal().text));
        p.circle_filled(c, 5.0, colour);
    }
    let text = value.map_or("—".to_string(), |x| format!("{:.0}%", x * 100.0));
    p.text(c + vec2(0.0, r * 0.52), Align2::CENTER_CENTER, text, FontId::monospace(17.0), pal().text);
    p.text(c + vec2(0.0, r + 14.0), Align2::CENTER_CENTER, label, FontId::monospace(13.0), pal().dim);
}

/// NAV mode: the quantum fuel is the big dial; the hull, the hydrogen and a line of shield levels
/// are small. (The jump time and the station are the pictures along the bottom.)
fn nav_view(p: &egui::Painter, area: Rect, v: &Vitals) {
    let left = Rect::from_min_max(area.min, pos2(area.center().x, area.bottom() - 26.0));
    let r = (left.width().min(left.height()) / 2.0 - 26.0).max(30.0);
    gauge(p, pos2(left.center().x, left.center().y - 8.0), r, "QUANTUM FUEL", v.quantum);

    let right = Rect::from_min_max(pos2(area.center().x + 16.0, area.top()), pos2(area.right(), area.bottom() - 26.0));
    let text = v.hull.map_or("HULL  —".to_string(), |x| format!("HULL  {:.0}%", x * 100.0));
    p.text(right.left_top(), Align2::LEFT_TOP, text, FontId::monospace(16.0), pal().text);
    let track = Rect::from_min_size(pos2(right.left(), right.top() + 22.0), vec2(right.width(), 14.0));
    p.rect_filled(track, 0.0, pal().line);
    if let Some(x) = v.hull {
        p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * x, track.height())), 0.0, level_colour(x));
    }
    let dial = (right.width() / 4.0).min((right.height() - 60.0) / 2.0).max(18.0);
    gauge(p, pos2(right.center().x, track.bottom() + 14.0 + dial), dial, "HYDROGEN", v.hydrogen);

    let levels: Vec<String> = ["F", "B", "L", "R"].iter().zip(v.shields).map(|(n, x)| format!("{n} {}", x.map_or("—".to_string(), |x| format!("{:.0}", x * 100.0)))).collect();
    p.text(pos2(area.center().x, area.bottom() - 6.0), Align2::CENTER_BOTTOM, format!("SHIELDS  {}", levels.join("   ")), FontId::monospace(14.0), pal().dim);
}

/// Readouts across the top; the shields as four curved arcs round the ship as on the game's own
/// screen; the hull as a bar, and the fuels as gauges.
fn ship(p: &egui::Painter, area: Rect, v: &Vitals) {
    let small = FontId::monospace(13.0);
    let cells = readouts(v);
    let cell = area.width() / 3.0;
    for (i, (label, value)) in cells.into_iter().enumerate() {
        let c = pos2(area.left() + cell * (i as f32 + 0.5), area.top());
        p.text(c, Align2::CENTER_TOP, label, small.clone(), pal().dim);
        p.text(c + vec2(0.0, 16.0), Align2::CENTER_TOP, value, FontId::proportional(30.0), pal().text);
    }
    let area = Rect::from_min_max(pos2(area.left(), area.top() + 62.0), area.max);
    if v.nav {
        nav_view(p, area, v);
        return;
    }

    let ring = Rect::from_min_max(area.min, pos2(area.center().x, area.bottom()));
    let c = ring.center();
    let r = (ring.width().min(ring.height()) / 2.0 - 30.0).max(24.0);
    // the ship, nose up
    let ship_shape = vec![c + vec2(0.0, -r * 0.42), c + vec2(r * 0.26, r * 0.34), c + vec2(0.0, r * 0.2), c + vec2(-r * 0.26, r * 0.34)];
    p.add(Shape::convex_polygon(ship_shape, pal().panel, Stroke::new(1.5_f32, pal().dim)));
    // front, right, back, left: where each arc sits (v.shields is front, back, left, right)
    for (i, middle) in [(0, 0.0), (3, 90.0), (1, 180.0), (2, 270.0)] {
        let Some(x) = v.shields[i] else { continue };
        stroke_arc(p, c, r, middle - SHIELD_HALF, middle + SHIELD_HALF, 9.0, pal().line);
        stroke_arc(p, c, r - 13.0, middle - SHIELD_HALF + 6.0, middle + SHIELD_HALF - 6.0, 1.5, pal().line);
        let (a, b) = shield_span(middle, x);
        if b > a {
            stroke_arc(p, c, r, a, b, 9.0, level_colour(x));
        }
        let at = middle.to_radians();
        p.text(c + vec2(at.sin(), -at.cos()) * (r + 17.0), Align2::CENTER_CENTER, format!("{:.0}", x * 100.0), FontId::monospace(15.0), pal().text);
    }
    for (i, label) in [(4, "TOP"), (5, "BOTTOM")] {
        if let Some(x) = v.shields[i] {
            let y = if i == 4 { ring.top() } else { ring.bottom() - 16.0 };
            p.text(pos2(ring.left(), y), Align2::LEFT_TOP, format!("{label} {:.0}", x * 100.0), small.clone(), level_colour(x));
        }
    }

    // the hull stays a bar; the two fuels are gauges
    let right = Rect::from_min_max(pos2(area.center().x + 16.0, area.top()), area.max);
    let text = v.hull.map_or("HULL  —".to_string(), |x| format!("HULL  {:.0}%", x * 100.0));
    p.text(right.left_top(), Align2::LEFT_TOP, text, FontId::monospace(16.0), pal().text);
    let track = Rect::from_min_size(pos2(right.left(), right.top() + 22.0), vec2(right.width(), 14.0));
    p.rect_filled(track, 0.0, pal().line);
    if let Some(x) = v.hull {
        p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * x, track.height())), 0.0, level_colour(x));
    }
    let dials = Rect::from_min_max(pos2(right.left(), track.bottom() + 8.0), right.max);
    let gr = (dials.width() / 4.0 - 10.0).min(dials.height() / 2.0 - 18.0).max(18.0);
    gauge(p, pos2(dials.left() + dials.width() * 0.25, dials.center().y - 6.0), gr, "HYDROGEN", v.hydrogen);
    gauge(p, pos2(dials.left() + dials.width() * 0.75, dials.center().y - 6.0), gr, "QUANTUM", v.quantum);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_chips_fit_the_screen_and_do_not_overlap() {
        let area = Rect::from_min_size(pos2(100.0, 80.0), vec2(600.0, 300.0));
        let chips = chip_rects(area);
        assert_eq!(chips.len(), QUESTIONS.len());
        for (i, a) in chips.iter().enumerate() {
            assert!(area.contains_rect(*a), "{a:?}");
            assert!(chips.iter().skip(i + 1).all(|b| !a.intersects(*b)), "{a:?} overlaps");
        }
    }

    #[test]
    fn an_answer_is_kept_and_a_busy_turn_away_does_not_replace_the_one_coming() {
        let ctx = egui::Context::default();
        let mut m = Mfd::connected("PC".into());
        m.asking = Some(("one".into(), Instant::now()));
        m.message(&ctx, ToTablet::Answer { question: "two".into(), text: "Still working".into(), ai: false, ok: false });
        assert!(m.asking.is_some() && m.answer.is_none());
        m.message(&ctx, ToTablet::Answer { question: "one".into(), text: "576 SCU".into(), ai: true, ok: true });
        assert!(m.asking.is_none());
        assert_eq!(m.answer, Some(("one".into(), "576 SCU".into(), true, true)));
    }

    #[test]
    fn the_clock_counts_on_from_what_the_pc_said_and_is_blank_before() {
        let ctx = egui::Context::default();
        let mut m = Mfd::connected("PC".into());
        assert_eq!(m.clock_text().0, "--:--:--");
        m.message(&ctx, ToTablet::Clock { unix: 1_797_948_333, offset: -5 * 3600 });
        assert_eq!(m.clock_text(), ("09:05:33".into(), "TUE 22 DEC".into()));
    }

    #[test]
    fn losing_the_pc_stops_the_wait() {
        let mut m = Mfd::connected("PC".into());
        m.asking = Some(("one".into(), Instant::now()));
        m.lost();
        assert!(m.asking.is_none());
    }


    fn v(speed: Option<f32>, altitude: Option<f32>, g: Option<f32>) -> Vitals {
        Vitals { nav: false, shields: [None; 6], hull: None, hydrogen: None, quantum: None, speed, altitude, g }
    }

    #[test]
    fn readouts_use_the_units_a_pilot_expects() {
        let show = |v: Vitals| readouts(&v).map(|(_, s)| s);
        assert_eq!(show(v(Some(213.0), Some(1200.0), Some(2.3))), ["213 m/s", "1.2 km", "2.3 G"]);
        assert_eq!(show(v(Some(0.0), Some(80.0), None)), ["0 m/s", "80 m", "—"]);
        assert_eq!(show(v(Some(3.0e7), None, None)), ["30000 km/s", "—", "—"]);
        assert_eq!(show(v(None, None, None)), ["—", "—", "—"]);
    }

    #[test]
    fn a_press_that_did_nothing_says_why_in_words_not_colour_alone() {
        for how in [Pressed::Game, Pressed::Key, Pressed::NoKey, Pressed::Refused(7), Pressed::Refused(3), Pressed::Refused(200), Pressed::Skipped] {
            let (_, word) = flash_style(how);
            assert!(word.len() > 3, "{how:?}");
        }
        assert_eq!(flash_style(Pressed::Refused(7)).1, "GAME: FILTERED");
        assert_eq!(flash_style(Pressed::Refused(3)).1, "GAME: OPEN THE MAP");
        assert_eq!(flash_style(Pressed::NoKey).1, "NO KEY BOUND");
        assert_ne!(flash_style(Pressed::NoKey).0, flash_style(Pressed::Key).0);
    }

    #[test]
    fn an_arc_stays_on_its_circle_and_runs_clockwise_from_the_top() {
        let c = pos2(100.0, 100.0);
        let pts = arc(c, 50.0, 0.0, 90.0);
        assert!(pts.len() >= 8);
        assert!(pts.iter().all(|p| ((*p - c).length() - 50.0).abs() < 0.01));
        assert!((pts[0] - pos2(100.0, 50.0)).length() < 0.01, "0 degrees is straight up");
        assert!((pts[pts.len() - 1] - pos2(150.0, 100.0)).length() < 0.01, "90 degrees is the right");
    }

    #[test]
    fn a_shield_fills_from_the_middle_of_its_arc_outwards() {
        assert_eq!(shield_span(0.0, 1.0), (-SHIELD_HALF, SHIELD_HALF));
        let (a, b) = shield_span(180.0, 0.5);
        assert!((a - (180.0 - SHIELD_HALF / 2.0)).abs() < 1e-4 && (b - (180.0 + SHIELD_HALF / 2.0)).abs() < 1e-4);
        assert_eq!(shield_span(90.0, 0.0).0, shield_span(90.0, 0.0).1, "empty is nothing");
    }

    #[test]
    fn a_dial_sweeps_270_degrees_with_the_gap_at_the_bottom() {
        assert_eq!(dial_angle(0.0), -135.0);
        assert_eq!(dial_angle(0.5), 0.0);
        assert_eq!(dial_angle(1.0), 135.0);
        assert_eq!(dial_angle(2.0), 135.0, "past full stays on the dial");
        assert_eq!(dial_angle(-1.0), -135.0);
    }

    #[test]
    fn the_cut_corner_stays_inside_its_box() {
        let r = Rect::from_min_size(pos2(10.0, 20.0), vec2(100.0, 80.0));
        assert!(chamfer(r, 10.0).iter().all(|p| r.contains(*p)));
    }
}
