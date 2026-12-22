//! The tablet's way in: a WebSocket server, and a UDP answer so the tablet can find this PC.
//! Nothing but pairing and signing in is listened to before a tablet has proved who it is.

use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mfd_proto::pairing::{check_code, commit, random, Ephemeral, Secret, Session, DISCOVER, HERE};
use mfd_proto::{decode, encode, ToPc, ToTablet, VERSION};
use serde_json::{Value};
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use super::deck::{input, VirtualDeck};
use super::store::{Paired, Store};
use crate::gameactions::Tap;
use crate::keys::{self, Bindings, KeySink};

/// The live telemetry and the monitor's snapshot, as they are now.
/// How often a dashboard on another PC gets the game's data.
const FEED_EVERY: Duration = Duration::from_millis(500);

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
    tap: Option<Arc<dyn Tap>>,
    asker: Asker,
}

/// Answers a question from a tablet (slow: runs on its own thread).
pub(super) type Asker = Arc<dyn Fn(&str) -> crate::ask::Reply + Send + Sync>;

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

pub(super) fn start_with(feed: Feed, port: u16, store: PathBuf, keys: Keys, tap: Option<Arc<dyn Tap>>, asker: Asker) -> std::io::Result<Handle> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    let port = listener.local_addr()?.port();
    let udp = UdpSocket::bind(("0.0.0.0", port))?;
    listener.set_nonblocking(true)?;
    udp.set_read_timeout(Some(Duration::from_millis(200)))?;
    let shared = Arc::new(Shared { stop: AtomicBool::new(false), store: Mutex::new(Store::load(store)), pending: Mutex::new(None), requests: AtomicU64::new(0), feed, keys, tap, asker });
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

/// Wait after a refusal, but never hold up stopping.
fn penalty(s: &Shared) {
    let until = Instant::now() + PENALTY;
    while Instant::now() < until && !s.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The next message if there is one; Err once the connection is no use.
fn poll(ws: &mut Socket) -> Result<Option<Vec<u8>>, ()> {
    match ws.read() {
        Ok(Message::Binary(b)) => Ok(Some(b)),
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
        let Some(b) = poll(ws)? else { continue };
        match decode(&b).map_err(drop)? {
            ToPc::Ping => {}
            m => return Ok(m),
        }
    }
    Err(())
}

/// How often the tablet is told the time again (it counts the seconds itself in between).
const CLOCK_EVERY: Duration = Duration::from_secs(30);

/// This PC's wall clock for the tablet: unix time and the local offset from UTC in seconds.
fn clock_frame(unix: u64) -> ToTablet {
    let (y, mo, d, h, mi) = crate::session::local_parts(unix);
    ToTablet::Clock { unix: unix as i64, offset: local_offset(unix, (y, mo, d, h, mi)) }
}

/// The offset east of UTC that turns `unix` into the local (year, month, day, hour, minute) given.
fn local_offset(unix: u64, (y, mo, d, h, mi): (i32, u32, u32, u32, u32)) -> i32 {
    let local = mfd_proto::clock::days_from_civil(y.into(), mo.into(), d.into()) * 86_400 + i64::from(h * 3600 + mi * 60);
    (local - (unix - unix % 60) as i64) as i32
}

fn send(ws: &mut Socket, m: &ToTablet) -> Result<(), ()> {
    ws.send(Message::Binary(encode(m))).map_err(drop)
}

/// The WebSocket handshake, without blocking: a read timeout doesn't bound one fed a byte at a
/// time, and Windows won't interrupt a blocked read from another thread.
fn handshake(s: &Shared, stream: TcpStream) -> Option<Socket> {
    stream.set_nonblocking(true).ok()?;
    let config = WebSocketConfig { max_message_size: Some(1 << 20), max_frame_size: Some(1 << 20), ..Default::default() };
    let until = Instant::now() + STEP;
    let mut state = tungstenite::accept_with_config(stream, Some(config));
    let ws = loop {
        match state {
            Ok(ws) => break ws,
            Err(HandshakeError::Interrupted(half)) if Instant::now() < until && !s.stop.load(Ordering::Relaxed) => {
                std::thread::sleep(Duration::from_millis(10));
                state = half.handshake();
            }
            Err(_) => return None,
        }
    };
    ws.get_ref().set_nonblocking(false).ok()?;
    Some(ws)
}

fn serve(s: &Shared, stream: TcpStream) {
    let Some(mut ws) = handshake(s, stream) else { return };
    let timeouts = |t: &TcpStream| t.set_read_timeout(Some(Duration::from_millis(20))).and_then(|_| t.set_write_timeout(Some(SILENCE)));
    if timeouts(ws.get_ref()).is_err() {
        return;
    }
    if let Ok((device, link)) = sign_in(s, &mut ws) {
        session(s, &mut ws, device, link);
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// Hello, pairing if asked for, then the proof. Ok is the tablet that proved who it is, and the
/// key its messages are now sealed with.
fn sign_in(s: &Shared, ws: &mut Socket) -> Result<([u8; 16], Session), ()> {
    let ToPc::Hello { version, device, name, nonce: theirs } = next(s, ws)? else { return Err(()) };
    let nonce = random::<32>();
    let link = |k: [u8; 32]| Session::new(&Secret(k), &nonce, &theirs);
    let proof = lock(&s.store).secret(device).map(|k| link(k).pc_proof());
    send(ws, &ToTablet::Hello { version: VERSION, pc: pc_name(), nonce, proof })?;
    if version != VERSION {
        return Err(());
    }
    let mut m = next(s, ws)?;
    if let ToPc::PairCommit(committed) = m {
        let ok = pair(s, ws, device, clean(&name), committed)?;
        send(ws, &ToTablet::PairResult(ok))?;
        if !ok {
            penalty(s);
            return Err(());
        }
        m = next(s, ws)?;
    }
    let ToPc::Auth(tag) = m else { return Err(()) };
    let link = lock(&s.store).secret(device).map(link).filter(|l| l.tablet_proved(&tag));
    if link.is_none() {
        penalty(s);
    }
    send(ws, &ToTablet::AuthResult(link.is_some()))?;
    link.map(|l| (device, l)).ok_or(())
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
fn session(s: &Shared, ws: &mut Socket, device: [u8; 16], mut link: Session) {
    let actionmaps = keys::actionmaps_near(&crate::default_log(crate::find_game().as_ref()));
    let mut deck = VirtualDeck::new(input((s.keys)(), Bindings::new(actionmaps)), s.tap.clone());
    let mut heard = Instant::now();
    let mut drawn: Option<Instant> = None;
    // a dashboard on another PC asked for the game's data: when it was last sent
    let mut feeding: Option<Option<Instant>> = None;
    let mut clock_sent: Option<Instant> = None;
    // answers come back from their own thread; one question at a time
    let (answers, answered) = std::sync::mpsc::channel::<ToTablet>();
    let asking = Arc::new(AtomicBool::new(false));
    'live: while !s.stop.load(Ordering::Relaxed) {
        let mut waiting = false;
        match poll(ws) {
            Ok(Some(b)) => {
                // unsealed, altered or out of turn: not from our tablet
                let Some(Ok(m)) = link.open(&b).map(decode::<ToPc>) else { break };
                waiting = true;
                heard = Instant::now();
                match m {
                    ToPc::SelectPage(p) => deck.select(p),
                    ToPc::KeyDown { page, slot } => deck.key_down(page, slot),
                    ToPc::KeyUp { page, slot } => deck.key_up(page, slot),
                    ToPc::SetAuto(on) => deck.set_auto(on),
                    ToPc::WantFeed => feeding = feeding.or(Some(None)),
                    ToPc::Ask(question) => {
                        if asking.swap(true, Ordering::SeqCst) {
                            let text = "Still working on the last question.".to_string();
                            let _ = answers.send(ToTablet::Answer { question, text, ai: false, ok: false });
                        } else {
                            let (ask, tx, done) = (s.asker.clone(), answers.clone(), asking.clone());
                            std::thread::spawn(move || {
                                let r = ask(&question);
                                done.store(false, Ordering::SeqCst);
                                let _ = tx.send(ToTablet::Answer { question, text: r.text, ai: r.ai, ok: r.ok });
                            });
                        }
                    }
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
        if lock(&s.store).secret(device).is_none() {
            break;
        }
        if clock_sent.is_none_or(|t| t.elapsed() >= CLOCK_EVERY) {
            clock_sent = Some(Instant::now());
            let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            if send(ws, &clock_frame(unix)).is_err() {
                break;
            }
        }
        let (live, snap) = (s.feed)();
        if feeding.is_some_and(|at| at.is_none_or(|t| t.elapsed() >= FEED_EVERY)) {
            feeding = Some(Some(Instant::now()));
            let frame = ToTablet::Feed(serde_json::to_vec(&serde_json::json!({ "live": live, "snap": snap })).unwrap_or_default());
            if send(ws, &frame).is_err() {
                break;
            }
        }
        for m in answered.try_iter().chain(deck.tick(&live, &snap, Instant::now())) {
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

    fn no_asker() -> Asker {
        Arc::new(|q| crate::ask::Reply { text: format!("you asked: {q}"), ai: true, ok: true })
    }

    fn server_on(port: u16, dir: PathBuf, log: Log) -> std::io::Result<Handle> {
        let keys: Keys = Arc::new(move || Some(Box::new(Record(log.clone())) as Box<dyn KeySink>));
        let feed: Feed = Arc::new(|| (json!({ "sections": {} }), json!({})));
        start_with(feed, port, dir.join("tablets.json"), keys, None, no_asker())
    }

    fn server_feeding(feed: Feed) -> (Handle, PathBuf) {
        let (log, dir) = (Log::default(), folder());
        let keys: Keys = Arc::new(move || Some(Box::new(Record(log.clone())) as Box<dyn KeySink>));
        (start_with(feed, 0, dir.join("tablets.json"), keys, None, no_asker()).unwrap(), dir)
    }

    /// The next Feed frame, parsed.
    fn feed_frame(c: &mut Client) -> serde_json::Value {
        loop {
            match c.recv() {
                Some(ToTablet::Feed(b)) => return serde_json::from_slice(&b).unwrap(),
                Some(_) => {}
                None => panic!("the PC closed without a feed"),
            }
        }
    }

    fn server() -> (Handle, Log, PathBuf) {
        let (log, dir) = (Log::default(), folder());
        (server_on(0, dir.clone(), log.clone()).unwrap(), log, dir)
    }

    struct Client {
        ws: WebSocket<TcpStream>,
        nonce: [u8; 32],
        paired: bool,
        /// the PC's proof, and after signing in the seal on what we send
        proof: Option<[u8; 32]>,
        link: Option<Session>,
    }

    const NONCE: [u8; 32] = [5; 32];

    const DEVICE: [u8; 16] = [7; 16];

    impl Client {
        fn connect(h: &Handle) -> Client {
            Self::hello(h, VERSION)
        }

        fn hello(h: &Handle, version: u32) -> Client {
            let stream = TcpStream::connect(("127.0.0.1", h.port())).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{}", h.port()), stream).unwrap();
            let mut c = Client { ws, nonce: [0; 32], paired: false, proof: None, link: None };
            c.send(ToPc::Hello { version, device: DEVICE, name: "Tab\u{1b}[2J".into(), nonce: NONCE });
            let Some(ToTablet::Hello { nonce, proof, .. }) = c.recv() else { panic!("no hello") };
            (c.nonce, c.paired, c.proof) = (nonce, proof.is_some(), proof);
            c
        }

        fn send(&mut self, m: ToPc) {
            let mut b = encode(&m);
            if let Some(link) = &mut self.link {
                b = link.seal(b);
            }
            self.ws.send(Message::Binary(b)).unwrap();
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
            let link = Session::new(secret, &self.nonce, &NONCE);
            if let Some(proof) = self.proof {
                assert!(link.pc_proved(&proof), "the PC's proof");
            }
            self.send(ToPc::Auth(link.tablet_proof()));
            let ok = matches!(self.recv(), Some(ToTablet::AuthResult(true)));
            self.link = ok.then_some(link);
            ok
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
        c.send(ToPc::Ping);
        // read the first page as a tablet does (unread pictures fill a small socket buffer), with
        // something waiting for the PC, or a slow debug draw looks like a silent tablet
        while !matches!(c.recv(), Some(ToTablet::Status { .. })) {}
        c.send(ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) });
        wait(|| (lines(&log, "press") == 1).then_some(()));
        (h, log, c)
    }

    #[test]
    fn a_device_that_asks_gets_feed_frames() {
        let feed: Feed = Arc::new(|| (json!({ "connected": true, "sections": {} }), json!({ "cpu": 7 })));
        let (h, _) = server_feeding(feed);
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.send(ToPc::WantFeed);
        c.send(ToPc::Ping); // a slow debug draw of the first page must not look like a silent device
        let a = feed_frame(&mut c);
        assert_eq!(a["live"]["connected"], true);
        assert_eq!(a["snap"]["cpu"], 7);
        c.send(ToPc::Ping);
        let t = Instant::now();
        feed_frame(&mut c);
        assert!(t.elapsed() >= Duration::from_millis(300), "at most about twice a second");
    }

    #[test]
    fn the_local_offset_comes_out_of_the_local_time_and_unix_time() {
        // 14:05:33 UTC on 2026-12-22 is 09:05 at -5 h, and 00:05 on the 23rd at +10 h
        assert_eq!(local_offset(1_797_948_333, (2026, 12, 22, 14, 5)), 0);
        assert_eq!(local_offset(1_797_948_333, (2026, 12, 22, 9, 5)), -5 * 3600);
        assert_eq!(local_offset(1_797_948_333, (2026, 12, 23, 0, 5)), 10 * 3600);
        assert_eq!(local_offset(1_797_948_333, (2026, 12, 22, 19, 35)), 5 * 3600 + 1800, "half-hour zones");
    }

    #[test]
    fn a_signed_in_tablet_is_told_the_time_straight_away() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        loop {
            if let Some(ToTablet::Clock { unix, offset }) = c.recv() {
                assert!((unix - now).abs() < 60, "{unix} vs {now}");
                assert!(offset.abs() <= 14 * 3600 && offset % 60 == 0, "{offset}");
                return;
            }
            c.send(ToPc::Ping);
        }
    }

    fn server_asking(asker: Asker) -> Handle {
        let (log, dir) = (Log::default(), folder());
        let keys: Keys = Arc::new(move || Some(Box::new(Record(log.clone())) as Box<dyn KeySink>));
        let feed: Feed = Arc::new(|| (json!({ "sections": {} }), json!({})));
        start_with(feed, 0, dir.join("tablets.json"), keys, None, asker).unwrap()
    }

    /// The next Answer, answering pings so the PC doesn't think the device went quiet.
    fn answer_frame(c: &mut Client) -> (String, String, bool, bool) {
        c.ws.get_ref().set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            c.send(ToPc::Ping);
            if let Ok(Message::Binary(b)) = c.ws.read() {
                if let Ok(ToTablet::Answer { question, text, ai, ok }) = decode(&b) {
                    return (question, text, ai, ok);
                }
            }
        }
        panic!("no answer came");
    }

    #[test]
    fn a_question_is_answered_and_the_answer_says_whose_question_it_was() {
        let h = server_asking(Arc::new(|q| crate::ask::Reply { text: format!("re: {q}"), ai: true, ok: true }));
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.send(ToPc::Ask("cargo of a caterpillar".into()));
        assert_eq!(answer_frame(&mut c), ("cargo of a caterpillar".into(), "re: cargo of a caterpillar".into(), true, true));
    }

    #[test]
    fn a_second_question_while_one_is_being_answered_is_turned_away_at_once() {
        // the first question is held until the test has seen the second one turned away
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let h = server_asking(Arc::new(move |_| {
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(20));
            crate::ask::Reply { text: "slow".into(), ai: false, ok: true }
        }));
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.send(ToPc::Ask("one".into()));
        c.send(ToPc::Ask("two".into()));
        let (q, text, _, ok) = answer_frame(&mut c);
        assert_eq!((q.as_str(), ok), ("two", false), "{text}");
        release.send(()).unwrap();
        let (q, text, _, ok) = answer_frame(&mut c);
        assert_eq!((q.as_str(), text.as_str(), ok), ("one", "slow", true));
        // and the next one is taken again
        c.send(ToPc::Ask("three".into()));
        assert_eq!(answer_frame(&mut c).0, "three");
    }

    #[test]
    fn a_device_that_never_asks_gets_no_feed() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.ws.get_ref().set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            c.send(ToPc::Ping); // quiet for 2 s would end it
            if let Ok(Message::Binary(b)) = c.ws.read() {
                assert!(!matches!(decode(&b), Ok(ToTablet::Feed(_))));
            }
        }
    }

    /// The other end of it: a Star-Panel on a second PC pairs, follows, and lets go on forget.
    #[test]
    fn a_second_pc_shows_this_pcs_game_and_lets_go_when_forgotten() {
        use crate::remote::{self, Status};
        let feed: Feed = Arc::new(|| (json!({ "connected": true, "sections": {}, "from": "the game PC" }), json!({})));
        let (h, _) = server_feeding(feed);
        let live = Arc::new(Mutex::new(crate::telemetry::Live::default()));
        let r = remote::start(folder(), live.clone());
        r.connect(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, h.port())));
        let ask = wait(|| h.pending());
        assert!(matches!(wait(|| Some(r.status()).filter(|s| matches!(s, Status::Code(_)))), Status::Code(c) if c == ask.code));
        h.answer(ask.id, true);
        wait(|| Some(r.status()).filter(|s| matches!(s, Status::Connected(_))));
        assert!(r.paired().is_some());
        wait(|| live.lock().unwrap().has_remote().then_some(()));
        assert_eq!(live.lock().unwrap().to_value()["from"], "the game PC");
        r.forget();
        wait(|| (!live.lock().unwrap().has_remote()).then_some(()));
        assert_eq!(r.paired(), None);
    }

    #[test]
    fn feed_is_not_sent_before_signing_in() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        c.send(ToPc::WantFeed);
        while let Some(m) = c.recv() {
            assert!(!matches!(m, ToTablet::Feed(_)), "{m:?}");
        }
    }

    #[test]
    fn feed_has_no_secret() {
        let feed: Feed = Arc::new(|| (json!({ "sections": {} }), json!({})));
        let (h, dir) = server_feeding(feed);
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.send(ToPc::WantFeed);
        let a = feed_frame(&mut c);
        // exactly the game's data and the monitor snapshot, nothing of ours
        assert_eq!(a.as_object().unwrap().keys().collect::<Vec<_>>(), ["live", "snap"]);
        let saved = std::fs::read_to_string(dir.join("tablets.json")).unwrap();
        assert!(!a.to_string().contains(&saved[..20.min(saved.len())]));
    }

    #[test]
    fn pair_allow_then_auth_reconnects() {
        let (h, _, _) = server();
        let mut c = Client::connect(&h);
        assert!(!c.paired);
        let (secret, ok) = c.pair(&h, true);
        assert!(ok && c.auth(&secret));
        assert!(matches!(c.recv(), Some(ToTablet::Clock { .. })), "the time comes first");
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

    /// A relay passing the sign-in along must not be able to add presses of its own.
    #[test]
    fn a_press_the_tablet_did_not_seal_presses_nothing() {
        let (h, log, _) = server();
        let mut c = Client::connect(&h);
        let (secret, _) = c.pair(&h, true);
        assert!(c.auth(&secret));
        c.ws.send(Message::Binary(encode(&ToPc::SetAuto(false)))).unwrap();
        c.ws.send(Message::Binary(encode(&ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) }))).unwrap();
        while c.recv().is_some() {}
        assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
    }

    #[test]
    fn a_stalled_handshake_does_not_hold_up_stopping() {
        use std::io::Write;
        let (h, _, _) = server();
        let mut s = TcpStream::connect(("127.0.0.1", h.port())).unwrap();
        s.write_all(b"G").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        drop(h);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }

    #[test]
    fn a_trickled_handshake_is_cut_off() {
        use std::io::{Read, Write};
        let (h, _, _) = server();
        let mut s = TcpStream::connect(("127.0.0.1", h.port())).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let t = Instant::now();
        let mut buf = [0; 16];
        for b in b"GET / HTTP/1.1\r\n" {
            let _ = s.write_all(&[*b]);
            match s.read(&mut buf) {
                Ok(0) => return,
                Err(e) if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return,
                _ => {}
            }
            assert!(t.elapsed() < Duration::from_secs(13), "still open after {:?}", t.elapsed());
        }
        panic!("still open after {:?}", t.elapsed());
    }
}
