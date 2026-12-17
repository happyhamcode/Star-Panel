//! The tablet's way in: a WebSocket server, and a UDP answer so the tablet can find this PC.
//! Nothing but pairing and signing in is listened to before a tablet has proved who it is.

use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mfd_proto::pairing::{check_code, commit, random, verify, Ephemeral, Secret, DISCOVER, HERE};
use mfd_proto::{decode, encode, ToPc, ToTablet, VERSION};
use serde_json::{Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use super::deck::{input, VirtualDeck};
use super::store::{Paired, Store};
use crate::keys::{self, Bindings, KeySink};

/// The live telemetry and the monitor's snapshot, as they are now.
pub(super) type Feed = Arc<dyn Fn() -> (Value, Value) + Send + Sync>;
/// Where key presses go; None opens the real virtual keyboard.
pub(super) type Keys = Arc<dyn Fn() -> Option<Box<dyn KeySink>> + Send + Sync>;

const SILENCE: Duration = Duration::from_secs(2);
const STEP: Duration = Duration::from_secs(10); // to do the next part of signing in
const ANSWER: Duration = Duration::from_secs(60); // to click Allow
const PENALTY: Duration = Duration::from_secs(2); // after a failed attempt
const CONNECTIONS: usize = 8;

/// A tablet waiting for Allow or Deny.
#[derive(Clone)]
pub struct Pending {
    pub id: u64,
    pub name: String,
    pub code: String,
}

struct Shared {
    stop: AtomicBool,
    store: Mutex<Store>,
    /// the request, and the answer once given
    pending: Mutex<Option<(Pending, Option<bool>)>>,
    requests: AtomicU64,
    feed: Feed,
    keys: Keys,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The running server. Dropping it stops it and lets go of every key.
pub struct Handle {
    shared: Arc<Shared>,
    port: u16,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.threads.drain(..).for_each(|t| drop(t.join()));
    }
}

impl Handle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn pending(&self) -> Option<Pending> {
        lock(&self.shared.pending).as_ref().filter(|(_, answer)| answer.is_none()).map(|(p, _)| p.clone())
    }

    /// Answer the request with this id; a stale answer does nothing.
    pub fn answer(&self, id: u64, allow: bool) {
        if let Some((p, answer)) = lock(&self.shared.pending).as_mut() {
            if p.id == id {
                *answer = Some(allow);
            }
        }
    }

    pub fn paired(&self) -> Vec<([u8; 16], String)> {
        lock(&self.shared.store).tablets.iter().map(|t| (t.id, t.name.clone())).collect()
    }

    pub fn forget(&self, device: [u8; 16]) {
        if let Err(e) = lock(&self.shared.store).forget(device) {
            eprintln!("star-panel: could not save the paired tablets: {e}");
        }
    }

    /// This PC's addresses on its networks.
    pub fn addresses(&self) -> Vec<Ipv4Addr> {
        if_addrs::get_if_addrs()
            .unwrap_or_default()
            .iter()
            .filter(|i| !i.is_loopback())
            .filter_map(|i| match i.ip() {
                std::net::IpAddr::V4(a) if !a.is_link_local() => Some(a),
                _ => None,
            })
            .collect()
    }
}

pub(super) fn pc_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|n| clean(&n))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "PC".into())
}

/// A name from outside, safe to print and to show.
fn clean(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

pub(super) fn start_with(feed: Feed, port: u16, store: PathBuf, keys: Keys) -> std::io::Result<Handle> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    let port = listener.local_addr()?.port();
    let udp = UdpSocket::bind(("0.0.0.0", port))?;
    listener.set_nonblocking(true)?;
    udp.set_read_timeout(Some(Duration::from_millis(200)))?;
    let shared = Arc::new(Shared { stop: AtomicBool::new(false), store: Mutex::new(Store::load(store)), pending: Mutex::new(None), requests: AtomicU64::new(0), feed, keys });
    let s = shared.clone();
    let accept = std::thread::spawn(move || {
        let mut open: Vec<JoinHandle<()>> = Vec::new();
        while !s.stop.load(Ordering::Relaxed) {
            open.retain(|t| !t.is_finished());
            match listener.accept() {
                Ok((stream, _)) if open.len() < CONNECTIONS => {
                    let s = s.clone();
                    open.push(std::thread::spawn(move || serve(&s, stream)));
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        open.into_iter().for_each(|t| drop(t.join()));
    });
    let s = shared.clone();
    let discovery = std::thread::spawn(move || {
        let reply = [HERE, pc_name().as_bytes()].concat();
        let mut buf = [0; 64];
        while !s.stop.load(Ordering::Relaxed) {
            if let Ok((n, from)) = udp.recv_from(&mut buf) {
                if &buf[..n] == DISCOVER {
                    let _ = udp.send_to(&reply, from);
                }
            }
        }
    });
    Ok(Handle { shared, port, threads: vec![accept, discovery] })
}

type Socket = WebSocket<TcpStream>;

/// The next message if there is one; Err once the connection is no use.
fn poll(ws: &mut Socket) -> Result<Option<ToPc>, ()> {
    match ws.read() {
        Ok(Message::Binary(b)) => decode(&b).map(Some).map_err(drop),
        Ok(Message::Ping(_) | Message::Pong(_)) => Ok(None),
        Ok(_) => Err(()),
        Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
        Err(_) => Err(()),
    }
}

/// Wait for the next message of signing in (pings aside).
fn next(s: &Shared, ws: &mut Socket) -> Result<ToPc, ()> {
    let until = Instant::now() + STEP;
    while Instant::now() < until && !s.stop.load(Ordering::Relaxed) {
        match poll(ws)? {
            Some(ToPc::Ping) | None => {}
            Some(m) => return Ok(m),
        }
    }
    Err(())
}

fn send(ws: &mut Socket, m: &ToTablet) -> Result<(), ()> {
    ws.send(Message::Binary(encode(m))).map_err(drop)
}

fn serve(s: &Shared, stream: TcpStream) {
    let timeouts = |t: &TcpStream, read| t.set_read_timeout(Some(read)).and_then(|_| t.set_write_timeout(Some(SILENCE)));
    if stream.set_nonblocking(false).and_then(|_| timeouts(&stream, STEP)).is_err() {
        return;
    }
    let config = WebSocketConfig { max_message_size: Some(1 << 20), max_frame_size: Some(1 << 20), ..Default::default() };
    let Ok(mut ws) = tungstenite::accept_with_config(stream, Some(config)) else { return };
    if timeouts(ws.get_ref(), Duration::from_millis(20)).is_err() {
        return;
    }
    if let Ok(device) = sign_in(s, &mut ws) {
        session(s, &mut ws, device);
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// Hello, pairing if asked for, then the proof. Ok is the tablet that proved who it is.
fn sign_in(s: &Shared, ws: &mut Socket) -> Result<[u8; 16], ()> {
    let ToPc::Hello { version, device, name } = next(s, ws)? else { return Err(()) };
    let nonce = random::<32>();
    let paired = lock(&s.store).secret(device).is_some();
    send(ws, &ToTablet::Hello { version: VERSION, pc: pc_name(), nonce, paired })?;
    if version != VERSION {
        return Err(());
    }
    let mut m = next(s, ws)?;
    if let ToPc::PairCommit(committed) = m {
        let ok = pair(s, ws, device, clean(&name), committed)?;
        send(ws, &ToTablet::PairResult(ok))?;
        if !ok {
            std::thread::sleep(PENALTY);
            return Err(());
        }
        m = next(s, ws)?;
    }
    let ToPc::Auth(tag) = m else { return Err(()) };
    let ok = lock(&s.store).secret(device).is_some_and(|k| verify(&Secret(k), &nonce, &tag));
    if !ok {
        std::thread::sleep(PENALTY);
    }
    send(ws, &ToTablet::AuthResult(ok))?;
    ok.then_some(device).ok_or(())
}

/// Agree a secret and ask the user. Ok(false): refused.
fn pair(s: &Shared, ws: &mut Socket, device: [u8; 16], name: String, committed: [u8; 32]) -> Result<bool, ()> {
    let (mine, public) = Ephemeral::new();
    send(ws, &ToTablet::PairKey(public))?;
    let ToPc::PairReveal(theirs) = next(s, ws)? else { return Err(()) };
    if commit(&theirs) != committed {
        return Ok(false);
    }
    let Some(secret) = mine.agree(&theirs) else { return Ok(false) };
    let id = s.requests.fetch_add(1, Ordering::Relaxed);
    {
        let mut pending = lock(&s.pending);
        if pending.is_some() {
            return Ok(false); // one question at a time
        }
        *pending = Some((Pending { id, name: name.clone(), code: check_code(&secret, &theirs, &public) }, None));
    }
    let until = Instant::now() + ANSWER;
    let answer = loop {
        if let Some(a) = lock(&s.pending).as_ref().and_then(|(_, a)| *a) {
            break Ok(a);
        }
        if s.stop.load(Ordering::Relaxed) || Instant::now() > until {
            break Ok(false);
        }
        if poll(ws).is_err() {
            break Err(()); // the tablet gave up
        }
    };
    *lock(&s.pending) = None;
    if !answer? {
        return Ok(false);
    }
    match lock(&s.store).add(Paired { id: device, name, secret: secret.0 }) {
        Ok(()) => Ok(true),
        Err(e) => {
            eprintln!("star-panel: could not save the paired tablets: {e}");
            Ok(false)
        }
    }
}

/// A signed-in tablet: its own deck until it leaves, goes quiet or is forgotten.
fn session(s: &Shared, ws: &mut Socket, device: [u8; 16]) {
    let actionmaps = keys::actionmaps_near(&crate::default_log(crate::find_game().as_ref()));
    let mut deck = VirtualDeck::new(input((s.keys)(), Bindings::new(actionmaps)));
    let mut heard = Instant::now();
    let mut drawn: Option<Instant> = None;
    'live: while !s.stop.load(Ordering::Relaxed) {
        let mut waiting = false;
        match poll(ws) {
            Ok(Some(m)) => {
                waiting = true;
                heard = Instant::now();
                match m {
                    ToPc::SelectPage(p) => deck.select(p),
                    ToPc::KeyDown { page, slot } => deck.key_down(page, slot),
                    ToPc::KeyUp { page, slot } => deck.key_up(page, slot),
                    ToPc::SetAuto(on) => deck.set_auto(on),
                    ToPc::Ping => {}
                    _ => break,
                }
            }
            // silent only when nothing is waiting: time spent drawing isn't the tablet's
            Ok(None) if heard.elapsed() >= SILENCE => break,
            Ok(None) => {}
            Err(()) => break,
        }
        // everything that has arrived comes before drawing: a key press mustn't queue behind pictures
        // (but a tablet that never stops talking still gets drawn for)
        let since = drawn.map(|t| t.elapsed());
        if since.is_some_and(|d| d < Duration::from_millis(90) || (waiting && d < Duration::from_millis(500))) {
            continue;
        }
        drawn = Some(Instant::now());
        if lock(&s.store).secret(device).is_none() {
            break;
        }
        let (live, snap) = (s.feed)();
        for m in deck.tick(&live, &snap, Instant::now()) {
            if send(ws, &m).is_err() {
                break 'live;
            }
        }
        drawn = Some(Instant::now());
    }
    deck.release_all();
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use super::*;
    use mfd_proto::pairing::mac;
    use mfd_proto::{PageId, Slot};
    use std::net::{TcpStream, UdpSocket};
    use std::sync::atomic::AtomicU32;
    use tungstenite::WebSocket;

    type Log = Arc<Mutex<Vec<String>>>;

    struct Record(Log);
    impl KeySink for Record {
        fn press(&mut self, c: &[u16]) {
            self.0.lock().unwrap().push(format!("press {c:?}"));
        }
        fn release(&mut self, c: &[u16]) {
            self.0.lock().unwrap().push(format!("release {c:?}"));
        }
    }

    fn folder() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!("sp-tablet-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn server_on(port: u16, dir: PathBuf, log: Log) -> std::io::Result<Handle> {
        let keys: Keys = Arc::new(move || Some(Box::new(Record(log.clone())) as Box<dyn KeySink>));
        let feed: Feed = Arc::new(|| (json!({ "sections": {} }), json!({})));
        start_with(feed, port, dir.join("tablets.json"), keys)
    }

    fn server() -> (Handle, Log, PathBuf) {
        let (log, dir) = (Log::default(), folder());
        (server_on(0, dir.clone(), log.clone()).unwrap(), log, dir)
    }

    struct Client {
        ws: WebSocket<TcpStream>,
        nonce: [u8; 32],
        paired: bool,
    }

    const DEVICE: [u8; 16] = [7; 16];

    impl Client {
        fn connect(h: &Handle) -> Client {
            Self::hello(h, VERSION)
        }

        fn hello(h: &Handle, version: u32) -> Client {
            let stream = TcpStream::connect(("127.0.0.1", h.port())).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{}", h.port()), stream).unwrap();
            let mut c = Client { ws, nonce: [0; 32], paired: false };
            c.send(ToPc::Hello { version, device: DEVICE, name: "Tab\u{1b}[2J".into() });
            let Some(ToTablet::Hello { nonce, paired, .. }) = c.recv() else { panic!("no hello") };
            (c.nonce, c.paired) = (nonce, paired);
            c
        }

        fn send(&mut self, m: ToPc) {
            self.ws.send(Message::Binary(encode(&m))).unwrap();
        }

        /// The next message, or None once the PC has closed.
        fn recv(&mut self) -> Option<ToTablet> {
            loop {
                match self.ws.read() {
                    Ok(Message::Binary(b)) => return Some(decode(&b).unwrap()),
                    Ok(Message::Close(_)) => return None,
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => panic!("PC silent"),
                    Err(_) => return None,
                }
            }
        }

        /// Pair up to the user's answer; returns the secret and the code shown on the tablet.
        fn pair(&mut self, h: &Handle, allow: bool) -> (Secret, bool) {
            let (mine, public) = Ephemeral::new();
            self.send(ToPc::PairCommit(commit(&public)));
            let Some(ToTablet::PairKey(theirs)) = self.recv() else { panic!("no key") };
            self.send(ToPc::PairReveal(public));
            let secret = mine.agree(&theirs).unwrap();
            let pending = wait(|| h.pending());
            assert_eq!(pending.code, check_code(&secret, &public, &theirs));
            assert_eq!(pending.name, "Tab[2J");
            h.answer(pending.id, allow);
            let Some(ToTablet::PairResult(ok)) = self.recv() else { panic!("no result") };
            (secret, ok)
        }

        fn auth(&mut self, secret: &Secret) -> bool {
            self.send(ToPc::Auth(mac(secret, &self.nonce)));
            matches!(self.recv(), Some(ToTablet::AuthResult(true)))
        }
    }

    fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(t) = f() {
                return t;
            }
            assert!(Instant::now() < until, "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn lines(log: &Log, what: &str) -> usize {
        log.lock().unwrap().iter().filter(|l| l.starts_with(what)).count()
    }

    /// Paired, signed in, holding the first button of the Startup page.
    fn holding() -> (Handle, Log, Client) {
        let (h, log, _) = server();
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.send(ToPc::SetAuto(false));
        c.send(ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) });
        wait(|| (lines(&log, "press") == 1).then_some(()));
        (h, log, c)
    }

    #[test]
    fn pair_allow_then_auth_reconnects() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        assert!(!c.paired);
        let (secret, ok) = c.pair(&h, true);
        assert!(ok && c.auth(&secret));
        assert!(matches!(c.recv(), Some(ToTablet::Page { .. })));
        drop(c);
        let mut again = Client::connect(&h);
        assert!(again.paired);
        assert!(again.auth(&secret));
        assert_eq!(h.paired(), vec![(DEVICE, "Tab[2J".to_string())]);
    }

    #[test]
    fn pair_deny_stores_nothing() {
        let (h, _, dir) = server();
        let mut c = Client::connect(&h);
        let (_, ok) = c.pair(&h, false);
        assert!(!ok && h.paired().is_empty() && !dir.join("tablets.json").exists());
    }

    #[test]
    fn wrong_commitment_is_rejected() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        c.send(ToPc::PairCommit([9; 32]));
        assert!(matches!(c.recv(), Some(ToTablet::PairKey(_))));
        c.send(ToPc::PairReveal(Ephemeral::new().1));
        assert_eq!(c.recv(), Some(ToTablet::PairResult(false)));
        assert!(h.pending().is_none());
    }

    #[test]
    fn a_key_before_signing_in_presses_nothing() {
        let (h, log, _) = server();
        let mut c = Client::connect(&h);
        c.send(ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) });
        while c.recv().is_some() {}
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn a_forgotten_tablet_is_told_it_is_not_paired() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        h.forget(DEVICE);
        while c.recv().is_some() {} // the live session ends
        let mut again = Client::connect(&h);
        assert!(!again.paired && !again.auth(&secret));
    }

    #[test]
    fn a_different_version_is_told_and_closed() {
        let (h, _, _) = server();
        let mut c = Client::hello(&h, VERSION + 1);
        assert_eq!(c.recv(), None);
    }

    #[test]
    fn silence_releases_a_held_key() {
        let (_h, log, _c) = holding();
        let t = Instant::now();
        wait(|| (lines(&log, "release") == 1).then_some(()));
        assert!(t.elapsed() < Duration::from_millis(2500), "{:?}", t.elapsed());
    }

    #[test]
    fn a_dropped_connection_releases_a_held_key() {
        let (_h, log, c) = holding();
        drop(c);
        let t = Instant::now();
        wait(|| (lines(&log, "release") == 1).then_some(()));
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }

    #[test]
    fn stopping_the_server_releases_a_held_key() {
        let (h, log, _c) = holding();
        drop(h);
        assert_eq!(lines(&log, "release"), 1);
    }

    #[test]
    fn a_port_in_use_is_an_error() {
        let (h, log, dir) = server();
        assert!(server_on(h.port(), dir, log).is_err());
    }

    #[test]
    fn discovery_answers_the_probe_only() {
        let (h, _, _) = server();
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_millis(700))).unwrap();
        let mut buf = [0; 128];
        s.send_to(b"hello?", ("127.0.0.1", h.port())).unwrap();
        assert!(s.recv(&mut buf).is_err());
        s.send_to(DISCOVER, ("127.0.0.1", h.port())).unwrap();
        let n = s.recv(&mut buf).unwrap();
        assert!(buf[..n].starts_with(HERE) && n > HERE.len());
    }
}
