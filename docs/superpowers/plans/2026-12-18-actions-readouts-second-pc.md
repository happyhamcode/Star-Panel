# Game actions, readouts, second PC Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:executing-plans. Steps use checkboxes.

**Goal:** Tablet buttons send the game's own action call (keys as fallback), a SYSTEMS page, more readouts, and a second PC showing the game PC's data.

**Architecture:** `gameactions.rs` wraps the two new RPCs; the tablet deck asks it before pressing keys. The tablet server gains a Feed message so a paired Star-Panel on another PC can mirror `Live`.

**Tech Stack:** Rust, tonic (client), tungstenite, mfd-proto (postcard), egui.

**Spec:** docs/superpowers/specs/2026-12-18-actions-readouts-second-pc-design.md

## Global Constraints
- GPL-3.0-only; copy nothing from CIG's repo, facts only.
- Nothing sent to the game unless a person touched a button. Never eject / emergency exit / self-destruct.
- Holdable actions use key presses. Without the game's call enabled, behaviour is unchanged.
- Commands need `--no-default-features` on this box. No new clippy warnings (baseline 44). Windows CI must pass.
- Commit trailer on every commit: `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_014ekHtseXftMBK6Hb67EEpi`. Branch `tablet-mfd`; no push unless asked.

## Review Focus
1. The game answers `FILTERED`, `RATE_LIMITED`, `UNKNOWN_ACTION` or the call is off: no key is pressed twice, and a refusal is not shown as success.
2. A touch on a holdable action still holds a key for as long as the finger is down.
3. Auto page switching or telemetry changes never trigger an action.
4. An unpaired PC asking for the feed gets nothing; a dropped link shows the second PC as "no game", never stale as live.
5. The feed carries no passphrase or secret.

### Task 1: The game's action call
**Files:** Modify `proto/telemetry.proto`, `build.rs` only if needed, `src/main.rs` (`mod gameactions;`); Create `src/gameactions.rs`.
**Interfaces:** Produces `pub enum Outcome { Sent, Unavailable }`; `pub trait Tap: Send + Sync { fn tap(&self, action: &str) -> Outcome; }`; `pub struct Actions` (`Actions::start(port_up: Arc<AtomicBool>) -> Arc<Actions>`, implements `Tap`); pure `fn usable(list: &[Listed], name: &str) -> bool` and `fn outcome(status: i32) -> Outcome`.
- [ ] Test first: `usable_only_for_listed_actions_that_are_not_holdable`, `only_status_ok_counts_as_sent`.
- [ ] Add the RPCs and messages to proto/telemetry.proto (action_name=1, hold_ms=2, status=1, message=2, category=2, holdable=3, actions=1; statuses 0-7).
- [ ] Implement `Actions`: own thread with a current-thread runtime like `telemetry::spawn`; while `port_up`, connect to 127.0.0.1:2942, refresh `ListTriggerableActions` every 10 s with the passphrase header; `tap` sends a command over a channel and waits at most 500 ms for the reply, else `Unavailable`.
- [ ] `cargo test --no-default-features`, commit `feat: the game's own action call`.

### Task 2: The tablet asks the game first
**Files:** Modify `src/opendeck/tablet/mod.rs` (Options gains `tap: Option<Arc<dyn Tap>>`), `deck.rs`, `src/main.rs` (`serve_tablet`), `src/tablet_ui.rs`.
**Interfaces:** Consumes `Tap`, `Outcome`. `VirtualDeck::new(input, tap: Option<Arc<dyn Tap>>)`.
- [ ] Tests in deck.rs: `a_tap_the_game_accepts_presses_no_key`, `a_tap_the_game_refuses_falls_back_to_the_key`, `no_tap_handle_presses_keys_as_before`.
- [ ] In `key_down`, after the Flight-ready rule: `if tap.is_some_and(|t| t.tap(game_action) == Sent) { return }` (voice line still said). Demo mode: a `Print` tap that prints `trigger <action>`.
- [ ] Wire `Actions::start` in `serve_tablet` (with the port-up flag the program already has) and in `TabletUi::load`.
- [ ] Full suite, commit `feat: tablet buttons use the game's action call`.

### Task 3: SYSTEMS page
**Files:** Modify `mfd-proto/src/lib.rs` (`PageId::Systems`, id "systems", label "SYSTEMS", `ALL` has 10), `src/opendeck.rs` (new `SHIP_FUNCS` rows), `src/opendeck/tablet/deck.rs` (`keys_of` for Systems), mfd-app tabs (count-driven).
**Interfaces:** Produces the ten-page `PageId::ALL`.
- [ ] Tests: `systems_page_has_buttons_only_and_at_most_13`, `no_dangerous_action_is_on_any_page` (no `v_eject`, `v_emergency_exit`, `v_self_destruct` in any tablet page), proto round-trip with the new page.
- [ ] Rows (setting, title, action, Show::Tap): ports lock/unlock, doors open/close/lock/unlock, remote turret 1-3, advanced HUD toggle, scan trigger, qdrive engage, loading-area request, salvage focus fracture/disintegrate; 13 kept.
- [ ] Keycap fallback: a button with no picture is drawn as text on a plain tile (check `Icons`).
- [ ] Update the mfd-app page-tab test counts; commit `feat: SYSTEMS page`.

### Task 4: More readouts
**Files:** Modify `mfd-proto/src/lib.rs` (`Vitals { speed, altitude, g }`), `src/opendeck/tablet/deck.rs` (`vitals`), `mfd-app/src/ui/mfd.rs`.
- [ ] Test: `vitals_include_speed_altitude_and_g_from_the_demo_data`; app test that the centre shows them.
- [ ] Commit `feat: speed, altitude and g on the MFD`.

### Task 5: The second PC
**Files:** Modify `mfd-proto/src/lib.rs` (`ToPc::WantFeed`, `ToTablet::Feed(Vec<u8>)`), `src/opendeck/tablet/server.rs`, `src/telemetry.rs` (`Live::set_remote`), `src/app.rs`; Create `src/remote.rs`, `src/remote_ui.rs`.
**Interfaces:** `remote::start(dir) -> Remote` with `find()`, `connect(addr)`, `forget()`, `status()`; `Live::set_remote(Option<Value>)`.
- [ ] Tests (server): `a_device_that_asks_gets_feed_frames`, `feed_is_not_sent_before_signing_in`, `feed_has_no_secret`; (live): `remote_data_replaces_the_game_and_goes_stale`.
- [ ] Server: on `WantFeed`, send `Feed(json of (live, snap))` at most every 500 ms.
- [ ] Client in `src/remote.rs` (own tungstenite client, pairing and sealing as mfd-app/src/net.rs, stores `remote.json`).
- [ ] Options > Game PC dialog (found PCs, IP box, code, Allow note, status, forget).
- [ ] Commit `feat: show another PC's game`.

### Task 6: Ship facts, docs, handover
**Files:** Modify `data/names.tsv`/`data/rides.tsv` only for facts the patch notes confirm (Origin M60 Combat Interceptor; Anvil Auxilia, Greycat MFC, MISC Raptor, Pelican), `docs/tablet-mfd.md`, README one line.
- [ ] Verify each change against the data format; skip any that can't be done without a game export and say so.
- [ ] Document: user.cfg lines, SYSTEMS page, second PC, what needs a data export.
- [ ] Full suite release, clippy, Windows zip + APK rebuild, commit `docs: actions, readouts, second PC`.
