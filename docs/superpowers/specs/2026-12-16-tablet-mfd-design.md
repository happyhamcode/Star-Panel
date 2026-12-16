# Tablet MFD for Star-Panel: design

2026-12-16. Status: awaiting approval.

## Intent
A tablet beside the keyboard that looks and behaves like a ship's in-game MFDs: live
state, and buttons that press the player's own key bindings.

## Goals
- Android APK, landscape, touch MFD: buttons around a central screen, page tabs along the bottom.
- Button state comes from the game (gear down, lights on), using the deck keys' existing logic.
- Works with a Windows or Linux gaming PC over home Wi-Fi.

## Non-goals (v1)
- iOS, internet access, Play Store release.
- Map, refinery, blueprints, Wikelo, storage, voice, sound callouts.
- A page editor. Pages are fixed in code.

## Anti-goals
- No macros or automation. One touch is one key binding, as Star-Panel does today.
- Nobody else on the Wi-Fi can press keys without your approval on the PC.
- No key stays held if the tablet drops off.

## Constraints
- The game serves telemetry only on the PC's `127.0.0.1:2942`, so the PC must run our fork.
- Some data exists only on the 5.0 PTU. Missing values show dimmed, as on the deck.
- GPL-3.0. Ship pictures are licensed to the upstream author, so the tablet app ships none.
- All Rust. Keep the changes to upstream files small so upstream updates still merge.
- Keep Star-Panel's own visual style, not HARDLINE.

## Approaches
| Approach | Trade-off | Picked |
|---|---|---|
| Rust egui app on the tablet, Rust server on the PC | One language, shared types; Android packaging is fiddlier | **Yes** (Rust-first, nothing blocks it) |
| PC serves a web page inside a thin APK | Fastest; HTML, JS and some Kotlin | No |
| Native Kotlin app | Smoothest Android feel; two languages, duplicated types | No |

## Design

### Parts
1. `mfd-proto` (new crate): the messages, with serde types. Used by both ends.
2. `star-panel --tablet` (new mode in the fork): a virtual deck. It reuses the telemetry
   reader, the deck key renderer (`opendeck.rs`, `keyface.rs`), the key presser and bindings
   (`keys.rs`), the page lists (`deckbuild.rs`) and the auto page rules (`autoprofile.rs`).
3. `mfd-app` (new crate): the egui Android app. It draws what the PC sends.

### Screen
```
 [btn] [btn] [btn] [btn] [btn]
 [btn] ┌───────────────────┐ [btn]
 [btn] │ shields/hull/fuel │ [btn]
 [btn] │ info tiles        │ [btn]
 [btn] └───────────────────┘ [btn]
 [STARTUP][FLIGHT][COMBAT]…[AUTO]
```
- Pages are the deck's nine: Startup, Flight, Combat, Mining, Salvage, Turret, Missiles,
  On foot, Ground.
- Each page's ship and on-foot controls become bezel buttons. Its status and info keys
  become tiles in the centre screen. Deck "switch page" keys become the tabs.
- Button and tile pictures are rendered on the PC, so the five deck styles work as they are.
- The shields/hull/fuel graphic is drawn by the app from numbers. It is hidden on foot.
- AUTO follows the game's situation. Picking a tab holds it until the situation changes.
- The screen stays on and full screen.

### Connection
- WebSocket (`tungstenite`, already a dependency), default port 7943, only while Tablet is on (off by default).
- Tablet to PC: pair, auth, choose page, key down, key up, auto on/off, ping.
- PC to tablet: protocol version, page layout, changed pictures, vitals, link status.
- Key down/up names a page and a key slot; a press for a page no longer shown is ignored. The PC never accepts raw key codes.
- A protocol version mismatch shows "update the PC" or "update the app".

### Pairing: tap, compare, allow
1. On the PC, turn on **Options > Tablet** in the Star-Panel window.
2. Open the app. It finds the PC on your Wi-Fi by itself (UDP broadcast). Tap its name.
3. Both screens show the same 4 digits. Click **Allow** on the PC.

That is once per tablet. Afterwards the app connects by itself. Nothing is typed.

- Underneath: the two sides agree on a long secret (X25519, `ring`). The tablet commits to
  its key before seeing the PC's, so the 4 digits can't be forced to match. The secret is
  never sent. Later connections prove it with HMAC-SHA256 over a random nonce.
- The PC only accepts a new tablet while you are there to click Allow.
  **Options > Tablet** lists paired tablets, with Forget.
- If the app can't find the PC (some routers block broadcast), type the PC's IP address,
  which the Tablet page shows. Then continue from step 3.
- `--tablet` in a terminal does the same with a yes/no prompt.
- Limit: traffic is not encrypted. Someone able to tamper with your Wi-Fi traffic could
  take over a live session. Fine for a home network, not for a shared one.

### Failure behaviour
- No ping for 2 seconds or a dropped socket: the PC releases every held key.
- App shows "no PC" and reconnects by itself. PC up but game closed: "waiting for game".
- An unbound key shows UNBOUND and does nothing.

### Testing
- `--tablet --demo`: canned telemetry, and key presses are logged, not sent. This lets the
  whole app be built and checked without the game.
- Tests: pairing and auth accept and reject, held keys released on timeout, every page maps to valid
  bezel buttons and tiles.
- Final check is on your PC and tablet with the game running. That part cannot be done here.

### Delivery
- Branch `tablet-mfd` off `source` in `happyhamcode/Star-Panel`.
- APK: arm64, Android 8 or newer (my assumption).
- PC: Linux build made here; Windows build from GitHub Actions in the fork.

## Left to the builder
- Android packaging: GameActivity with Gradle, or NativeActivity. Try it first, since it is
  the riskiest part.
- How much of `opendeck.rs` to split out so both front ends share it.
- Exact sizes and spacing.
