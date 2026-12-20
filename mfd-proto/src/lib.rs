//! The messages between Star-Panel on the PC and the tablet app.

pub mod pairing;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Bumped whenever a message changes. `Hello` must stay the first variant of both enums with the
/// same fields, so that two different versions can still tell each other apart.
pub const VERSION: u32 = 5;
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
        assert_eq!(VERSION, 5);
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
