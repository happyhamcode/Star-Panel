//! Show another PC's game: this PC signs in to a Star-Panel that has the game running (its tablet
//! server, port 7943) the way a tablet does, asks for its data (`WantFeed`) and shows that in place
//! of its own. It never presses a key and never sends an action: it only reads.

use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mfd_proto::pairing::{check_code, commit, random, Ephemeral, Secret, Session, DISCOVER, HERE};
use mfd_proto::{decode, encode, ToPc, ToTablet, PORT, VERSION};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use crate::telemetry::Live;

/// Where the link stands, for the Options > Game PC window.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Status {
    #[default]
    Idle,
    Connecting,
    /// the number to compare with the one on the game PC, while its user decides
    Code(String),
    Connected(String),
    Denied,
    /// the game PC doesn't answer
    Unreachable,
    /// something answers under the name of a PC we know but can't prove it is that PC
    Unproven,
    /// the game PC no longer knows this PC
    Forgotten,
    /// the game PC runs another version of the tablet protocol
    Version(u32),
    Lost,
}

#[derive(Default)]
struct Shared {
    status: Status,
    found: Vec<(String, SocketAddr)>,
    paired: Option<String>,
}

enum Cmd {
    Find,
    Connect(SocketAddr),
    Forget,
}

pub struct Remote {
    cmds: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
}

impl Remote {
    /// Look for game PCs on the network (the answers appear in `found`).
    pub fn find(&self) {
        let _ = self.cmds.send(Cmd::Find);
    }

    /// Connect to this PC, pairing first if it doesn't know us yet.
    pub fn connect(&self, addr: SocketAddr) {
        let _ = self.cmds.send(Cmd::Connect(addr));
    }

    /// Stop showing the game PC and forget it.
    pub fn forget(&self) {
        let _ = self.cmds.send(Cmd::Forget);
    }

    pub fn status(&self) -> Status {
        lock(&self.shared).status.clone()
    }

    pub fn found(&self) -> Vec<(String, SocketAddr)> {
        lock(&self.shared).found.clone()
    }

    /// The game PC this one is set up to follow.
    pub fn paired(&self) -> Option<String> {
        lock(&self.shared).paired.clone()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Deserialize)]
struct SavedPc {
    name: String,
    addr: SocketAddr,
    secret: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Saved {
    device: [u8; 16],
    pc: Option<SavedPc>,
}

impl Saved {
    /// A missing or damaged file starts fresh: this PC pairs again.
    fn load(dir: &std::path::Path) -> Saved {
        std::fs::read(dir.join("remote.json")).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_else(|| Saved { device: random(), pc: None })
    }

    fn save(&self, dir: &std::path::Path) {
        let written = serde_json::to_string(self).map_err(std::io::Error::other).and_then(|t| crate::dirs::save(&dir.join("remote.json"), t));
        if let Err(e) = written {
            eprintln!("star-panel: could not remember the game PC: {e}");
        }
    }
}

const PING: Duration = Duration::from_millis(500);
const DEAD: Duration = Duration::from_secs(4);
const RETRY: Duration = Duration::from_secs(2);
const REPLY: Duration = Duration::from_secs(10);
const ALLOW: Duration = Duration::from_secs(70); // a little longer than the game PC waits
const LOOK: Duration = Duration::from_millis(1500);

/// Start following the game PC saved in `dir` (if any); its data goes into `live`.
pub fn start(dir: PathBuf, live: Arc<Mutex<Live>>) -> Remote {
    let (cmds, rx) = channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let saved = Saved::load(&dir);
    lock(&shared).paired = saved.pc.as_ref().map(|p| p.name.clone());
    let target = saved.pc.as_ref().map(|p| p.addr);
    let net = Net { dir, saved, cmds: rx, shared: Arc::clone(&shared), live, target, home: target, asked: false, told: false };
    std::thread::spawn(move || net.run());
    Remote { cmds, shared }
}

type Socket = WebSocket<TcpStream>;

enum End {
    Lost,
    Stop,
    Switch(SocketAddr),
}

struct Net {
    dir: PathBuf,
    saved: Saved,
    cmds: Receiver<Cmd>,
    shared: Arc<Mutex<Shared>>,
    live: Arc<Mutex<Live>>,
    target: Option<SocketAddr>,
    home: Option<SocketAddr>,
    /// the user picked this PC (so pairing again is wanted), and hasn't yet heard it isn't working
    asked: bool,
    told: bool,
}

/// After a failure: home, or the address the network now gives for that PC, turn about, so that
/// someone else answering under its name can't keep us away from it.
fn retry(tried: SocketAddr, home: SocketAddr, moved: Option<SocketAddr>) -> SocketAddr {
    match moved {
        Some(moved) if tried == home => moved,
        _ => home,
    }
}

/// Pair with a PC we don't know only when the user picked it, or when there is no PC saved yet.
/// Else something else answering at the saved address would be taken for the game PC.
fn may_pair(saved: Option<&str>, name: &str, asked: bool) -> bool {
    asked || saved.is_none() || saved == Some(name)
}

fn poll(ws: &mut Socket) -> Result<Option<Option<ToTablet>>, End> {
    match ws.read() {
        Ok(Message::Binary(b)) => decode(&b).map(|m| Some(Some(m))).map_err(|_| End::Lost),
        Ok(Message::Close(_)) => Err(End::Lost),
        Ok(_) => Ok(Some(None)),
        Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
        Err(_) => Err(End::Lost),
    }
}

fn send(ws: &mut Socket, m: &ToPc) -> Result<(), End> {
    ws.send(Message::Binary(encode(m))).map_err(|_| End::Lost)
}

fn seal(ws: &mut Socket, link: &mut Session, m: &ToPc) -> Result<(), End> {
    ws.send(Message::Binary(link.seal(encode(m)))).map_err(|_| End::Lost)
}

fn open(addr: SocketAddr) -> Option<Socket> {
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    let config = WebSocketConfig { max_message_size: Some(16 << 20), max_frame_size: Some(16 << 20), ..Default::default() };
    let (ws, _) = tungstenite::client::client_with_config(format!("ws://{addr}"), stream, Some(config)).ok()?;
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(20))).ok()?;
    Some(ws)
}

impl Net {
    fn set(&self, status: Status) {
        lock(&self.shared).status = status;
    }

    fn run(mut self) {
        let mut next_try = Instant::now();
        loop {
            match self.cmds.try_recv() {
                Ok(Cmd::Connect(addr)) => {
                    self.pick(addr);
                    next_try = Instant::now();
                }
                Ok(Cmd::Find) => drop(self.discover()),
                Ok(Cmd::Forget) => self.forget(),
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            }
            let Some(addr) = self.target.filter(|_| Instant::now() >= next_try) else { continue };
            match self.connection(addr) {
                End::Lost => {
                    if self.asked && self.home == Some(addr) && std::mem::take(&mut self.told) {
                        self.set(Status::Unreachable);
                    }
                    next_try = Instant::now() + RETRY;
                    let moved = self.discover();
                    self.target = self.home.map(|home| retry(addr, home, moved));
                }
                End::Stop => self.target = None,
                End::Switch(addr) => {
                    self.pick(addr);
                    next_try = Instant::now();
                }
            }
        }
    }

    fn pick(&mut self, addr: SocketAddr) {
        (self.target, self.home, self.asked, self.told) = (Some(addr), Some(addr), true, true);
        self.set(Status::Connecting);
    }

    fn forget(&mut self) {
        self.saved.pc = None;
        self.saved.save(&self.dir);
        (self.target, self.home, self.asked) = (None, None, false);
        lock(&self.live).set_remote(None);
        let mut s = lock(&self.shared);
        (s.status, s.paired) = (Status::Idle, None);
    }

    /// A command that arrives while connected or signing in.
    fn interrupted(&mut self) -> Option<End> {
        match self.cmds.try_recv() {
            Ok(Cmd::Connect(addr)) => Some(End::Switch(addr)),
            Ok(Cmd::Forget) => {
                self.forget();
                Some(End::Stop)
            }
            Ok(Cmd::Find) | Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(End::Stop),
        }
    }

    /// Ask the network who is there. Returns another address answering under the name of the PC
    /// we follow.
    fn discover(&mut self) -> Option<SocketAddr> {
        let udp = UdpSocket::bind("0.0.0.0:0").ok()?;
        udp.set_broadcast(true).ok()?;
        udp.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
        let _ = udp.send_to(DISCOVER, ("255.255.255.255", PORT));
        let until = Instant::now() + LOOK;
        let mut buf = [0; 256];
        let mut moved = None;
        let mut found = Vec::new();
        while Instant::now() < until {
            let Ok((n, addr)) = udp.recv_from(&mut buf) else { continue };
            let Some(name) = buf[..n].strip_prefix(HERE) else { continue };
            let name = String::from_utf8_lossy(name).into_owned();
            if Some(addr) != self.home && self.saved.pc.as_ref().is_some_and(|p| p.name == name) {
                moved = Some(addr);
            }
            found.push((name, addr));
        }
        lock(&self.shared).found = found;
        moved
    }

    fn connection(&mut self, addr: SocketAddr) -> End {
        let Some(mut ws) = open(addr) else { return End::Lost };
        let end = match self.sign_in(&mut ws, addr) {
            Ok(link) => self.session(&mut ws, link),
            Err(end) => end,
        };
        lock(&self.live).set_remote(None); // no stale game left on screen
        if matches!(end, End::Lost) && matches!(self.shared_status(), Status::Connected(_)) {
            self.set(Status::Lost);
        }
        let _ = ws.close(None);
        let _ = ws.flush();
        end
    }

    fn shared_status(&self) -> Status {
        lock(&self.shared).status.clone()
    }

    fn expect(&mut self, ws: &mut Socket, wait: Duration, ping: bool) -> Result<ToTablet, End> {
        let until = Instant::now() + wait;
        let mut pinged = Instant::now();
        while Instant::now() < until {
            if let Some(end) = self.interrupted() {
                return Err(end);
            }
            if ping && pinged.elapsed() >= PING {
                pinged = Instant::now();
                send(ws, &ToPc::Ping)?;
            }
            if let Some(Some(m)) = poll(ws)? {
                return Ok(m);
            }
        }
        Err(End::Lost)
    }

    fn sign_in(&mut self, ws: &mut Socket, addr: SocketAddr) -> Result<Session, End> {
        let mine = random::<32>();
        send(ws, &ToPc::Hello { version: VERSION, device: self.saved.device, name: "Star-Panel on another PC".into(), nonce: mine })?;
        let ToTablet::Hello { version, pc, nonce, proof } = self.expect(ws, REPLY, true)? else { return Err(End::Lost) };
        if version != VERSION {
            self.set(Status::Version(version));
            return Err(End::Stop);
        }
        let known = self.saved.pc.as_ref().filter(|p| p.name == pc).map(|p| p.secret);
        let secret = match known {
            Some(secret) => match proof.map(|p| (p, Session::new(&Secret(secret), &nonce, &mine))) {
                Some((p, link)) if link.pc_proved(&p) => Secret(secret),
                Some(_) => {
                    if std::mem::take(&mut self.told) {
                        self.set(Status::Unproven);
                    }
                    return Err(End::Lost);
                }
                // it says it has forgotten us: pair again only if the user asked for this PC
                None if self.asked => self.pair(ws)?,
                None => return Err(self.forgotten()),
            },
            None if may_pair(self.saved.pc.as_ref().map(|p| p.name.as_str()), &pc, self.asked) => self.pair(ws)?,
            None => return Err(End::Lost),
        };
        let link = Session::new(&secret, &nonce, &mine);
        send(ws, &ToPc::Auth(link.tablet_proof()))?;
        // no pings from here: after the proof the PC only takes sealed messages
        let ToTablet::AuthResult(ok) = self.expect(ws, REPLY, false)? else { return Err(End::Lost) };
        if !ok {
            return Err(self.forgotten());
        }
        self.saved.pc = Some(SavedPc { name: pc.clone(), addr, secret: secret.0 });
        self.saved.save(&self.dir);
        (self.home, self.asked) = (Some(addr), false);
        let mut s = lock(&self.shared);
        (s.status, s.paired) = (Status::Connected(pc.clone()), Some(pc));
        Ok(link)
    }

    fn forgotten(&mut self) -> End {
        self.set(Status::Forgotten);
        End::Stop
    }

    fn pair(&mut self, ws: &mut Socket) -> Result<Secret, End> {
        let (mine, public) = Ephemeral::new();
        send(ws, &ToPc::PairCommit(commit(&public)))?;
        let ToTablet::PairKey(theirs) = self.expect(ws, REPLY, true)? else { return Err(End::Lost) };
        send(ws, &ToPc::PairReveal(public))?;
        let secret = mine.agree(&theirs).ok_or(End::Stop)?;
        self.set(Status::Code(check_code(&secret, &public, &theirs)));
        let ToTablet::PairResult(ok) = self.expect(ws, ALLOW, true)? else { return Err(End::Lost) };
        if !ok {
            self.set(Status::Denied);
            return Err(End::Stop);
        }
        Ok(secret)
    }

    /// Signed in: ask for the data and put each frame into `live`, until something ends it.
    fn session(&mut self, ws: &mut Socket, mut link: Session) -> End {
        if let Err(end) = seal(ws, &mut link, &ToPc::WantFeed) {
            return end;
        }
        let mut heard = Instant::now();
        let mut pinged = Instant::now();
        loop {
            if let Some(end) = self.interrupted() {
                return end;
            }
            if pinged.elapsed() >= PING {
                pinged = Instant::now();
                if seal(ws, &mut link, &ToPc::Ping).is_err() || ws.send(Message::Ping(Vec::new())).is_err() {
                    return End::Lost;
                }
            }
            match poll(ws) {
                Ok(Some(m)) => {
                    heard = Instant::now();
                    if let Some(ToTablet::Feed(b)) = m {
                        // the game PC's pictures and pages are for tablets: only the data matters here
                        if let Some(game) = serde_json::from_slice::<Value>(&b).ok().and_then(|mut v| v.get_mut("live").map(Value::take)) {
                            lock(&self.live).set_remote(Some(game));
                        }
                    }
                }
                Ok(None) if heard.elapsed() >= DEAD => return End::Lost,
                Ok(None) => {}
                Err(end) => return end,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_pc_is_paired_only_when_asked_for_or_when_there_is_none_yet() {
        assert!(may_pair(None, "A", false));
        assert!(may_pair(Some("A"), "B", true));
        assert!(!may_pair(Some("A"), "B", false), "another PC took the saved address");
    }

    #[test]
    fn retries_take_turns_between_home_and_a_new_address() {
        let (home, moved): (SocketAddr, SocketAddr) = ("10.0.0.2:1".parse().unwrap(), "10.0.0.3:1".parse().unwrap());
        assert_eq!(retry(home, home, Some(moved)), moved);
        assert_eq!(retry(moved, home, Some(moved)), home);
        assert_eq!(retry(home, home, None), home);
    }
}
