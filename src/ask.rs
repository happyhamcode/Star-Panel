//! ASK: a question from the tablet, answered from Melfina's cited notes (a separate program of the
//! player's own, run as is) and, when a model is set up, put into words by it.
//!
//! Only the question and Melfina's passages leave the PC for the model: no ship, name, place or
//! session. With no model (or when it fails) Melfina's own short answer is shown instead.
//! Off until `ask.json` in the config folder says `"enabled": true`.

use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

const MELFINA_WAIT: Duration = Duration::from_secs(30);
const MODEL_WAIT: Duration = Duration::from_secs(25);
/// The most of Melfina's passages sent on (a model call is billed or limited by size).
const EVIDENCE_MAX: usize = 12_000;
const QUESTION_MAX: usize = 300;

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// the Melfina program: a name on the PATH or a full path
    pub melfina: String,
    /// "gemini", "openai" (any OpenAI-compatible endpoint, set `endpoint`), or "none" (Melfina's own short answer)
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    /// the key; left empty, it is read from the environment variable STAR_PANEL_ASK_KEY
    pub key: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: false, melfina: "melfina".into(), provider: "gemini".into(), model: "gemini-2.5-flash".into(), endpoint: String::new(), key: String::new() }
    }
}

impl Config {
    pub fn load() -> Config {
        std::fs::read_to_string(crate::dirs::config().join("ask.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn key(&self) -> String {
        if self.key.is_empty() { std::env::var("STAR_PANEL_ASK_KEY").unwrap_or_default() } else { self.key.clone() }
    }
}

/// What the tablet is told.
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    /// a model put it into words (otherwise it is Melfina's own short answer, or a message)
    pub ai: bool,
    /// false: no answer, `text` says why
    pub ok: bool,
}

fn no(text: impl Into<String>) -> Reply {
    Reply { text: text.into(), ai: false, ok: false }
}

pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

/// (system, user) for the model: the rules, then the question and the passages.
fn prompt(question: &str, evidence: &str) -> (String, String) {
    let system = "You answer a Star Citizen pilot's question for a quick look at a tablet. Use only the passages you are given. \
                  Reply in at most three short sentences, with the numbers or names asked for, and put the source page in brackets. \
                  If the passages do not answer it, say you don't know. Never make up numbers.";
    (system.into(), format!("Question: {question}\n\nPassages:\n{evidence}"))
}

fn request(cfg: &Config, system: &str, user: &str) -> Result<Request, String> {
    let key = cfg.key();
    match cfg.provider.as_str() {
        "gemini" => {
            if key.is_empty() {
                return Err("no key (set \"key\" in ask.json)".into());
            }
            Ok(Request {
                url: format!("https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent", cfg.model),
                headers: vec![("x-goog-api-key".into(), key)],
                body: json!({
                    "systemInstruction": { "parts": [{ "text": system }] },
                    "contents": [{ "role": "user", "parts": [{ "text": user }] }],
                    "generationConfig": { "maxOutputTokens": 300, "temperature": 0.2 },
                }),
            })
        }
        "openai" => {
            if cfg.endpoint.is_empty() {
                return Err("no endpoint (set \"endpoint\" in ask.json)".into());
            }
            let headers = if key.is_empty() { vec![] } else { vec![("Authorization".to_string(), format!("Bearer {key}"))] };
            Ok(Request {
                url: format!("{}/chat/completions", cfg.endpoint.trim_end_matches('/')),
                headers,
                body: json!({
                    "model": cfg.model,
                    "messages": [{ "role": "system", "content": system }, { "role": "user", "content": user }],
                    "max_tokens": 300,
                    "temperature": 0.2,
                }),
            })
        }
        other => Err(format!("unknown provider \"{other}\"")),
    }
}

fn text_of(provider: &str, reply: &Value) -> Option<String> {
    let at = if provider == "gemini" { "/candidates/0/content/parts/0/text" } else { "/choices/0/message/content" };
    reply.pointer(at).and_then(Value::as_str).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// The question as it is passed on: trimmed, not an option for Melfina, not long.
fn clean(question: &str) -> String {
    question.trim().trim_start_matches('-').trim().chars().take(QUESTION_MAX).collect()
}

fn cap(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Answer a question. `melfina` runs the program with these arguments, `call` sends a model request.
pub fn answer(cfg: &Config, question: &str, melfina: &dyn Fn(&[&str]) -> Result<String, String>, call: &dyn Fn(&Request) -> Result<Value, String>) -> Reply {
    if !cfg.enabled {
        return no("ASK is off. Turn it on in ask.json in Star-Panel's config folder.");
    }
    let q = clean(question);
    if q.is_empty() {
        return no("Ask something.");
    }
    let short = || melfina(&["sc", "--discord", &q]);
    if cfg.provider == "none" {
        return short().map(|text| Reply { text, ai: false, ok: true }).unwrap_or_else(no);
    }
    let evidence = match melfina(&["sc", &q]) {
        Ok(e) => e,
        Err(e) => return no(e),
    };
    let (system, user) = prompt(&q, cap(&evidence, EVIDENCE_MAX));
    let said = request(cfg, &system, &user).and_then(|r| call(&r)).and_then(|v| text_of(&cfg.provider, &v).ok_or_else(|| "the model sent nothing".to_string()));
    match said {
        Ok(text) => Reply { text, ai: true, ok: true },
        // the model is down, out of free calls or not set up: Melfina's own answer still stands
        Err(why) => match short() {
            Ok(text) => Reply { text: format!("{text}\n(no model: {why})"), ai: false, ok: true },
            Err(e) => no(format!("{e} (no model: {why})")),
        },
    }
}

/// Run the Melfina program and return what it printed.
fn run(exe: &str, args: &[&str]) -> Result<String, String> {
    let (exe, args): (String, Vec<String>) = (exe.into(), args.iter().map(|a| a.to_string()).collect());
    let (tx, rx) = mpsc::channel();
    // ponytail: a Melfina that hangs is left to finish on its own thread; the answer gives up after 30 s
    std::thread::spawn(move || {
        let mut c = Command::new(exe);
        c.args(args);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
        let _ = tx.send(c.output());
    });
    match rx.recv_timeout(MELFINA_WAIT) {
        Ok(Ok(o)) if o.status.success() => {
            let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if out.is_empty() { Err("Melfina found nothing.".into()) } else { Ok(out) }
        }
        Ok(Ok(_)) => Err("Melfina failed on that question.".into()),
        Ok(Err(_)) => Err("Melfina isn't there: set \"melfina\" in ask.json to its path.".into()),
        Err(_) => Err("Melfina took too long.".into()),
    }
}

fn post(r: &Request) -> Result<Value, String> {
    let mut req = ureq::AgentBuilder::new().timeout(MODEL_WAIT).build().post(&r.url);
    for (k, v) in &r.headers {
        req = req.set(k, v);
    }
    // the error says what happened, never the request (it holds the key)
    match req.send_json(r.body.clone()) {
        Ok(resp) => resp.into_json().map_err(|_| "the model's answer was unreadable".to_string()),
        Err(ureq::Error::Status(code, _)) => Err(format!("the model said HTTP {code}")),
        Err(_) => Err("could not reach the model".into()),
    }
}

/// The real thing: the config on disk, the Melfina program, the network.
pub fn ask(question: &str) -> Reply {
    let cfg = Config::load();
    answer(&cfg, question, &|args| run(&cfg.melfina, args), &post)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn on(provider: &str) -> Config {
        Config { enabled: true, provider: provider.into(), key: "SECRET".into(), endpoint: "http://llm.example/v1/".into(), ..Default::default() }
    }

    /// Melfina stand-in: the evidence for `sc <q>`, a short line for `sc --discord <q>`; records what it was asked.
    fn melfina(log: &RefCell<Vec<String>>) -> impl Fn(&[&str]) -> Result<String, String> + '_ {
        move |args| {
            log.borrow_mut().push(args.join(" "));
            Ok(if args[1] == "--discord" { "Caterpillar: 576 SCU".into() } else { "[1] Caterpillar cargo 576 SCU (https://starcitizen.tools/Caterpillar)".into() })
        }
    }

    fn model_says(text: &'static str) -> impl Fn(&Request) -> Result<Value, String> {
        move |r| Ok(if r.url.contains("generativelanguage") { json!({"candidates":[{"content":{"parts":[{"text": text}]}}]}) } else { json!({"choices":[{"message":{"content": text}}]}) })
    }

    #[test]
    fn it_is_off_until_it_is_turned_on_and_asks_nothing() {
        let log = RefCell::new(vec![]);
        let r = answer(&Config::default(), "cargo of a caterpillar", &melfina(&log), &model_says("x"));
        assert!(!r.ok && r.text.contains("ask.json"));
        assert!(log.borrow().is_empty());
    }

    #[test]
    fn the_model_gets_only_the_question_and_the_passages() {
        let (s, u) = prompt("cargo of a caterpillar", "[1] 576 SCU");
        assert!(s.contains("Use only the passages"));
        assert_eq!(u, "Question: cargo of a caterpillar\n\nPassages:\n[1] 576 SCU");
    }

    #[test]
    fn a_model_answer_is_marked_as_one() {
        let log = RefCell::new(vec![]);
        for p in ["gemini", "openai"] {
            let r = answer(&on(p), "cargo of a caterpillar", &melfina(&log), &model_says("  576 SCU [Caterpillar]  "));
            assert_eq!(r, Reply { text: "576 SCU [Caterpillar]".into(), ai: true, ok: true }, "{p}");
        }
    }

    #[test]
    fn gemini_gets_the_key_in_a_header_and_never_in_the_address_or_body() {
        let r = request(&on("gemini"), "sys", "user").unwrap();
        assert_eq!(r.headers, vec![("x-goog-api-key".to_string(), "SECRET".to_string())]);
        assert!(!r.url.contains("SECRET") && !r.body.to_string().contains("SECRET"));
        assert!(r.url.ends_with("/models/gemini-2.5-flash:generateContent"));
        assert_eq!(request(&Config { key: String::new(), ..on("gemini") }, "s", "u").err().as_deref().map(|e| e.contains("no key")), Some(true));
    }

    #[test]
    fn an_openai_style_endpoint_is_joined_without_a_double_slash_and_a_key_is_optional() {
        let r = request(&on("openai"), "sys", "user").unwrap();
        assert_eq!(r.url, "http://llm.example/v1/chat/completions");
        assert_eq!(r.headers[0].1, "Bearer SECRET");
        assert_eq!(request(&Config { key: String::new(), ..on("openai") }, "s", "u").unwrap().headers.len(), 0);
        assert!(request(&Config { endpoint: String::new(), ..on("openai") }, "s", "u").is_err());
        assert!(request(&on("carrier-pigeon"), "s", "u").is_err());
    }

    #[test]
    fn when_the_model_fails_melfinas_own_answer_is_shown_and_says_why() {
        let log = RefCell::new(vec![]);
        let r = answer(&on("gemini"), "cargo of a caterpillar", &melfina(&log), &|_| Err("the model said HTTP 429".into()));
        assert!(r.ok && !r.ai);
        assert!(r.text.starts_with("Caterpillar: 576 SCU") && r.text.contains("HTTP 429"), "{}", r.text);
        assert!(!r.text.contains("SECRET"));
    }

    #[test]
    fn a_reply_with_no_text_counts_as_a_failure_of_the_model() {
        let log = RefCell::new(vec![]);
        let r = answer(&on("gemini"), "q", &melfina(&log), &|_| Ok(json!({"candidates":[]})));
        assert!(r.ok && !r.ai && r.text.contains("sent nothing"));
    }

    #[test]
    fn with_no_provider_only_melfinas_short_answer_is_asked_for_and_nothing_is_sent_out() {
        let log = RefCell::new(vec![]);
        let r = answer(&on("none"), "cargo of a caterpillar", &melfina(&log), &|_| panic!("no call goes out"));
        assert_eq!(r, Reply { text: "Caterpillar: 576 SCU".into(), ai: false, ok: true });
        assert_eq!(*log.borrow(), vec!["sc --discord cargo of a caterpillar".to_string()]);
    }

    #[test]
    fn a_missing_melfina_is_said_plainly_and_no_model_call_is_made() {
        let r = answer(&on("gemini"), "q", &|_| Err("Melfina isn't there".into()), &|_| panic!("no call goes out"));
        assert_eq!(r, no("Melfina isn't there"));
    }

    #[test]
    fn questions_are_cleaned_and_passages_capped_on_a_character_boundary() {
        assert_eq!(clean("  --help  "), "help");
        assert_eq!(clean(&"x".repeat(1000)).len(), QUESTION_MAX);
        assert_eq!(clean("   "), "");
        let s = "é".repeat(10);
        assert_eq!(cap(&s, 5), "éé");
        assert_eq!(cap("abc", 99), "abc");
        let log = RefCell::new(vec![]);
        assert!(!answer(&on("gemini"), "  ", &melfina(&log), &model_says("x")).ok);
    }

    #[test]
    fn the_key_can_come_from_the_environment_when_the_file_has_none() {
        assert_eq!(Config { key: "a".into(), ..Default::default() }.key(), "a");
        let cfg: Config = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert!(cfg.enabled && cfg.provider == "gemini" && cfg.melfina == "melfina");
    }
}
