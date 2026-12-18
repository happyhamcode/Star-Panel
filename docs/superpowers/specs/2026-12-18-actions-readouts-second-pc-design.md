# Game actions, more readouts, second PC: design

Approved by the user on 2026-12-18 (scope and the "game's own action call, keys as fallback" choice).
Builds on the tablet MFD (docs/superpowers/specs/2026-12-16-tablet-mfd-design.md).

## Intent
CIG now ships an official Stream Deck plugin. Its public source shows the game's telemetry schema
(same as ours) plus one thing we left out on purpose: `TriggerGameAction` / `ListTriggerableActions`,
which make the game perform an action by name. The user wants Star-Panel to use that, show more of the
game's data, work across two PCs, and follow the 5.0 PTU (newest build 5.0.0-PTU.13459838, RC1).

## Goals
1. **Tablet buttons use the game's own action call** when the game offers it, and press the player's key
   bindings otherwise. An action that is unbound in the player's keymap still works through the call.
2. **A SYSTEMS page** on the tablet with useful actions Star-Panel had no key for (ports, doors,
   remote turrets, advanced HUD, scanning, salvage focus, quantum engage, loading-area request).
3. **More live readouts** on the MFD centre: speed, altitude, g-force.
4. **Second PC:** Star-Panel on the game PC shares its live data over the network; Star-Panel on another
   PC shows its dashboard from that. Pairing is the tablet's: 4 digits and Allow, one secret per pair.
5. **Ship data** limited to what the patch notes confirm; the rest needs a data export on the user's PC.

## Non-goals and anti-goals
- No code, art or data files copied from CIG's repository: its licence limits use to Star Citizen and
  forbids conflicting restrictions, which our GPL-3 code can't accept. Only facts (names, field
  numbers) are used.
- Nothing is ever sent to the game unless a person touched a button (CIG licence section 4: a display
  updating from telemetry must never trigger an action). Telemetry never drives an action.
- No eject, emergency exit or self-destruct buttons. No emotes, voice-chat or head-tracking actions.
- Not merged into upstream: stays on `tablet-mfd`.
- The second PC does not press keys on the game PC; the tablet connects to the game PC directly.

## Constraints
- All Rust, GPL-3.0-only, minimal upstream edits, no new clippy warnings (baseline 44).
- Game action call is opt-in by the game: needs `server.game.telemetry.trigger.actions.enabled = 1` in
  user.cfg and the telemetry passphrase. Without it everything works as before (keys).
- Holdable actions (the game says `holdable`) keep using key presses: the call can only press for a set
  time, but a finger holds for as long as it likes.
- Windows must keep passing (tests run on Windows CI).

## Approaches considered
- Actions: (a) keys only, (b) game call only, (c) **game call with keys as fallback (chosen)**.
- Second PC: (a) relay the game's raw gRPC stream, (b) **share Star-Panel's own JSON over the existing
  paired link (chosen: reuses pairing, sealing and Allow; no new port, no passphrase leaves the game PC)**.

## Decisions
- `proto/telemetry.proto` gains the two RPCs (names and field numbers are interface facts).
- `src/gameactions.rs`: a handle that lists the game's actions (refreshed while the game is up) and
  taps one by name. `tap` returns `Sent` only on status OK; anything else lets the caller use keys.
- Tablet `VirtualDeck::key_down` asks the handle first; on `Sent` no key is pressed and nothing is held.
- `PageId::Systems` is a tenth page of the tablet only (`keys_of` has its own list; the physical decks'
  PAGES are untouched). At most 13 buttons (the bezel's size).
- `Vitals` grows `speed`, `altitude`, `g`; the MFD centre shows them as text.
- Sharing: the tablet server learns `ToPc::WantFeed`; a paired device that asks gets `ToTablet::Feed`
  (the program's own `Live::to_value()` JSON and the monitor snapshot, about twice a second). The second
  PC runs a client (`src/remote.rs`) and `Live` can be fed by it instead of the game. Options > Game PC.
