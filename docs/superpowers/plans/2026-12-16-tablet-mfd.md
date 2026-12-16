# Tablet MFD Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An Android APK that works as a touch MFD for Star Citizen, served by Star-Panel on the gaming PC.

**Architecture:** The PC is a virtual Stream Deck: a child module of `opendeck.rs` (so it can use that file's private renderer and key presser unchanged) renders pages and presses keys, and a WebSocket server feeds a small egui Android app. A shared crate holds the messages and pairing crypto.

**Tech Stack:** Rust 2021, `tungstenite` 0.24, `ring` 0.17, `serde` + `postcard`, `eframe`/`egui` 0.31, `cargo-apk`, Android SDK 34 / NDK 26.

**Spec:** `docs/superpowers/specs/2026-12-16-tablet-mfd-design.md`

## Global Constraints

- All Rust. GPL-3.0-only on new crates.
- Edits to upstream files stay minimal (module lines, small accessors, one Options row).
- Port 7943 (TCP WebSocket and UDP discovery). Server runs only while Tablet is on; off by default.
- The PC accepts page + slot, never key codes. One touch is one key binding.
- No ping for 2 s or a dropped socket releases every held key.
- APK: arm64, Android 8+ (`min_sdk_version = 26`), landscape, screen stays on, full screen. An x86_64 build exists only for the emulator.
- No ship pictures in the APK. Keep Star-Panel's look, not HARDLINE.
- Git author `happyhamcode <24929138+happyhamcode@users.noreply.github.com>`; branch `tablet-mfd`; no push unless asked.
- Environment: `PATH=$HOME/.cargo/bin:$HOME/tools/jdk-17/bin:$PATH`, `ANDROID_HOME=$HOME/tools/android-sdk`, `ANDROID_NDK_ROOT=$ANDROID_HOME/ndk/26.3.11579264`.
- No new clippy warnings (`cargo clippy --all-targets`); compare with the count on `source` taken before Task 1.

## Review Focus

1. A finger still down when the app loses focus, the screen sleeps, or Wi-Fi drops: key released (Tasks 3, 5).
2. PC auto-switches page while the tablet is touching a button: no other key is ever pressed (Task 2).
3. Broadcast finds nothing (VPN, several network cards, firewall): manual IP works, the Tablet page lists every address (Tasks 5, 6).
4. Port 7943 already in use (second copy running): clear message, no crash (Tasks 3, 6).
5. PC forgot the tablet or was reinstalled: app offers to pair again, no retry loop (Tasks 3, 5).

---

### Task 1: Android app shell (riskiest first)

**Files:**
- Create: `mfd-app/Cargo.toml`, `mfd-app/src/lib.rs`, `mfd-app/src/main.rs` (desktop run, for fast UI work)
- Modify: `Cargo.toml` (add `[workspace] members = [".", "mfd-proto", "mfd-app"]`; add `mfd-proto` in Task 2 if the crate does not exist yet)

**Interfaces:**
- Produces: `pub fn run(options: eframe::NativeOptions) -> eframe::Result<()>` in `mfd-app/src/lib.rs`; `#[no_mangle] fn android_main(app: AndroidApp)` behind `cfg(target_os = "android")`. Package id `games.happyham.starpanelmfd`, label "Star-Panel MFD".

- [ ] **Step 1:** `rustup target add aarch64-linux-android x86_64-linux-android && cargo install cargo-apk`
- [ ] **Step 2:** Write the crate: an egui screen showing the title and a counter button. `eframe` with `default-features = false`, features `android-native-activity`, `glow`, `default_fonts`.
- [ ] **Step 3:** `cargo apk build -p mfd-app --target x86_64-linux-android`. Expected: an APK path under `target/debug/apk/`.
- [ ] **Step 4:** Create a tablet emulator (API 34, landscape), install, launch, tap the button, `adb exec-out screencap -p`. Expected: counter at 1, no status or navigation bar, screen-on flag set (`adb shell dumpsys window` shows `KEEP_SCREEN_ON`).
  - If NativeActivity cannot hide both bars, switch to GameActivity with Gradle and a minimal `MainActivity` doing only that; record why in the commit.
- [ ] **Step 5:** `cargo apk build -p mfd-app --target aarch64-linux-android` succeeds. Commit `feat: tablet app shell`.

### Task 2: Messages and the virtual deck

**Files:**
- Create: `mfd-proto/Cargo.toml`, `mfd-proto/src/lib.rs`
- Create: `src/opendeck/tablet/mod.rs`, `src/opendeck/tablet/deck.rs`
- Modify: `src/opendeck.rs` (add `pub(crate) mod tablet;`), `src/deckbuild.rs` (two accessors), `Cargo.toml`

**Interfaces:**
- Consumes (existing, private to `opendeck`): `Input`, `State`, `func_key`, `power`, `info_face`, `resolve`, `func`, `power_key`, `ready_press`, `ship_powered`; `autoprofile::{Decider, Rule, parse_rules, situation_with}`.
- Produces in `deckbuild.rs`: `pub(crate) fn page_keys(id: &str) -> Vec<(&'static str, &'static str)>` (the 15-key page's `A`/`W` entries in order; `auto`, `Go`, `Empty` dropped); `pub(crate) fn auto_rules() -> Vec<Rule>` (existing `rules()` with each page id as its own profile name).
- Produces in `mfd-proto`:
```rust
pub const VERSION: u32 = 1;
pub const PORT: u16 = 7943;
pub enum PageId { Startup, Flight, Combat, Mining, Salvage, Turret, Missiles, OnFoot, Ground } // PageId::ALL, fn id(self) -> &'static str ("onfoot"), fn label(self)
pub struct Slot(pub u8);            // index into page_keys(page)
pub enum ToPc { Hello { version: u32, device: [u8; 16], name: String }, PairCommit([u8; 32]), PairReveal([u8; 32]),
    Auth([u8; 32]), SelectPage(PageId), KeyDown { page: PageId, slot: Slot }, KeyUp { page: PageId, slot: Slot }, SetAuto(bool), Ping }
pub enum ToTablet { Hello { version: u32, pc: String, nonce: [u8; 32], paired: bool }, PairKey([u8; 32]), PairResult(bool),
    AuthResult(bool), Page { page: PageId, bezel: Vec<Slot>, tiles: Vec<Slot> }, Picture { page: PageId, slot: Slot, png: Vec<u8> },
    Vitals(Option<Vitals>), Status { game: bool, auto: bool } }
pub struct Vitals { pub shields: [Option<f32>; 6], pub hull: Option<f32>, pub hydrogen: Option<f32>, pub quantum: Option<f32> } // 0..=1; order of shields::NAMES
pub fn encode<T: Serialize>(m: &T) -> Vec<u8>;  pub fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T, DecodeError>;
```
- Produces in `deck.rs`:
```rust
pub(super) struct VirtualDeck;
impl VirtualDeck {
    pub(super) fn new(input: Input) -> Self;                 // starts on Startup, auto on
    pub(super) fn select(&mut self, page: PageId);           // releases held keys, calls Decider::manual
    pub(super) fn set_auto(&mut self, on: bool);
    pub(super) fn key_down(&mut self, page: PageId, slot: Slot);
    pub(super) fn key_up(&mut self, page: PageId, slot: Slot);
    pub(super) fn release_all(&mut self);
    pub(super) fn tick(&mut self, live: &Value, snap: &Value, now: Instant) -> Vec<ToTablet>; // only what changed; also calls Input::expire
}
```
Bezel = slots whose resolved action is `power`, `ship` or `foot`; tiles = the rest. `Vitals` is `None` on foot, in EVA, or with no fresh vehicle section.

- [ ] **Step 1: Write failing tests** in `deck.rs` with a recording `KeySink` injected into `Input.keyboard`, and `telemetry::sample_50(false)` as live data:
  - `every_page_splits_cleanly`: for each `PageId::ALL`, `bezel.len() <= 13`, bezel + tiles == `page_keys(id).len()`, both non-empty.
  - `key_down_then_up_presses_and_releases_once` (Flight, the gear slot): sink log == one press, one release with the same codes.
  - `stale_page_press_is_ignored`: on Combat, `key_down(PageId::Flight, Slot(0))` leaves the sink empty.
  - `page_change_releases_held_key`: down, `select(Combat)`, log ends with the release.
  - `flight_ready_not_pressed_when_powered_or_unknown`: sink empty.
  - `bad_slot_is_ignored`: `Slot(200)` does nothing.
  - `tick_sends_only_changes`: second identical tick returns no `Picture`.
  - In `mfd-proto`: round-trip of one of each message; `decode::<ToPc>(&[0xff; 40])` is `Err`.
- [ ] **Step 2:** `cargo test -p mfd-proto && cargo test -p star-panel tablet` fails to compile or fails.
- [ ] **Step 3:** Implement. `key_down` mirrors the `keyDown` arm in `opendeck.rs` `handle` (Flight ready rule included); pictures use `deckstyle::current()` and are PNG-encoded; hash with `fnv`.
- [ ] **Step 4:** Tests pass. **Step 5:** Commit `feat: virtual deck and tablet protocol`.

### Task 3: Server, pairing, `--tablet` and `--demo`

**Files:**
- Create: `mfd-proto/src/pairing.rs`, `src/opendeck/tablet/server.rs`, `src/opendeck/tablet/store.rs`
- Modify: `src/opendeck/tablet/mod.rs`, `src/main.rs` (USAGE, args, dispatch)

**Interfaces:**
- Produces in `mfd-proto::pairing` (`ring` X25519, SHA-256, HKDF, HMAC):
```rust
pub struct Ephemeral;  impl Ephemeral { pub fn new() -> (Self, [u8; 32]); pub fn agree(self, peer: &[u8; 32]) -> Option<Secret>; }
pub struct Secret(pub [u8; 32]);
pub fn commit(public: &[u8; 32]) -> [u8; 32];
pub fn check_code(s: &Secret, tablet_pub: &[u8; 32], pc_pub: &[u8; 32]) -> String; // 4 digits
pub fn mac(s: &Secret, nonce: &[u8; 32]) -> [u8; 32];
pub fn verify(s: &Secret, nonce: &[u8; 32], tag: &[u8; 32]) -> bool;
pub const DISCOVER: &[u8] = b"STARPANEL?1";   // reply: b"STARPANEL!1" + PC name
```
- Produces in `tablet/mod.rs`:
```rust
pub struct Options { pub port: u16, pub demo: bool }
pub struct Pending { pub name: String, pub code: String }
pub struct Handle;  // Drop stops the server and releases keys
pub fn start(live: Arc<Mutex<telemetry::Live>>, snap: Arc<Mutex<Value>>, opts: Options) -> std::io::Result<Handle>;
impl Handle { pub fn pending(&self) -> Option<Pending>; pub fn answer(&self, allow: bool); pub fn paired(&self) -> Vec<([u8; 16], String)>;
    pub fn forget(&self, device: [u8; 16]); pub fn addresses(&self) -> Vec<Ipv4Addr>; }
```
- Store: `dirs::config()/tablets.json`, written with `dirs::save`. Unreadable file = no paired tablets.

Order on the wire: `Hello`↔`Hello`; unpaired: `PairCommit`, `PairKey`, `PairReveal` (PC checks the commitment), user answers, `PairResult`; then `Auth` → `AuthResult`. Version mismatch: PC sends its `Hello` and closes. Nothing but these is processed before `AuthResult(true)`. One thread per connection, its own `VirtualDeck`, ticking every 90 ms. Failed auth or pairing: 2 s delay. One pending pairing at a time; it expires after 60 s. Binary WebSocket frames, max 1 MiB. `--demo`: `sample_50` as live data, a `KeySink` that prints `press`/`release` lines.

- [ ] **Step 1: Write failing tests** (real sockets on port 0, fake client in the test):
  - `both_sides_get_same_code_and_secret`, `substituted_key_changes_code`.
  - `pair_allow_then_auth_reconnects`; `pair_deny_stores_nothing`.
  - `wrong_commitment_rejected`; `key_down_before_auth_presses_nothing`.
  - `forgotten_device_gets_paired_false`; `version_mismatch_closes`.
  - `silence_releases_held_key` (no ping, release within 2.5 s); `disconnect_releases_held_key`.
  - `port_in_use_is_an_error` (`start` returns `Err`, no panic).
  - `discovery_replies_to_probe_only`.
- [ ] **Step 2:** `cargo test tablet` fails.
- [ ] **Step 3:** Implement. `--tablet [--demo] [--port <n>]`: print addresses, prompt `Allow <name>, code 1234? [y/N]`; on a bind error print `could not open port 7943: <e> (is Star-Panel already serving the tablet?)` and exit 1. Windows: the console comes from `win::attach_console`, so run from a terminal.
- [ ] **Step 4:** Tests pass; `cargo run -- --tablet --demo` prints an address and waits.
- [ ] **Step 5:** Commit `feat: tablet server and pairing`.

### Task 4: App networking

**Files:**
- Create: `mfd-app/src/net.rs`, `mfd-app/src/store.rs`

**Interfaces:**
- Consumes: `mfd-proto`.
- Produces:
```rust
pub struct Saved { pub device: [u8; 16], pub pcs: Vec<SavedPc> }  pub struct SavedPc { pub name: String, pub addr: SocketAddr, pub secret: [u8; 32] }
pub enum Cmd { Discover, Connect(SocketAddr), Send(ToPc), Disconnect }
pub enum Event { Found { name: String, addr: SocketAddr }, Code(String), Connected(String), Denied, Forgotten, Version { pc: u32 }, Lost, Msg(ToTablet) }
pub fn spawn(dir: PathBuf, wake: impl Fn() + Send + 'static) -> (Sender<Cmd>, Receiver<Event>);
```
Ping every 500 ms. After `Lost`, retry the same PC every 2 s. After `Forgotten` or `Version`, stop retrying. A saved PC that moved address is matched by name through discovery. `dir` is the Android internal data path (`AndroidApp::internal_data_path`), a temp dir in tests.

- [ ] **Step 1: Write failing tests** in `mfd-app/tests/pc.rs`, spawning the built `star-panel --tablet --demo --port <free>` and answering `y` on its stdin: `pairs_then_reconnects_without_code`, `lost_then_reconnects`, `forgotten_stops_retrying` (delete `tablets.json` under a temp `XDG_CONFIG_HOME`), `corrupt_saved_file_starts_fresh`.
- [ ] **Step 2:** `cargo build && cargo test -p mfd-app` fails. **Step 3:** Implement. **Step 4:** Passes. **Step 5:** Commit `feat: tablet app networking`.

### Task 5: App screens

**Files:**
- Create: `mfd-app/src/ui/{mod,connect,mfd}.rs`
- Modify: `mfd-app/src/lib.rs`, `mfd-app/Cargo.toml` (`INTERNET` permission)

**Interfaces:**
- Consumes: Task 4 `spawn`, `Cmd`, `Event`.
- Produces: `pub fn bezel_rects(area: egui::Rect, n: usize) -> Vec<Rect>` (5 across the top, then up to 4 down the left, 4 down the right); `pub struct Touches` with `fn update(&mut self, down: &[(u64, Option<(PageId, Slot)>)], focused: bool) -> Vec<ToPc>`.

Screens: **connect** (found PCs as large buttons; "Enter IP" with an on-screen keypad of digits, dot, delete; the 4-digit code with "Click Allow on your PC"; "Denied", "This PC no longer knows this tablet. Pair again", "Update the PC" / "Update the app"). **mfd** (spec layout: bezel pictures, centre with shields/hull/fuel drawn from `Vitals` above the tiles, tabs for the nine pages plus AUTO, "no PC" / "waiting for game" banner). `Touches` uses raw touch events by finger id so two fingers hold two keys; sliding off a button releases it.

- [ ] **Step 1: Write failing tests:** `thirteen_bezel_rects_fit_without_overlap` at 1280×800 and 2560×1600; `touch_down_and_lift_sends_down_then_up`; `two_fingers_hold_two_keys`; `focus_loss_releases_all`; `slide_off_releases`; `page_change_under_finger_sends_no_new_keydown`.
- [ ] **Step 2:** `cargo test -p mfd-app` fails. **Step 3:** Implement. **Step 4:** Passes.
- [ ] **Step 5:** Emulator against `--tablet --demo` on this box (manual IP `10.0.2.2`): pair, tap GEAR, see `press`/`release` in the server output, screenshot each of the nine pages. Press Home while holding a button: release appears.
- [ ] **Step 6:** Commit `feat: tablet MFD screens`.

### Task 6: Options > Tablet in the desktop window

**Files:**
- Create: `src/tablet_ui.rs`
- Modify: `src/app.rs` (Options row beside "Deck", a field, start on launch if enabled, `snap` shared with the server), `src/main.rs` (`mod tablet_ui;`)

**Interfaces:**
- Consumes: `opendeck::tablet::{start, Options, Handle, Pending}`.
- Produces: `pub struct TabletUi { pub open: bool }` with `load(live, state) -> Self` and `show(&mut self, ctx: &egui::Context)`. On/off saved in `dirs::config()/tablet.json`.

Window: on/off switch, this PC's addresses, paired tablets with Forget, and the bind error text when starting fails. A pending request opens the window by itself and shows name, code, **Allow** and **Deny**.

- [ ] **Step 1: Failing test** `enabled_flag_round_trips_and_defaults_off` (missing or corrupt file = off). **Step 2:** fails. **Step 3:** Implement. **Step 4:** passes.
- [ ] **Step 5:** Run `star-panel --app`, turn Tablet on, pair the emulator through the window, screenshot the prompt.
- [ ] **Step 6:** Commit `feat: Tablet page in the Star-Panel window`.

### Task 7: Deliverables

**Files:**
- Create: `tools/package_tablet.sh` (release arm64 APK, signed with a key kept in `~/.secrets/`, output `dist/star-panel-mfd.apk`), `docs/tablet-mfd.md` (install APK, Windows firewall prompt: allow on private networks, turn Tablet on, pair, Linux `/dev/uinput` note)
- Modify: `.github/workflows/windows.yml` (also run on `tablet-mfd`, upload the zip), `README.md` (one linking line)

- [ ] **Step 1:** `sh tools/package_tablet.sh` produces the APK; `apksigner verify` passes; `unzip -l` shows only `arm64-v8a` and no ship pictures.
- [ ] **Step 2:** `cargo test --release` (whole workspace) passes; clippy count not above the baseline.
- [ ] **Step 3:** `sh tools/package_linux.sh` if podman is present, else `cargo build --release` for the Linux binary.
- [ ] **Step 4:** Commit `build: tablet packaging and guide`. Ask before pushing; the Windows build runs only after a push.
- [ ] **Step 5 (user):** On the real PC and tablet with the game running: pair, press gear, lights, a decoy hold; check state follows the game.
