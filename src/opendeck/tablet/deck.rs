//! A deck with no hardware: one page of deck keys, drawn and pressed by the OpenDeck plugin's own
//! code (the parent module), for the tablet to show.

use std::collections::HashMap;
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

use mfd_proto::Pressed;
use mfd_proto::{PageId, Slot, ToTablet, Vitals};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

use super::super::*;
use crate::autoprofile::{Decider, Rule};
use crate::gameactions::{Outcome, Tap};
use std::sync::Arc;

/// The key presser, as the plugin makes it. `None`: open the real virtual keyboard on first use.
pub(super) fn input(keyboard: Option<Box<dyn KeySink>>, bindings: Bindings) -> Input {
    Input { keyboard, bindings, held: HashMap::new(), taps: Default::default(), tap_down: None, tap_next: None, hold_until: HashMap::new(), powered: None, voice: Default::default(), voice_state: Value::Null, actions: crate::actions::GameActions::idle(), charging: HashMap::new() }
}

/// The tablet's own page: thirteen buttons and two readouts. Nothing here ends a flight (no eject,
/// emergency exit or self-destruct), and every button is a single press.
const SYSTEMS: [(&str, &str); 15] = [
    ("ship", "portlock"), ("ship", "portunlock"), ("ship", "dooropen"), ("ship", "doorclose"), ("ship", "doorlockall"),
    ("ship", "doorunlockall"), ("ship", "turret1"), ("ship", "turret2"), ("ship", "turret3"), ("ship", "advhud"),
    ("ship", "qdengage"), ("ship", "scanfire"), ("ship", "loadarea"), ("status", "hydrogen"), ("connection", "link"),
];

/// No key for it, and the game won't do it either (fields passed apart: the drawing borrows the rest).
fn unbound(input: &mut Input, tap: Option<&dyn Tap>, game_action: &str) -> bool {
    input.bindings.keyboard(game_action).is_none() && !tap.is_some_and(|t| t.offers(game_action))
}

/// The row of indicators along the bottom of every page: the ship's own warning lights, in place of
/// the fuel tiles the pages used to end with (the fuels are gauges on the screen already).
const INDICATORS: [(&str, &str); 4] = [("status", "prox"), ("status", "radr"), ("status", "hit"), ("status", "misl")];

/// ...and in NAV mode what a pilot on a quantum run wants: the jump (time left, destination,
/// distance), the quantum fuel, and where you are (the station).
const NAV_INDICATORS: [(&str, &str); 3] = [("quantum", ""), ("status", "quantum"), ("location", "")];

/// A page's keys as (action, which), by slot: its buttons, then the indicators for the mode.
fn keys_of(page: PageId, nav: bool) -> Vec<(String, String)> {
    let own: Vec<(String, String)> = if page == PageId::Systems {
        SYSTEMS.iter().map(|(a, w)| resolve(a, w)).collect()
    } else {
        crate::deckbuild::page_keys(page.id()).into_iter().map(|(a, w)| resolve(a, w)).collect()
    };
    let buttons = own.into_iter().filter(|(a, _)| matches!(a.as_str(), "power" | "ship" | "foot"));
    let tiles: &[(&str, &str)] = if nav { &NAV_INDICATORS } else { &INDICATORS };
    buttons.chain(tiles.iter().map(|(a, w)| resolve(a, w))).collect()
}

/// The slots that are buttons (they press a key) and the ones that only show something.
pub(super) fn split(page: PageId, nav: bool) -> (Vec<Slot>, Vec<Slot>) {
    let (mut bezel, mut tiles) = (Vec::new(), Vec::new());
    for (i, (action, _)) in keys_of(page, nav).iter().enumerate() {
        let side = if matches!(action.as_str(), "power" | "ship" | "foot") { &mut bezel } else { &mut tiles };
        side.push(Slot(i as u8));
    }
    (bezel, tiles)
}

pub(super) struct VirtualDeck {
    input: Input,
    /// the game's own action call, when it is on
    tap: Option<Arc<dyn Tap>>,
    icons: Icons,
    insights: crate::smart::Insights,
    session: crate::session::Session,
    rules: Vec<Rule>,
    decider: Decider,
    auto: bool,
    page: PageId,
    start: Instant,
    // what the tablet has, so only changes are sent
    sent_page: Option<(PageId, bool)>,
    /// the ship is in NAV mode (read from the telemetry each tick)
    nav: bool,
    sent_keys: HashMap<Slot, u64>,
    sent_vitals: Option<Option<Vitals>>,
    sent_status: Option<(bool, bool)>,
    sent_theme: Option<String>,
    /// the deck style to draw in (the PC's setting; a test swaps it)
    style: fn() -> String,
    /// what became of the presses since the last tick, to tell the tablet
    pressed: Vec<ToTablet>,
}

impl VirtualDeck {
    pub(super) fn new(input: Input, tap: Option<Arc<dyn Tap>>) -> Self {
        VirtualDeck {
            input,
            tap,
            icons: Icons::new(),
            insights: Default::default(),
            session: crate::session::Session::new(false),
            rules: crate::deckbuild::auto_rules(),
            decider: Default::default(),
            auto: true,
            page: PageId::Startup,
            start: Instant::now(),
            sent_page: None,
            nav: false,
            sent_keys: HashMap::new(),
            sent_vitals: None,
            sent_status: None,
            sent_theme: None,
            style: crate::deckstyle::current,
            pressed: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn page(&self) -> PageId {
        self.page
    }

    fn show(&mut self, page: PageId) {
        if page != self.page {
            self.input.release_all(); // the button under a finger is about to become another one
            self.page = page;
        }
    }

    /// A page picked on the tablet: it stays until the character's situation changes.
    pub(super) fn select(&mut self, page: PageId) {
        self.show(page);
        self.decider.manual();
    }

    pub(super) fn set_auto(&mut self, on: bool) {
        self.auto = on;
        if on {
            self.decider.unsettle();
        }
    }

    /// No key for it, and the game won't do it either.
    #[cfg(test)]
    fn unbound(&mut self, game_action: &str) -> bool {
        unbound(&mut self.input, self.tap.as_deref(), game_action)
    }

    pub(super) fn release_all(&mut self) {
        self.input.release_all();
    }

    pub(super) fn key_down(&mut self, page: PageId, slot: Slot) {
        if page != self.page {
            return; // pressed on a page that has gone: never press what took its place
        }
        let Some((action, which)) = keys_of(page, self.nav).into_iter().nth(slot.0 as usize) else { return };
        let game_action = match action.as_str() {
            "power" => power_key(&which).2,
            "ship" | "foot" => func(&action, &which).2,
            _ => return,
        };
        // as the deck's Flight ready key: ship power is one key, so only press it on a dark ship
        if action == "ship" && which == "flightready" && ready_press(self.input.powered) != Ready::Press {
            self.said(page, slot, game_action, Pressed::Skipped);
            return;
        }
        // the game's own call first: it needs no binding and nothing is held, so nothing is pressed
        let asked = self.tap.as_ref().map(|t| t.tap(game_action));
        if asked == Some(Outcome::Sent) {
            self.said(page, slot, game_action, Pressed::Game);
            if let Some(line) = press_line(game_action) {
                crate::alerts::reload_voice_settings();
                crate::alerts::say(line);
            }
            return;
        }
        let Some(codes) = self.input.bindings.combo(game_action) else {
            let how = match asked {
                Some(Outcome::Refused(c)) => Pressed::Refused(c.clamp(0, 255) as u8),
                _ => Pressed::NoKey,
            };
            self.said(page, slot, game_action, how);
            return;
        };
        if self.input.down(&ctx(page, slot), codes) {
            self.said(page, slot, game_action, Pressed::Key);
            if let Some(line) = press_line(game_action) {
                crate::alerts::reload_voice_settings();
                crate::alerts::say(line);
            }
        }
    }

    /// Tell the tablet (and the console) what a press came to.
    fn said(&mut self, page: PageId, slot: Slot, game_action: &str, how: Pressed) {
        eprintln!("star-panel: tablet {game_action}: {how:?}");
        self.pressed.push(ToTablet::Pressed { page, slot, how });
    }

    pub(super) fn key_up(&mut self, page: PageId, slot: Slot) {
        self.input.up(&ctx(page, slot));
    }

    /// Move on: follow the game, and return what the tablet doesn't have yet.
    pub(super) fn tick(&mut self, live: &Value, snap: &Value, now: Instant) -> Vec<ToTablet> {
        self.input.powered = ship_powered(live);
        if let Some(log) = snap["log"].as_str() {
            self.input.bindings.follow(std::path::Path::new(log));
        }
        self.input.expire();
        self.insights.update(live);
        self.session.update(live, &self.insights);
        self.session.awards(snap);
        self.session.summary = None;
        self.session.notices.clear();

        let situation = crate::autoprofile::situation_with(live, &self.insights);
        if let Some(page) = self.decider.decide_with_idle(&self.rules, &situation, !self.auto, now, "").and_then(|p| PageId::from_id(&p)) {
            self.show(page);
        }

        self.nav = on_foot_free_nav(live);
        let mut out = std::mem::take(&mut self.pressed);
        let (bezel, tiles) = split(self.page, self.nav);
        if self.sent_page != Some((self.page, self.nav)) {
            self.sent_page = Some((self.page, self.nav));
            self.sent_keys.clear();
            out.push(ToTablet::Page { page: self.page, bezel: bezel.clone(), tiles: tiles.clone() });
        }

        let flash_on = (now.saturating_duration_since(self.start).as_millis() / 500).is_multiple_of(2);
        let state = State { live, snap, flash_on, ins: &self.insights, sess: &self.session };
        let style = (self.style)();
        if self.sent_theme.as_ref() != Some(&style) {
            self.sent_theme = Some(style.clone());
            out.push(ToTablet::Theme(style.clone()));
        }
        self.icons.style = style;
        for (i, (action, which)) in keys_of(self.page, self.nav).into_iter().enumerate() {
            let slot = Slot(i as u8);
            let img = match action.as_str() {
                "power" => {
                    let unbound = unbound(&mut self.input, self.tap.as_deref(), power_key(&which).2);
                    power(&mut self.icons, &which, unbound, &state)
                }
                "ship" | "foot" => {
                    let unbound = unbound(&mut self.input, self.tap.as_deref(), func(&action, &which).2);
                    func_key(&mut self.icons, &action, &which, unbound, &state)
                }
                _ => self.icons.face(&info_face(&action, &which, false, &state)),
            };
            let hash = fnv(img.as_raw());
            if self.sent_keys.insert(slot, hash) != Some(hash) {
                out.push(ToTablet::Picture { page: self.page, slot, png: png(&img) });
            }
        }

        let vitals = vitals(&state);
        if self.sent_vitals != Some(vitals) {
            self.sent_vitals = Some(vitals);
            out.push(ToTablet::Vitals(vitals));
        }
        let status = (live["connected"].as_bool() == Some(true), self.auto);
        if self.sent_status != Some(status) {
            self.sent_status = Some(status);
            out.push(ToTablet::Status { game: status.0, auto: status.1 });
        }
        out
    }
}

fn ctx(page: PageId, slot: Slot) -> String {
    format!("{}:{}", page.id(), slot.0)
}

fn png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

/// The ship's levels, while you're in one.
/// The ship is in NAV master mode (false on foot or with no ship).
fn on_foot_free_nav(live: &Value) -> bool {
    live.pointer("/sections/vehicle/data/state/master_mode/mode").and_then(Value::as_i64) == Some(1)
}

fn vitals(st: &State) -> Option<Vitals> {
    if on_foot(st) {
        return None;
    }
    let v = &st.section("vehicle")?["state"];
    let level = |p: &str| v.pointer(p).and_then(Value::as_f64).map(|x| x.clamp(0.0, 1.0) as f32);
    let ins = |p: &str| v.pointer(&format!("/flight/instruments/{p}")).and_then(Value::as_f64);
    // above the ground when the radar reads, else above sea level
    let altitude = ins("radar_altitude").filter(|r| *r > 0.0).or_else(|| ins("altitude")).map(|x| x.round() as f32);
    let mut shields = [None; 6];
    for (out, name) in shields.iter_mut().zip(crate::shields::NAMES) {
        *out = crate::shields::level(v, name).map(|x| x as f32);
    }
    let nav = i(v, "/master_mode/mode") == 1;
    Some(Vitals { nav, shields, hull: level("/health"), hydrogen: level("/flight/instruments/hydrogen_fuel"), quantum: level("/flight/instruments/quantum_fuel"), speed: ins("speed").map(|x| x.round() as f32), altitude, g: ins("g_meter/current").map(|x| ((x * 10.0).round() / 10.0) as f32) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Record(Arc<Mutex<Vec<String>>>);
    impl KeySink for Record {
        fn press(&mut self, c: &[u16]) {
            self.0.lock().unwrap().push(format!("press {c:?}"));
        }
        fn release(&mut self, c: &[u16]) {
            self.0.lock().unwrap().push(format!("release {c:?}"));
        }
    }

    fn deck() -> (VirtualDeck, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        (VirtualDeck::new(input(Some(Box::new(Record(log.clone()))), Bindings::new(None)), None), log)
    }

    struct FakeTap(Outcome, Mutex<Vec<String>>);
    impl Tap for FakeTap {
        fn offers(&self, _: &str) -> bool {
            self.0 == Outcome::Sent
        }

        fn tap(&self, action: &str) -> Outcome {
            self.1.lock().unwrap().push(action.to_string());
            self.0
        }
    }

    fn deck_with(answer: Outcome) -> (VirtualDeck, Arc<Mutex<Vec<String>>>, Arc<FakeTap>) {
        let (log, tap) = (Arc::new(Mutex::new(Vec::new())), Arc::new(FakeTap(answer, Mutex::new(Vec::new()))));
        let d = VirtualDeck::new(input(Some(Box::new(Record(log.clone()))), Bindings::new(None)), Some(tap.clone()));
        (d, log, tap)
    }

    fn count(log: &Arc<Mutex<Vec<String>>>, what: &str) -> usize {
        log.lock().unwrap().iter().filter(|l| l.starts_with(what)).count()
    }

    fn snap() -> Value {
        json!({ "pid": 1 })
    }

    const GEAR: Slot = Slot(0); // first control on Flight
    const FLIGHT_READY: Slot = Slot(1); // second control on Startup

    #[test]
    fn every_page_splits_cleanly() {
        for page in PageId::ALL {
            let (bezel, tiles) = split(page, false);
            assert!(!bezel.is_empty() && bezel.len() <= 13, "{page:?}: {} buttons", bezel.len());
            assert!(!tiles.is_empty(), "{page:?}");
            assert_eq!(bezel.len() + tiles.len(), keys_of(page, false).len(), "{page:?}");
        }
    }

    #[test]
    fn key_down_then_up_presses_and_releases_once() {
        let (mut d, log) = deck();
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        d.key_up(PageId::Flight, GEAR);
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[0].replace("press", "release"), log[1]);
    }

    #[test]
    fn a_tap_the_game_accepts_presses_no_key() {
        let (mut d, log, tap) = deck_with(Outcome::Sent);
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        d.key_up(PageId::Flight, GEAR);
        assert_eq!(*tap.1.lock().unwrap(), ["v_toggle_landing_system"]);
        assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
    }

    /// What the PC told the tablet about the last press.
    fn pressed(d: &mut VirtualDeck) -> Vec<Pressed> {
        d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now()).into_iter().filter_map(|m| if let ToTablet::Pressed { how, .. } = m { Some(how) } else { None }).collect()
    }

    fn nav_live(on: bool) -> Value {
        let mut live = crate::telemetry::sample_50(false);
        live["sections"]["vehicle"]["data"]["state"]["master_mode"] = json!({ "mode": if on { 1 } else { 2 }, "spooled": true });
        live
    }

    fn tiles_of(page: PageId, nav: bool) -> Vec<(String, String)> {
        let keys = keys_of(page, nav);
        split(page, nav).1.iter().map(|s| keys[s.0 as usize].clone()).collect()
    }

    #[test]
    fn the_bottom_row_is_prox_radar_hit_and_missile_and_never_the_fuels_again() {
        let want: Vec<(String, String)> = ["prox", "radr", "hit", "misl"].iter().map(|w| ("warning".to_string(), w.to_string())).collect();
        for page in PageId::ALL {
            assert_eq!(tiles_of(page, false), want, "{page:?}");
        }
    }

    #[test]
    fn in_nav_mode_the_bottom_row_is_the_jump_the_quantum_fuel_and_where_you_are() {
        let want: Vec<(String, String)> = [("quantum", ""), ("fuel", "quantum"), ("location", "")].iter().map(|(a, w)| (a.to_string(), w.to_string())).collect();
        for page in PageId::ALL {
            assert_eq!(tiles_of(page, true), want, "{page:?}");
            // the buttons don't move: slot numbers in front of the indicators are the same in both modes
            let buttons = split(page, true).0;
            assert_eq!(buttons, split(page, false).0, "{page:?}");
        }
    }

    #[test]
    fn nav_mode_is_read_from_the_ships_master_mode() {
        assert!(vitals_of(&nav_live(true)).nav);
        assert!(!vitals_of(&nav_live(false)).nav);
    }

    #[test]
    fn the_tablet_gets_a_new_page_when_nav_mode_comes_and_goes() {
        let (mut d, _) = deck();
        d.set_auto(false);
        let tiles = |m: Vec<ToTablet>| m.into_iter().find_map(|m| if let ToTablet::Page { tiles, .. } = m { Some(tiles.len()) } else { None });
        assert_eq!(tiles(d.tick(&nav_live(false), &snap(), Instant::now())), Some(4));
        assert_eq!(tiles(d.tick(&nav_live(false), &snap(), Instant::now())), None, "nothing changed");
        assert_eq!(tiles(d.tick(&nav_live(true), &snap(), Instant::now())), Some(3));
        assert_eq!(tiles(d.tick(&nav_live(false), &snap(), Instant::now())), Some(4));
    }

    #[test]
    fn the_styles_the_tablet_knows_are_the_decks_styles() {
        let decks: Vec<&str> = crate::deckstyle::STYLES.iter().map(|(id, _)| *id).collect();
        assert_eq!(decks, mfd_proto::STYLES);
    }

    #[test]
    fn the_tablet_draws_in_the_decks_style_and_is_told_when_it_changes() {
        let (mut d, _) = deck();
        d.set_auto(false); // the page stays put
        d.style = || "crt".into();
        let first = d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now());
        assert_eq!(first.iter().filter(|m| **m == ToTablet::Theme("crt".into())).count(), 1);
        let pictures = |m: &[ToTablet]| m.iter().filter(|m| matches!(m, ToTablet::Picture { .. })).count();
        assert!(pictures(&first) > 0);
        let again = d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now());
        assert!(!again.iter().any(|m| matches!(m, ToTablet::Theme(_))), "said once");
        // another style: told again, and every picture is drawn afresh in it
        d.style = || "steel".into();
        let changed = d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now());
        assert!(changed.contains(&ToTablet::Theme("steel".into())));
        assert_eq!(pictures(&changed), pictures(&first), "{} vs {}", pictures(&changed), pictures(&first));
    }

    #[test]
    fn every_press_tells_the_tablet_what_happened() {
        let (mut d, _, _) = deck_with(Outcome::Sent);
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        assert_eq!(pressed(&mut d), [Pressed::Game]);
        assert_eq!(pressed(&mut d), [], "said once");

        let (mut d, _, _) = deck_with(Outcome::Unavailable);
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        assert_eq!(pressed(&mut d), [Pressed::Key]);

        // the game says no and no key is bound for it: the tablet is told why nothing happened
        let (mut d, _, _) = deck_with(Outcome::Refused(7));
        d.input.bindings.unbind("v_toggle_landing_system");
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        assert_eq!(pressed(&mut d), [Pressed::Refused(7)]);

        let (mut d, _, _) = deck_with(Outcome::Unavailable);
        d.input.bindings.unbind("v_toggle_landing_system");
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        assert_eq!(pressed(&mut d), [Pressed::NoKey]);
    }

    #[test]
    fn a_tap_the_game_refuses_falls_back_to_the_key() {
        let (mut d, log, tap) = deck_with(Outcome::Unavailable);
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        d.key_up(PageId::Flight, GEAR);
        assert_eq!(tap.1.lock().unwrap().len(), 1);
        assert_eq!((count(&log, "press"), count(&log, "release")), (1, 1));
    }

    #[test]
    fn a_press_for_another_page_never_reaches_the_game() {
        let (mut d, _, tap) = deck_with(Outcome::Sent);
        d.select(PageId::Combat);
        d.key_down(PageId::Flight, GEAR);
        assert!(tap.1.lock().unwrap().is_empty());
    }

    /// What the game would end a flight with, or that has no business on a touch screen.
    const NEVER: [&str; 4] = ["v_eject", "v_emergency_exit", "v_self_destruct", "v_exit_seat"];

    #[test]
    fn no_page_has_an_action_that_ends_a_flight() {
        for page in PageId::ALL {
            for (action, which) in keys_of(page, false) {
                if matches!(action.as_str(), "ship" | "foot") {
                    let game = func(&action, &which).2;
                    assert!(!NEVER.contains(&game), "{page:?}: {game}");
                }
            }
        }
    }

    #[test]
    fn every_systems_button_is_defined_and_sends_its_own_action() {
        let mut seen = std::collections::HashSet::new();
        for (action, which) in SYSTEMS.iter().take(13) {
            assert_eq!(*action, "ship");
            let f = SHIP_FUNCS.iter().find(|f| f.0 == *which).unwrap_or_else(|| panic!("{which} is not defined"));
            assert!(seen.insert(f.2), "two buttons send {}", f.2);
        }
    }

    #[test]
    fn the_art_exemption_is_exactly_the_systems_page() {
        let page: Vec<&str> = SYSTEMS.iter().take(13).map(|(_, w)| *w).collect();
        assert_eq!(page, TABLET_ONLY);
    }

    fn vitals_of(live: &Value) -> Vitals {
        let (mut d, _) = deck();
        let sent = d.tick(live, &snap(), Instant::now());
        sent.iter().find_map(|m| if let ToTablet::Vitals(Some(v)) = m { Some(*v) } else { None }).expect("vitals")
    }

    #[test]
    fn vitals_carry_speed_altitude_and_g_rounded() {
        let mut live = crate::telemetry::sample_50(false);
        let i = &mut live["sections"]["vehicle"]["data"]["state"]["flight"]["instruments"];
        *i = json!({ "speed": 212.6, "radar_altitude": 1200.4, "altitude": 99999.0, "g_meter": { "current": 2.34, "max": 4.0 }, "hydrogen_fuel": 0.9 });
        let v = vitals_of(&live);
        assert_eq!((v.speed, v.altitude, v.g), (Some(213.0), Some(1200.0), Some(2.3)));
    }

    #[test]
    fn altitude_falls_back_to_sea_level_when_there_is_no_radar_reading() {
        let mut live = crate::telemetry::sample_50(false);
        let i = &mut live["sections"]["vehicle"]["data"]["state"]["flight"]["instruments"];
        *i = json!({ "speed": 0.0, "radar_altitude": 0.0, "altitude": 5300.0 });
        let v = vitals_of(&live);
        assert_eq!((v.altitude, v.g), (Some(5300.0), None));
    }

    #[test]
    fn a_systems_button_sends_its_action_to_the_game() {
        let (mut d, log, tap) = deck_with(Outcome::Sent);
        d.select(PageId::Systems);
        d.key_down(PageId::Systems, Slot(6));
        d.key_up(PageId::Systems, Slot(6));
        assert_eq!(*tap.1.lock().unwrap(), ["v_enter_remote_turret_1"]);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn the_systems_page_draws_a_picture_for_every_key() {
        let (mut d, _) = deck();
        d.set_auto(false);
        d.select(PageId::Systems);
        let sent = d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now());
        assert!(matches!(sent[0], ToTablet::Page { page: PageId::Systems, .. }));
        assert_eq!(sent.iter().filter(|m| matches!(m, ToTablet::Picture { .. })).count(), 17, "13 buttons and 4 indicators");
    }

    #[test]
    fn a_key_with_no_binding_is_not_unbound_when_the_game_offers_it() {
        let (mut d, _) = deck();
        assert!(d.unbound("v_enter_remote_turret_1"), "no key, no game call");
        let (mut d, _, _) = deck_with(Outcome::Sent);
        assert!(!d.unbound("v_enter_remote_turret_1"), "the game does it");
    }

    #[test]
    fn a_press_for_another_page_is_ignored() {
        let (mut d, log) = deck();
        d.select(PageId::Combat);
        d.key_down(PageId::Flight, GEAR);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn page_change_releases_a_held_key() {
        let (mut d, log) = deck();
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, GEAR);
        d.select(PageId::Combat);
        assert_eq!((count(&log, "press"), count(&log, "release")), (1, 1));
    }

    #[test]
    fn flight_ready_not_pressed_when_powered_or_unknown() {
        let (mut d, log) = deck();
        d.key_down(PageId::Startup, FLIGHT_READY); // no telemetry yet: unknown
        d.tick(&crate::telemetry::sample_50(false), &snap(), Instant::now()); // powerplants on
        d.select(PageId::Startup);
        d.key_down(PageId::Startup, FLIGHT_READY);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_tile_or_a_bad_slot_presses_nothing() {
        let (mut d, log) = deck();
        d.select(PageId::Flight);
        d.key_down(PageId::Flight, Slot(200));
        d.key_down(PageId::Flight, split(PageId::Flight, false).1[0]);
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn tick_sends_only_changes() {
        let (mut d, _) = deck();
        d.set_auto(false);
        let (live, now) = (crate::telemetry::sample_50(false), Instant::now());
        let first = d.tick(&live, &snap(), now);
        let pictures = |m: &[ToTablet]| m.iter().filter(|m| matches!(m, ToTablet::Picture { .. })).count();
        let (bezel, tiles) = split(PageId::Startup, false);
        assert!(matches!(first[0], ToTablet::Page { page: PageId::Startup, .. }));
        assert_eq!(pictures(&first), bezel.len() + tiles.len());
        assert!(first.iter().any(|m| matches!(m, ToTablet::Vitals(Some(v)) if v.shields[0].is_some())));
        assert_eq!(d.tick(&live, &snap(), now), Vec::new());
    }

    #[test]
    fn auto_follows_the_game_and_a_picked_page_holds() {
        let (mut d, _) = deck();
        let (live, t) = (crate::telemetry::sample_50(false), Instant::now());
        d.tick(&live, &snap(), t);
        let switched = d.tick(&live, &snap(), t + Duration::from_secs(2));
        assert!(switched.iter().any(|m| matches!(m, ToTablet::Page { page, .. } if *page != PageId::Startup)), "no switch");
        d.select(PageId::Ground);
        d.tick(&live, &snap(), t + Duration::from_secs(3));
        d.tick(&live, &snap(), t + Duration::from_secs(5));
        assert_eq!(d.page(), PageId::Ground);
    }

    #[test]
    fn no_vitals_without_a_ship() {
        let (mut d, _) = deck();
        let sent = d.tick(&json!({ "sections": {} }), &snap(), Instant::now());
        assert!(sent.iter().any(|m| matches!(m, ToTablet::Vitals(None))));
    }
}
