//! The app's networking against the real PC program (`cargo build --no-default-features` first).

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use mfd_app::net::{spawn, Cmd, Event};
use mfd_proto::{PageId, Slot, ToPc, ToTablet};

struct Pc {
    child: Child,
    out: Receiver<String>,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mfd-app-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The PC program, saying yes to any tablet that asks.
fn pc(port: u16, config: &Path) -> Pc {
    let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/star-panel");
    let mut child = Command::new(&bin)
        .args(["--tablet", "--demo", "--port", &port.to_string()])
        .env("XDG_CONFIG_HOME", config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{}: {e}", bin.display()));
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, out) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with("Allow ") {
                let _ = writeln!(stdin, "y");
            }
            let _ = tx.send(line);
        }
    });
    let pc = Pc { child, out };
    assert!(pc.out.recv_timeout(Duration::from_secs(10)).unwrap().contains("tablet server"));
    pc
}

fn until(events: &Receiver<Event>, what: &str, mut is: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    loop {
        let e = events.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("no {what}; got {}", seen.len()));
        let done = is(&e);
        seen.push(e);
        if done {
            return seen;
        }
    }
}

fn app(dir: &Path) -> (Sender<Cmd>, Receiver<Event>) {
    spawn(dir.to_path_buf(), || {})
}

fn connected(e: &Event) -> bool {
    matches!(e, Event::Connected(_))
}

fn addr(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

#[test]
fn pairs_then_reconnects_without_a_code() {
    let (port, config, dir) = (free_port(), folder("pair-pc"), folder("pair-app"));
    let server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    let seen = until(&events, "connected", connected);
    assert!(seen.iter().any(|e| matches!(e, Event::Code(c) if c.len() == 4)));
    until(&events, "a page", |e| matches!(e, Event::Msg(ToTablet::Page { .. })));
    cmd.send(Cmd::Send(ToPc::SetAuto(false))).unwrap();
    cmd.send(Cmd::Send(ToPc::SelectPage(PageId::Startup))).unwrap();
    cmd.send(Cmd::Send(ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) })).unwrap();
    cmd.send(Cmd::Send(ToPc::KeyUp { page: PageId::Startup, slot: Slot(0) })).unwrap();
    let mut presses = Vec::new();
    while presses.len() < 2 {
        let line = server.out.recv_timeout(Duration::from_secs(5)).expect("the PC never pressed the key");
        if line.starts_with("press") || line.starts_with("release") {
            presses.push(line);
        }
    }
    drop((cmd, events));

    let (_cmd, events) = app(&dir); // a fresh start connects by itself
    let seen = until(&events, "connected again", connected);
    assert!(!seen.iter().any(|e| matches!(e, Event::Code(_))));
}

#[test]
fn a_lost_pc_is_found_again() {
    let (port, config, dir) = (free_port(), folder("lost-pc"), folder("lost-app"));
    let server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    until(&events, "connected", connected);
    drop(server);
    until(&events, "lost", |e| matches!(e, Event::Lost));
    let _server = pc(port, &config);
    until(&events, "reconnected", connected);
}

#[test]
fn a_pc_that_forgot_us_is_not_retried() {
    let (port, config, dir) = (free_port(), folder("forgot-pc"), folder("forgot-app"));
    let server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    until(&events, "connected", connected);
    let saved = std::fs::read(dir.join("pcs.json")).unwrap();
    drop(server);
    std::fs::remove_file(config.join("star-panel/tablets.json")).expect("the PC's paired list");
    let _server = pc(port, &config);
    until(&events, "forgotten", |e| matches!(e, Event::Forgotten));
    // anyone can claim to have forgotten us: the secret stays until a new pairing succeeds
    assert_eq!(std::fs::read(dir.join("pcs.json")).unwrap(), saved);
    while let Ok(e) = events.recv_timeout(Duration::from_secs(5)) {
        assert!(!matches!(e, Event::Code(_) | Event::Connected(_) | Event::Forgotten), "it tried again");
    }
    // asked to, it pairs afresh
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    let seen = until(&events, "paired again", connected);
    assert!(seen.iter().any(|e| matches!(e, Event::Code(_))));
}

#[test]
fn a_damaged_saved_file_starts_fresh() {
    let (port, config, dir) = (free_port(), folder("bad-pc"), folder("bad-app"));
    std::fs::write(dir.join("pcs.json"), "{not json").unwrap();
    let _server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    let seen = until(&events, "connected", connected);
    assert!(seen.iter().any(|e| matches!(e, Event::Code(_))));
}

/// The screen stops being drawn (app in the background) while a finger was on a button.
#[test]
fn a_held_key_is_let_go_when_the_screens_go_quiet() {
    let (port, config, dir) = (free_port(), folder("quiet-pc"), folder("quiet-app"));
    let server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    until(&events, "a page", |e| matches!(e, Event::Msg(ToTablet::Page { .. })));
    cmd.send(Cmd::Send(ToPc::SetAuto(false))).unwrap();
    cmd.send(Cmd::Send(ToPc::SelectPage(PageId::Startup))).unwrap();
    cmd.send(Cmd::Send(ToPc::KeyDown { page: PageId::Startup, slot: Slot(0) })).unwrap();
    let line = |wait: u64| server.out.recv_timeout(Duration::from_millis(wait)).ok().filter(|l| l.starts_with("press") || l.starts_with("release"));
    let wait_for = |what: &str, ms: u64| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if line(100).is_some_and(|l| l.starts_with(what)) {
                return true;
            }
        }
        false
    };
    assert!(wait_for("press", 5000));
    for _ in 0..15 {
        cmd.send(Cmd::Holding).unwrap(); // still being drawn: stays down
        assert!(!wait_for("release", 100), "let go while the screen was alive");
    }
    assert!(wait_for("release", 2000), "still held");
}

/// Someone else on the network answering under our PC's name gets no proof out of us, and can't
/// make us drop what we know about the real one.
#[test]
fn a_pc_that_cannot_prove_itself_is_told_nothing() {
    use mfd_proto::{decode, encode};
    let (port, config, dir) = (free_port(), folder("fake-pc"), folder("fake-app"));
    let server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    let seen = until(&events, "connected", connected);
    let Some(Event::Connected(name)) = seen.last() else { unreachable!() };
    let name = name.clone();
    cmd.send(Cmd::Disconnect).unwrap();
    drop(server);
    let saved = std::fs::read(dir.join("pcs.json")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let fake = listener.local_addr().unwrap();
    let (got, heard) = mpsc::channel();
    std::thread::spawn(move || {
        let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        let _hello = ws.read().unwrap();
        let hello = ToTablet::Hello { version: mfd_proto::VERSION, pc: name, nonce: [1; 32], proof: Some([0; 32]) };
        ws.send(tungstenite::Message::Binary(encode(&hello))).unwrap();
        while let Ok(m) = ws.read() {
            if let tungstenite::Message::Binary(b) = m {
                let _ = got.send(decode::<ToPc>(&b));
            }
        }
    });
    cmd.send(Cmd::Connect(fake)).unwrap();
    until(&events, "unproven", |e| matches!(e, Event::Unproven));
    while let Ok(m) = heard.recv_timeout(Duration::from_secs(1)) {
        assert!(matches!(m, Ok(ToPc::Ping)), "told it {m:?}");
    }
    assert_eq!(std::fs::read(dir.join("pcs.json")).unwrap(), saved);
}

#[test]
fn an_address_that_does_not_answer_is_reported() {
    let (_cmd, events) = {
        let (cmd, events) = app(&folder("nobody-app"));
        cmd.send(Cmd::Connect(addr(free_port()))).unwrap();
        (cmd, events)
    };
    until(&events, "unreachable", |e| matches!(e, Event::Unreachable(_)));
}

/// A question goes to the real PC program, which runs a stand-in for the Melfina program and sends the
/// answer back (no model: its own short answer).
#[cfg(unix)]
#[test]
fn a_question_is_answered_from_the_melfina_program() {
    use std::os::unix::fs::PermissionsExt;
    let (port, config, dir) = (free_port(), folder("ask-pc"), folder("ask-app"));
    let fake = dir.join("melfina");
    std::fs::write(&fake, "#!/bin/sh\necho \"Caterpillar: 576 SCU ($2)\"\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(config.join("star-panel")).unwrap();
    let ask = format!(r#"{{"enabled": true, "provider": "none", "melfina": {:?}}}"#, fake.display().to_string());
    std::fs::write(config.join("star-panel/ask.json"), ask).unwrap();
    let _server = pc(port, &config);
    let (cmd, events) = app(&dir);
    cmd.send(Cmd::Connect(addr(port))).unwrap();
    until(&events, "connected", connected);
    cmd.send(Cmd::Send(ToPc::Ask("cargo of a caterpillar".into()))).unwrap();
    let seen = until(&events, "an answer", |e| matches!(e, Event::Msg(ToTablet::Answer { .. })));
    match seen.last() {
        Some(Event::Msg(ToTablet::Answer { question, text, ai, ok })) => {
            assert_eq!(question, "cargo of a caterpillar");
            assert_eq!(text, "Caterpillar: 576 SCU (--discord)");
            assert!(*ok && !*ai);
        }
        other => panic!("{other:?}"),
    }
}
