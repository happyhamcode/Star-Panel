//! The tablet MFD: a deck without a deck. A child of the OpenDeck plugin, so that it draws and
//! presses with the very same code.

mod deck;
mod server;
mod store;

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::gameactions::{Outcome, Tap};
use crate::keys::KeySink;
use crate::telemetry;
pub use server::Handle;

pub struct Options {
    pub port: u16,
    /// canned game data, and key presses printed instead of sent
    pub demo: bool,
    /// the game's own action call (None: key presses only)
    pub tap: Option<Arc<dyn Tap>>,
}

/// `--demo`: say which action would be asked of the game, then press the key as when the game says no
/// (there is no game here to do it).
struct PrintTap;

impl Tap for PrintTap {
    fn offers(&self, _: &str) -> bool {
        false
    }

    fn tap(&self, action: &str) -> Outcome {
        println!("trigger {action}");
        Outcome::Unavailable
    }
}

struct Print;

impl KeySink for Print {
    fn press(&mut self, codes: &[u16]) {
        println!("press {codes:?}");
    }
    fn release(&mut self, codes: &[u16]) {
        println!("release {codes:?}");
    }
}

/// Canned game data for `--demo`.
fn demo_live() -> Value {
    let mut live = telemetry::sample_50(false);
    live["connected"] = Value::Bool(true);
    live
}

/// Serve tablets from the program's live telemetry (`live`) and monitor snapshot (`snap`, JSON).
pub fn start(live: Arc<Mutex<telemetry::Live>>, snap: Arc<Mutex<String>>, opts: Options) -> std::io::Result<Handle> {
    let feed: server::Feed = if opts.demo {
        let sample = demo_live();
        Arc::new(move || (sample.clone(), json!({ "pid": 1 })))
    } else {
        Arc::new(move || {
            let live = live.lock().map(|l| l.own_value()).unwrap_or(Value::Null);
            let snap = snap.lock().ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
            (live, snap)
        })
    };
    let demo = opts.demo;
    let keys: server::Keys = Arc::new(move || demo.then(|| Box::new(Print) as Box<dyn KeySink>));
    let tap = if demo { Some(Arc::new(PrintTap) as Arc<dyn Tap>) } else { opts.tap };
    server::start_with(feed, opts.port, crate::dirs::config().join("tablets.json"), keys, tap, Arc::new(|q| crate::ask::ask(q)))
}

/// `star-panel --tablet`: serve from a terminal, asking there about new tablets.
pub fn serve_console(live: Arc<Mutex<telemetry::Live>>, snap: Arc<Mutex<String>>, opts: Options) -> ! {
    let port = opts.port;
    let handle = match start(live, snap, opts) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("could not open port {port}: {e} (is Star-Panel already serving the tablet?)");
            std::process::exit(1);
        }
    };
    let addresses: Vec<String> = handle.addresses().iter().map(ToString::to_string).collect();
    println!("Star-Panel tablet server on port {} (this PC: {})   (Ctrl-C to stop)", handle.port(), addresses.join(", "));
    let mut asked = None;
    loop {
        if let Some(p) = handle.pending().filter(|p| asked != Some(p.id)) {
            asked = Some(p.id);
            println!("Allow {}, code {}? [y/N]", p.name, p.code);
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_ok() {
                handle.answer(p.id, line.trim().eq_ignore_ascii_case("y"));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn demo_data_looks_like_a_running_game() {
        assert_eq!(super::demo_live()["connected"], serde_json::Value::Bool(true));
    }
}
