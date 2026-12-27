//! The messages between Star-Panel on the PC and the tablet app.

pub mod pairing;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Bumped whenever a message changes. `Hello` must stay the first variant of both enums with the
/// same fields, so that two different versions can still tell each other apart.
/// The deck styles the PC can send as `ToTablet::Theme`, in the order the PC lists them.
pub const STYLES: [&str; 5] = ["mfd", "steel", "hud", "crt", "modern"];

pub const VERSION: u32 = 7;
pub const PORT: u16 = 7943;

/// The deck's pages, as deckbuild.rs names them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum PageId {
    Startup,
    Flight,
    Combat,
    Mining,
    Salvage,
    Turret,
    Missiles,
    OnFoot,
    Ground,
    /// the tablet's own page: actions the deck has no key for
    Systems,
}

impl PageId {
    pub const ALL: [PageId; 10] = [Self::Startup, Self::Flight, Self::Combat, Self::Mining, Self::Salvage, Self::Turret, Self::Missiles, Self::OnFoot, Self::Ground, Self::Systems];

    pub fn id(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Flight => "flight",
            Self::Combat => "combat",
            Self::Mining => "mining",
            Self::Salvage => "salvage",
            Self::Turret => "turret",
            Self::Missiles => "missiles",
            Self::OnFoot => "onfoot",
            Self::Ground => "ground",
            Self::Systems => "systems",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Startup => "STARTUP",
            Self::Flight => "FLIGHT",
            Self::Combat => "COMBAT",
            Self::Mining => "MINING",
            Self::Salvage => "SALVAGE",
            Self::Turret => "TURRET",
            Self::Missiles => "MISSILES",
            Self::OnFoot => "ON FOOT",
            Self::Ground => "GROUND",
            Self::Systems => "SYSTEMS",
        }
    }
}

/// A key's place in its page's list.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub struct Slot(pub u8);

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum ToPc {
    Hello { version: u32, device: [u8; 16], name: String, nonce: [u8; 32] },
    PairCommit([u8; 32]),
    PairReveal([u8; 32]),
    Auth([u8; 32]),
    SelectPage(PageId),
    KeyDown { page: PageId, slot: Slot },
    KeyUp { page: PageId, slot: Slot },
    SetAuto(bool),
    Ping,
    /// another PC's dashboard: send the game's data as `ToTablet::Feed`
    WantFeed,
    /// a question for the ASK screen (answered with `ToTablet::Answer`)
    Ask(String),
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum ToTablet {
    /// `proof` is there when the PC knows this tablet.
    Hello { version: u32, pc: String, nonce: [u8; 32], proof: Option<[u8; 32]> },
    PairKey([u8; 32]),
    PairResult(bool),
    AuthResult(bool),
    Page { page: PageId, bezel: Vec<Slot>, tiles: Vec<Slot> },
    Picture { page: PageId, slot: Slot, png: Vec<u8> },
    Vitals(Option<Vitals>),
    Status { game: bool, auto: bool },
    /// JSON `{"live": …, "snap": …}`: the game's telemetry and this PC's monitor snapshot, for a
    /// dashboard on another PC (sent only to a signed-in device that sent `WantFeed`)
    Feed(Vec<u8>),
    /// what became of a button press, so the screen can say why one did nothing
    Pressed { page: PageId, slot: Slot, how: Pressed },
    /// the answer to an `Ask`; `ok` false: `text` says why there is none; `ai` true: a model worded it
    Answer { question: String, text: String, ai: bool, ok: bool },
    /// the PC's wall clock: unix seconds and its offset from UTC in seconds (the tablet counts on from here)
    Clock { unix: i64, offset: i32 },
    /// the PC's deck style ("mfd", "steel", "hud", "crt", "modern"): the screen takes its colours from it
    Theme(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Pressed {
    /// the game did it by itself
    Game,
    /// the PC pressed the key bound to it
    Key,
    /// the game said no (its status code) and there is no key bound
    Refused(u8),
    /// the game wasn't asked or didn't answer, and no key is bound
    NoKey,
    /// held back on purpose (the ship is already on)
    Skipped,
}

/// Levels from 0 to 1; shields in the order front, back, left, right, top, bottom.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Vitals {
    /// the ship is in NAV mode: the screen shows the jump and the quantum fuel
    pub nav: bool,
    pub shields: [Option<f32>; 6],
    pub hull: Option<f32>,
    pub hydrogen: Option<f32>,
    pub quantum: Option<f32>,
    /// metres per second, metres above the ground (radar) or sea level, and g
    pub speed: Option<f32>,
    pub altitude: Option<f32>,
    pub g: Option<f32>,
}

pub type DecodeError = postcard::Error;

pub fn encode<T: Serialize>(m: &T) -> Vec<u8> {
    // none of the messages has a type postcard can't write
    postcard::to_stdvec(m).expect("message encodes")
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DecodeError> {
    postcard::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_moved_with_the_wire_format() {
        assert_eq!(VERSION, 7);
    }

    #[test]
    fn every_message_round_trips() {
        let up = [
            ToPc::Hello { version: VERSION, device: [7; 16], name: "Tab".into(), nonce: [6; 32] },
            ToPc::PairCommit([1; 32]),
            ToPc::PairReveal([2; 32]),
            ToPc::Auth([3; 32]),
            ToPc::SelectPage(PageId::Ground),
            ToPc::KeyDown { page: PageId::Flight, slot: Slot(3) },
            ToPc::KeyUp { page: PageId::Flight, slot: Slot(3) },
            ToPc::SetAuto(false),
            ToPc::Ping,
        ];
        for m in up {
            assert_eq!(decode::<ToPc>(&encode(&m)).unwrap(), m);
        }
        let down = [
            ToTablet::Hello { version: VERSION, pc: "rig".into(), nonce: [4; 32], proof: Some([8; 32]) },
            ToTablet::PairKey([5; 32]),
            ToTablet::PairResult(true),
            ToTablet::AuthResult(false),
            ToTablet::Page { page: PageId::Combat, bezel: vec![Slot(1)], tiles: vec![Slot(2)] },
            ToTablet::Picture { page: PageId::Combat, slot: Slot(1), png: vec![0x89, 1, 2] },
            ToTablet::Vitals(Some(Vitals { nav: false, shields: [Some(0.5), None, None, None, None, None], hull: Some(1.0), hydrogen: None, quantum: Some(0.1), speed: Some(12.0), altitude: None, g: Some(1.5) })),
            ToTablet::Status { game: true, auto: false },
        ];
        for m in down {
            assert_eq!(decode::<ToTablet>(&encode(&m)).unwrap(), m);
        }
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(decode::<ToPc>(&[0xff; 40]).is_err());
        assert!(decode::<ToTablet>(&[]).is_err());
    }

    #[test]
    fn page_ids_match_the_decks_names() {
        let ids: Vec<_> = PageId::ALL.iter().map(|p| p.id()).collect();
        assert_eq!(ids, ["startup", "flight", "combat", "mining", "salvage", "turret", "missiles", "onfoot", "ground", "systems"]);
        assert_eq!(PageId::from_id("onfoot"), Some(PageId::OnFoot));
        assert_eq!(PageId::from_id("nope"), None);
    }
}

/// Wall-clock arithmetic for the clock on the screen (no time zone database: the PC sends its offset).
pub mod clock {
    /// Days since 1970-01-01 of a civil date.
    pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
    }

    /// The civil date of a day count since 1970-01-01.
    pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (yoe + era * 400 + i64::from(m <= 2), m, d)
    }

    /// "14:05:33" and "TUE 22 DEC" for a unix time and the offset east of UTC.
    pub fn show(unix: i64, offset: i32) -> (String, String) {
        let t = unix + i64::from(offset);
        let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
        let (_, m, d) = civil_from_days(days);
        let weekday = ["THU", "FRI", "SAT", "SUN", "MON", "TUE", "WED"][days.rem_euclid(7) as usize];
        let month = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"][(m - 1) as usize];
        (format!("{:02}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60), format!("{weekday} {d} {month}"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_clock_reads_right_in_utc_and_with_an_offset() {
            assert_eq!(show(1_797_948_333, 0), ("14:05:33".into(), "TUE 22 DEC".into()));
            // five hours behind UTC: still the same day; ten hours ahead: the next one
            assert_eq!(show(1_797_948_333, -5 * 3600), ("09:05:33".into(), "TUE 22 DEC".into()));
            assert_eq!(show(1_797_948_333, 10 * 3600), ("00:05:33".into(), "WED 23 DEC".into()));
            // the start of a month and a leap day
            assert_eq!(show(1_803_859_207, 0), ("00:00:07".into(), "MON 1 MAR".into()));
            assert_eq!(show(1_709_164_800, 0), ("00:00:00".into(), "THU 29 FEB".into()));
            assert_eq!(show(0, 0), ("00:00:00".into(), "THU 1 JAN".into()));
        }

        #[test]
        fn civil_dates_and_day_counts_round_trip() {
            for z in (-800_000..800_000).step_by(997) {
                let (y, m, d) = civil_from_days(z);
                assert_eq!(days_from_civil(y, m, d), z);
            }
        }
    }
}
