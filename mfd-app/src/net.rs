//! The tablet's side of the conversation, on its own thread: find the PC, pair, sign in, keep the
//! connection alive, and come back after it drops. The screens only see `Cmd` and `Event`.

use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use mfd_proto::pairing::{check_code, commit, random, Ephemeral, Secret, Session, DISCOVER, HERE};
use mfd_proto::{decode, encode, PageId, Slot, ToPc, ToTablet, PORT, VERSION};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use crate::store::{Saved, SavedPc};

pub enum Cmd {
    Discover,
    Connect(SocketAddr),
    Send(ToPc),
    /// the screen is alive and a finger is on a button; without this, held keys are let go
    Holding,
    Disconnect,
}

#[derive(Debug)]
pub enum Event {
    Found { name: String, addr: SocketAddr },
    Code(String),
    Connected(String),
    Denied,
    Forgotten,
    /// the address the user picked didn't answer
    Unreachable(SocketAddr),
    /// it uses a known PC's name but doesn't hold the secret
    Unproven,
    Version { pc: u32 },
    Lost,
    Msg(ToTablet),
}

const PING: Duration = Duration::from_millis(500);
const DEAD: Duration = Duration::from_secs(4);
const RETRY: Duration = Duration::from_secs(2);
const REPLY: Duration = Duration::from_secs(10);
const ALLOW: Duration = Duration::from_secs(70); // a little longer than the PC waits
const LOOK: Duration = Duration::from_millis(1500);
const STALL: Duration = Duration::from_millis(600);

pub fn spawn(dir: PathBuf, wake: impl Fn() + Send + 'static) -> (Sender<Cmd>, Receiver<Event>) {
    let (cmd_tx, cmds) = channel();
    let (events, event_rx) = channel();
    std::thread::spawn(move || {
        let saved = Saved::load(&dir);
        let home = saved.pcs.first().map(|p| p.addr);
        Net { dir, saved, cmds, events, wake: Box::new(wake), target: home, home, asked: false, told: false }.run();
    });
    (cmd_tx, event_rx)
}

type Socket = WebSocket<TcpStream>;

/// Why a connection attempt or a session ended.
enum End {
    /// the network: worth trying again
    Lost,
    /// refused, forgotten, wrong version, or told to stop: not by ourselves
    Stop,
    /// told to connect somewhere else
    Switch(SocketAddr),
}

struct Net {
    dir: PathBuf,
    saved: Saved,
    cmds: Receiver<Cmd>,
    events: Sender<Event>,
    wake: Box<dyn Fn() + Send>,
    /// the address to dial next
    target: Option<SocketAddr>,
    /// where the PC we're after was picked or last proved itself
    home: Option<SocketAddr>,
    /// the user tapped it and it hasn't signed us in yet
    asked: bool,
    /// and they haven't yet heard that it is not working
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

/// The next message, if there is one.
fn poll(ws: &mut Socket) -> Result<Option<Option<ToTablet>>, End> {
    match ws.read() {
        Ok(Message::Binary(b)) => decode(&b).map(|m| Some(Some(m))).map_err(|_| End::Lost),
        Ok(Message::Close(_)) => Err(End::Lost),
        Ok(_) => Ok(Some(None)), // the pong to our ping: the PC is there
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
    let _ = stream.set_nodelay(true); // a key press shouldn't wait to be bundled
    // a page of pictures is small; nothing the PC sends needs more
    let config = WebSocketConfig { max_message_size: Some(4 << 20), max_frame_size: Some(4 << 20), ..Default::default() };
    let (ws, _) = tungstenite::client::client_with_config(format!("ws://{addr}"), stream, Some(config)).ok()?;
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(20))).ok()?;
    Some(ws)
}

impl Net {
    fn emit(&self, e: Event) {
        let _ = self.events.send(e);
        (self.wake)();
    }

    /// Run until the app drops its end.
    fn run(mut self) {
        let mut next_try = Instant::now();
        loop {
            match self.cmds.try_recv() {
                Ok(Cmd::Connect(addr)) => {
                    self.pick(addr);
                    next_try = Instant::now();
                }
                Ok(Cmd::Discover) => drop(self.discover()),
                Ok(Cmd::Disconnect) => self.target = None,
                Ok(Cmd::Send(_) | Cmd::Holding) => {} // nobody to send it to
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            }
            let Some(addr) = self.target.filter(|_| Instant::now() >= next_try) else { continue };
            match self.connection(addr) {
                End::Lost => {
                    if self.asked && self.home == Some(addr) && std::mem::take(&mut self.told) {
                        self.emit(Event::Unreachable(addr));
                    }
                    next_try = Instant::now() + RETRY;
                    let moved = self.discover(); // the PC may have a new address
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
    }

    /// Ask the network who is there. Returns another address answering under the name of the PC
    /// we're after.
    fn discover(&mut self) -> Option<SocketAddr> {
        let udp = UdpSocket::bind("0.0.0.0:0").ok()?;
        udp.set_broadcast(true).ok()?;
        udp.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
        let _ = udp.send_to(DISCOVER, ("255.255.255.255", PORT));
        let until = Instant::now() + LOOK;
        let mut buf = [0; 256];
        let mut moved = None;
        while Instant::now() < until {
            let Ok((n, addr)) = udp.recv_from(&mut buf) else { continue };
            let Some(name) = buf[..n].strip_prefix(HERE) else { continue };
            let name = String::from_utf8_lossy(name).into_owned();
            let ours = self.saved.pcs.iter().find(|p| Some(p.addr) == self.home);
            if Some(addr) != self.home && ours.is_some_and(|p| p.name == name) {
                moved = Some(addr);
            }
            self.emit(Event::Found { name, addr });
        }
        moved
    }

    /// One connection, from dialling to the end of it.
    fn connection(&mut self, addr: SocketAddr) -> End {
        let Some(mut ws) = open(addr) else { return End::Lost };
        match self.sign_in(&mut ws, addr) {
            Ok(link) => {
                let end = self.session(&mut ws, link);
                if !matches!(end, End::Stop) {
                    self.emit(Event::Lost);
                }
                let _ = ws.close(None);
                let _ = ws.flush();
                end
            }
            Err(end) => end,
        }
    }

    /// The next message while signing in; the app can still call it off.
    fn expect(&mut self, ws: &mut Socket, wait: Duration, ping: bool) -> Result<ToTablet, End> {
        let until = Instant::now() + wait;
        let mut pinged = Instant::now();
        while Instant::now() < until {
            match self.cmds.try_recv() {
                Ok(Cmd::Disconnect) | Err(TryRecvError::Disconnected) => return Err(End::Stop),
                Ok(Cmd::Connect(addr)) => return Err(End::Switch(addr)),
                _ => {}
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
        send(ws, &ToPc::Hello { version: VERSION, device: self.saved.device, name: tablet_name(), nonce: mine })?;
        let ToTablet::Hello { version, pc, nonce, proof } = self.expect(ws, REPLY, true)? else { return Err(End::Lost) };
        if version != VERSION {
            self.emit(Event::Version { pc: version });
            return Err(End::Stop);
        }
        let known = self.saved.pcs.iter().find(|p| p.name == pc).map(|p| p.secret);
        let secret = match known {
            Some(secret) => match proof.map(|p| (p, Session::new(&Secret(secret), &nonce, &mine))) {
                Some((p, link)) if link.pc_proved(&p) => Secret(secret),
                Some(_) => {
                    if std::mem::take(&mut self.told) {
                        self.emit(Event::Unproven);
                    }
                    return Err(End::Lost);
                }
                // it says it has forgotten us: pair again only if the user asked for this PC
                None if self.asked => self.pair(ws)?,
                None => return Err(self.forgotten()),
            },
            None => self.pair(ws)?,
        };
        let link = Session::new(&secret, &nonce, &mine);
        send(ws, &ToPc::Auth(link.tablet_proof()))?;
        // no pings from here: after the proof the PC only takes sealed messages
        let ToTablet::AuthResult(ok) = self.expect(ws, REPLY, false)? else { return Err(End::Lost) };
        if !ok {
            return Err(self.forgotten());
        }
        self.saved.remember(SavedPc { name: pc.clone(), addr, secret: secret.0 });
        self.saved.save(&self.dir);
        (self.home, self.asked) = (Some(addr), false);
        self.emit(Event::Connected(pc));
        Ok(link)
    }

    fn forgotten(&mut self) -> End {
        self.emit(Event::Forgotten);
        End::Stop
    }

    fn pair(&mut self, ws: &mut Socket) -> Result<Secret, End> {
        let (mine, public) = Ephemeral::new();
        send(ws, &ToPc::PairCommit(commit(&public)))?;
        let ToTablet::PairKey(theirs) = self.expect(ws, REPLY, true)? else { return Err(End::Lost) };
        send(ws, &ToPc::PairReveal(public))?;
        let secret = mine.agree(&theirs).ok_or(End::Stop)?;
        self.emit(Event::Code(check_code(&secret, &public, &theirs)));
        let ToTablet::PairResult(ok) = self.expect(ws, ALLOW, true)? else { return Err(End::Lost) };
        if !ok {
            self.emit(Event::Denied);
            return Err(End::Stop);
        }
        Ok(secret)
    }

    /// Signed in: pass messages both ways until something ends it.
    fn session(&mut self, ws: &mut Socket, mut link: Session) -> End {
        let mut heard = Instant::now();
        let mut pinged = Instant::now();
        // what a finger is on, and when the screen last said it was still there
        let mut held: Vec<(PageId, Slot)> = Vec::new();
        let mut alive = Instant::now();
        loop {
            loop {
                let sent = match self.cmds.try_recv() {
                    Ok(Cmd::Send(m)) => {
                        match m {
                            ToPc::KeyDown { page, slot } => {
                                held.push((page, slot));
                                alive = Instant::now();
                            }
                            ToPc::KeyUp { page, slot } => held.retain(|k| *k != (page, slot)),
                            _ => {}
                        }
                        seal(ws, &mut link, &m)
                    }
                    Ok(Cmd::Holding) => {
                        alive = Instant::now();
                        Ok(())
                    }
                    Ok(Cmd::Disconnect) | Err(TryRecvError::Disconnected) => return End::Stop,
                    Ok(Cmd::Connect(addr)) => return End::Switch(addr),
                    Ok(Cmd::Discover) => Ok(()),
                    Err(TryRecvError::Empty) => break,
                };
                if let Err(end) = sent {
                    return end;
                }
            }
            // a screen that has stopped (app put away) can't report the finger lifting
            if alive.elapsed() >= STALL {
                for (page, slot) in held.drain(..) {
                    if let Err(end) = seal(ws, &mut link, &ToPc::KeyUp { page, slot }) {
                        return end;
                    }
                }
            }
            if pinged.elapsed() >= PING {
                pinged = Instant::now();
                // ours keeps the PC's keys held; the WebSocket one brings an answer back
                if seal(ws, &mut link, &ToPc::Ping).is_err() || ws.send(Message::Ping(Vec::new())).is_err() {
                    return End::Lost;
                }
            }
            match poll(ws) {
                Ok(Some(m)) => {
                    heard = Instant::now();
                    if let Some(m) = m {
                        self.emit(Event::Msg(m));
                    }
                }
                Ok(None) if heard.elapsed() >= DEAD => return End::Lost,
                Ok(None) => {}
                Err(end) => return end,
            }
        }
    }
}

/// What the PC shows when asking to allow this tablet.
fn tablet_name() -> String {
    if cfg!(target_os = "android") { "Android tablet".into() } else { "Star-Panel MFD (desktop)".into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_take_turns_between_home_and_a_new_address() {
        let (home, moved): (SocketAddr, SocketAddr) = ("10.0.0.2:1".parse().unwrap(), "10.0.0.3:1".parse().unwrap());
        assert_eq!(retry(home, home, Some(moved)), moved);
        assert_eq!(retry(moved, home, Some(moved)), home);
        assert_eq!(retry(home, home, None), home);
    }
}
