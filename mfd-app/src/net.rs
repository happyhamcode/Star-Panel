//! The tablet's side of the conversation, on its own thread: find the PC, pair, sign in, keep the
//! connection alive, and come back after it drops. The screens only see `Cmd` and `Event`.

use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use mfd_proto::pairing::{check_code, commit, mac, Ephemeral, Secret, DISCOVER, HERE};
use mfd_proto::{decode, encode, PageId, Slot, ToPc, ToTablet, PORT, VERSION};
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
        let target = saved.pcs.first().map(|p| p.addr);
        Net { dir, saved, cmds, events, wake: Box::new(wake), target, lost: false }.run();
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
    target: Option<SocketAddr>,
    /// the last connection dropped: keep trying, and look for the PC at a new address
    lost: bool,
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

fn open(addr: SocketAddr) -> Option<Socket> {
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    let _ = stream.set_nodelay(true); // a key press shouldn't wait to be bundled
    let (ws, _) = tungstenite::client(format!("ws://{addr}"), stream).ok()?;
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
                    (self.target, self.lost, next_try) = (Some(addr), false, Instant::now());
                }
                Ok(Cmd::Discover) => self.discover(),
                Ok(Cmd::Disconnect) => self.target = None,
                Ok(Cmd::Send(_) | Cmd::Holding) => {} // nobody to send it to
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(20)),
            }
            let Some(addr) = self.target.filter(|_| Instant::now() >= next_try) else { continue };
            match self.connection(addr) {
                End::Lost => {
                    self.lost = true;
                    next_try = Instant::now() + RETRY;
                    self.discover(); // the PC may have a new address
                }
                End::Stop => (self.target, self.lost) = (None, false),
                End::Switch(addr) => (self.target, self.lost, next_try) = (Some(addr), false, Instant::now()),
            }
        }
    }

    /// Ask the network who is there. A PC we know, seen at a new address while we're trying to get
    /// back to it, becomes the one to try.
    fn discover(&mut self) {
        let Ok(udp) = UdpSocket::bind("0.0.0.0:0") else { return };
        if udp.set_broadcast(true).is_err() || udp.set_read_timeout(Some(Duration::from_millis(200))).is_err() {
            return;
        }
        let _ = udp.send_to(DISCOVER, ("255.255.255.255", PORT));
        let until = Instant::now() + LOOK;
        let mut buf = [0; 128];
        while Instant::now() < until {
            let Ok((n, addr)) = udp.recv_from(&mut buf) else { continue };
            let Some(name) = buf[..n].strip_prefix(HERE) else { continue };
            let name = String::from_utf8_lossy(name).into_owned();
            let current = self.saved.pcs.iter().find(|p| Some(p.addr) == self.target);
            if self.lost && current.is_some_and(|p| p.name == name) {
                self.target = Some(addr);
            }
            self.emit(Event::Found { name, addr });
        }
    }

    /// One connection, from dialling to the end of it.
    fn connection(&mut self, addr: SocketAddr) -> End {
        let Some(mut ws) = open(addr) else { return End::Lost };
        match self.sign_in(&mut ws, addr) {
            Ok(()) => {
                let end = self.session(&mut ws);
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
    fn expect(&mut self, ws: &mut Socket, wait: Duration) -> Result<ToTablet, End> {
        let until = Instant::now() + wait;
        let mut pinged = Instant::now();
        while Instant::now() < until {
            match self.cmds.try_recv() {
                Ok(Cmd::Disconnect) | Err(TryRecvError::Disconnected) => return Err(End::Stop),
                Ok(Cmd::Connect(addr)) => return Err(End::Switch(addr)),
                _ => {}
            }
            if pinged.elapsed() >= PING {
                pinged = Instant::now();
                send(ws, &ToPc::Ping)?;
            }
            if let Some(Some(m)) = poll(ws)? {
                return Ok(m);
            }
        }
        Err(End::Lost)
    }

    fn sign_in(&mut self, ws: &mut Socket, addr: SocketAddr) -> Result<(), End> {
        send(ws, &ToPc::Hello { version: VERSION, device: self.saved.device, name: tablet_name() })?;
        let ToTablet::Hello { version, pc, nonce, paired } = self.expect(ws, REPLY)? else { return Err(End::Lost) };
        if version != VERSION {
            self.emit(Event::Version { pc: version });
            return Err(End::Stop);
        }
        let known = self.saved.pcs.iter().find(|p| p.name == pc).map(|p| p.secret);
        let secret = match known {
            Some(secret) if paired => Secret(secret),
            Some(_) => return Err(self.forgotten(&pc)),
            None => self.pair(ws)?,
        };
        send(ws, &ToPc::Auth(mac(&secret, &nonce)))?;
        let ToTablet::AuthResult(ok) = self.expect(ws, REPLY)? else { return Err(End::Lost) };
        if !ok {
            return Err(self.forgotten(&pc));
        }
        self.saved.remember(SavedPc { name: pc.clone(), addr, secret: secret.0 });
        self.saved.save(&self.dir);
        self.lost = false;
        self.emit(Event::Connected(pc));
        Ok(())
    }

    fn forgotten(&mut self, pc: &str) -> End {
        self.saved.pcs.retain(|p| p.name != pc);
        self.saved.save(&self.dir);
        self.emit(Event::Forgotten);
        End::Stop
    }

    fn pair(&mut self, ws: &mut Socket) -> Result<Secret, End> {
        let (mine, public) = Ephemeral::new();
        send(ws, &ToPc::PairCommit(commit(&public)))?;
        let ToTablet::PairKey(theirs) = self.expect(ws, REPLY)? else { return Err(End::Lost) };
        send(ws, &ToPc::PairReveal(public))?;
        let secret = mine.agree(&theirs).ok_or(End::Stop)?;
        self.emit(Event::Code(check_code(&secret, &public, &theirs)));
        let ToTablet::PairResult(ok) = self.expect(ws, ALLOW)? else { return Err(End::Lost) };
        if !ok {
            self.emit(Event::Denied);
            return Err(End::Stop);
        }
        Ok(secret)
    }

    /// Signed in: pass messages both ways until something ends it.
    fn session(&mut self, ws: &mut Socket) -> End {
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
                        send(ws, &m)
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
                    if let Err(end) = send(ws, &ToPc::KeyUp { page, slot }) {
                        return end;
                    }
                }
            }
            if pinged.elapsed() >= PING {
                pinged = Instant::now();
                // ours keeps the PC's keys held; the WebSocket one brings an answer back
                if send(ws, &ToPc::Ping).is_err() || ws.send(Message::Ping(Vec::new())).is_err() {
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
