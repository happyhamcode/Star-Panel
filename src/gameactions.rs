//! The game's own action call (`TriggerGameAction`): a tablet button asks the game to do an action by
//! name, so it works even when the player has no key bound to it and the game needn't be in front.
//!
//! Used only when a person touched a button, never because telemetry changed. The game has it off
//! unless `server.game.telemetry.trigger.actions.enabled = 1` is in user.cfg; then (and for any action
//! the game doesn't list, or lists as holdable, or refuses) the caller presses the player's key instead.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::telemetry::pb::game_telemetry_service_client::GameTelemetryServiceClient;
use crate::telemetry::pb::{ListTriggerableActionsRequest, TriggerGameActionRequest, TriggerGameActionStatus};

const ENDPOINT: &str = "http://127.0.0.1:2942";
const REFRESH: Duration = Duration::from_secs(10);
/// A button press that the game hasn't answered by now is pressed as a key instead.
const ANSWER: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// the game did it: press nothing
    Sent,
    /// not done (not offered, off, or no answer): press the key
    Unavailable,
    /// the game answered no, with its status: press the key
    Refused(i32),
}

pub trait Tap: Send + Sync {
    fn tap(&self, action: &str) -> Outcome;
    /// the game would do it if asked: the button needs no key binding
    fn offers(&self, action: &str) -> bool;
}

#[derive(Clone, PartialEq, Debug)]
pub struct Listed {
    pub name: String,
    pub holdable: bool,
}

/// Only an action the game lists, and not one it lists as holdable: those are held with a key, for
/// as long as the finger is down.
fn usable(list: &[Listed], name: &str) -> bool {
    list.iter().any(|a| a.name == name && !a.holdable)
}

fn outcome(status: i32) -> Outcome {
    if status == TriggerGameActionStatus::Ok as i32 { Outcome::Sent } else { Outcome::Refused(status) }
}

/// What to ask, when it was asked, and where to answer.
type Job = (String, Instant, Sender<Outcome>);

/// Longest a call to the game may take: shorter than `ANSWER`, so the worker answers before the
/// caller gives up and presses the key.
const CALL: Duration = Duration::from_millis(300);

/// The caller has already pressed the key for it: running it now would do the action twice.
fn expired(sent: Instant) -> bool {
    sent.elapsed() >= ANSWER
}

/// Run a call on the worker's runtime; None if the game doesn't answer in time.
fn call<F: std::future::Future>(rt: &tokio::runtime::Runtime, f: F) -> Option<F::Output> {
    rt.block_on(async { tokio::time::timeout(CALL, f).await }).ok()
}

pub struct Actions {
    list: Arc<Mutex<Vec<Listed>>>,
    jobs: Mutex<Sender<Job>>,
}

impl Actions {
    /// `port_up`: the game has its telemetry port open (as telemetry::spawn is told).
    pub fn start(port_up: Arc<AtomicBool>) -> Arc<Actions> {
        let (jobs, rx) = channel();
        let list = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&list);
        std::thread::spawn(move || work(&shared, &port_up, &rx));
        Arc::new(Actions { list, jobs: Mutex::new(jobs) })
    }
}

impl Tap for Actions {
    fn offers(&self, action: &str) -> bool {
        usable(&self.list.lock().unwrap_or_else(|e| e.into_inner()), action)
    }

    fn tap(&self, action: &str) -> Outcome {
        if !usable(&self.list.lock().unwrap_or_else(|e| e.into_inner()), action) {
            return Outcome::Unavailable;
        }
        let (reply, answer) = channel();
        let sent = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).send((action.to_string(), Instant::now(), reply));
        sent.ok().and_then(|_| answer.recv_timeout(ANSWER).ok()).unwrap_or(Outcome::Unavailable)
    }
}

fn request<T>(msg: T) -> tonic::Request<T> {
    let mut r = tonic::Request::new(msg);
    if let Some(v) = crate::telemetry::passphrase().and_then(|p| format!("Bearer {p}").parse().ok()) {
        r.metadata_mut().insert("authorization", v);
    }
    r
}

fn work(list: &Mutex<Vec<Listed>>, port_up: &AtomicBool, jobs: &Receiver<Job>) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let set = |l: Vec<Listed>| *list.lock().unwrap_or_else(|e| e.into_inner()) = l;
    let mut client: Option<GameTelemetryServiceClient<tonic::transport::Channel>> = None;
    let mut listed = Instant::now() - REFRESH;
    loop {
        if !port_up.load(Ordering::Relaxed) {
            (client, listed) = (None, Instant::now() - REFRESH);
            set(Vec::new());
        } else {
            if client.is_none() {
                let endpoint = tonic::transport::Endpoint::from_static(ENDPOINT).connect_timeout(Duration::from_secs(2));
                client = rt.block_on(endpoint.connect()).ok().map(GameTelemetryServiceClient::new);
            }
            if let Some(c) = client.as_mut().filter(|_| listed.elapsed() >= REFRESH) {
                listed = Instant::now();
                match call(&rt, c.list_triggerable_actions(request(ListTriggerableActionsRequest {}))) {
                    Some(Ok(r)) => set(r.into_inner().actions.into_iter().map(|a| Listed { name: a.action_name, holdable: a.holdable }).collect()),
                    _ => {
                        // off in the game, locked, hung or gone: no list means keys
                        set(Vec::new());
                        client = None;
                    }
                }
            }
        }
        match jobs.recv_timeout(Duration::from_millis(100)) {
            Ok((name, sent, reply)) => {
                let mut done = Outcome::Unavailable;
                if let Some(c) = client.as_mut().filter(|_| !expired(sent)) {
                    done = match call(&rt, c.trigger_game_action(request(TriggerGameActionRequest { action_name: name, hold_ms: None }))) {
                        Some(Ok(r)) => outcome(r.into_inner().status),
                        Some(Err(_)) => Outcome::Unavailable,
                        // sent, no answer: the game may well have done it, and pressing the key too would do it twice
                        None => Outcome::Sent,
                    };
                }
                let _ = reply.send(done);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(name: &str, holdable: bool) -> Listed {
        Listed { name: name.into(), holdable }
    }

    #[test]
    fn usable_only_for_listed_actions_that_are_not_holdable() {
        let list = [listed("v_lights", false), listed("v_invoke_ping", true)];
        assert!(usable(&list, "v_lights"));
        assert!(!usable(&list, "v_invoke_ping"), "held with a key");
        assert!(!usable(&list, "v_eject"), "not listed");
        assert!(!usable(&[], "v_lights"), "the call is off");
    }

    #[test]
    fn only_status_ok_counts_as_sent() {
        use TriggerGameActionStatus as S;
        assert_eq!(outcome(S::Ok as i32), Outcome::Sent);
        for s in [S::Unspecified, S::UnknownAction, S::MapInactive, S::RateLimited, S::Failed, S::HoldNotAllowed, S::Filtered] {
            assert_eq!(outcome(s as i32), Outcome::Refused(s as i32), "{s:?}");
        }
        assert_eq!(outcome(99), Outcome::Refused(99));
    }

    #[test]
    fn a_job_the_caller_has_given_up_on_is_not_run() {
        assert!(!expired(Instant::now()));
        assert!(expired(Instant::now().checked_sub(ANSWER + Duration::from_millis(1)).unwrap()));
    }

    #[test]
    fn a_call_that_hangs_is_cut_off() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let t = Instant::now();
        assert!(call(&rt, async { tokio::time::sleep(Duration::from_secs(30)).await }).is_none());
        assert!(t.elapsed() < ANSWER, "the worker must answer before the caller gives up");
        assert_eq!(call(&rt, async { 7 }), Some(7));
    }

    #[test]
    fn nothing_listed_means_no_call_and_no_waiting() {
        let a = Actions::start(Arc::new(AtomicBool::new(false)));
        let t = Instant::now();
        assert_eq!(a.tap("v_lights"), Outcome::Unavailable);
        assert!(t.elapsed() < Duration::from_millis(100));
    }
}
