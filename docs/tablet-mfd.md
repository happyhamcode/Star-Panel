# Tablet MFD

An Android tablet as a touch MFD: buttons that press your own key bindings, live button state,
shields, hull and fuel. Your gaming PC runs Star-Panel; the tablet talks to it over your Wi-Fi.

## Set up

1. **PC:** install Star-Panel from this branch (Windows zip or Linux build) and set up the game's
   telemetry as usual.
2. **PC:** **Options > Tablet**, tick *Serve the Star-Panel MFD app on this network*.
3. **Windows:** when the firewall asks, allow Star-Panel on **private networks**. Your Wi-Fi must
   be set to *Private* in Windows, not *Public*.
4. **Tablet:** copy `star-panel-mfd.apk` over, open it, and allow installing from that source.
   Android 8 or newer, 64-bit.
5. **Tablet:** open **Star-Panel MFD** and tap your PC.
6. **PC:** check both screens show the same four digits, then click **Allow**.

After that the app connects by itself.

## Using it

- The pages are the deck's: Startup, Flight, Combat, Mining, Salvage, Turret, Missiles, On foot,
  Ground, plus the tablet's own **SYSTEMS** page (see below). **AUTO** follows what you're doing;
  tapping a page holds it until that changes.
- The middle of the screen shows shields, hull, fuel, and a line with speed, altitude (above the
  ground when the radar reads, else above sea level) and g.
- The buttons run down the left and right edges like a real MFD; the middle is the screen with the
  shields, hull, fuel, speed, altitude, g and the warning tiles. Key pictures are always drawn in the
  Glass HUD style, whatever your deck is set to.
- A button stays pressed as long as your finger is on it. Slide off to let go.
- **Every press says what it came to**, on the button for a moment: *SENT TO GAME* (the game did it),
  *KEY PRESSED*, *NO KEY BOUND* (give the function a key in the game), *GAME: FILTERED* /
  *OPEN THE MAP* / *TOO FAST* … (the game turned the action down and no key is bound), or *ALREADY ON*.
  If a button seems dead, this line tells you why. The PC's console prints the same.
- A greyed picture or a dash means the game isn't reporting it. Much of this needs the 5.0 PTU.
- **UNBOUND**: give the function a keyboard key in the game.
- The key presses go to the window in front, so keep the game focused.
- **PCs** (bottom right) goes back to the list of PCs.

## The game's own action call, and the SYSTEMS page

A button first asks the game to do its action by name (it needs no key bound to it and the game
doesn't have to be in front). If the game doesn't offer it, or says no, the button presses your
key as before. Actions the game lists as hold-type always use keys.

To switch it on, add these two lines to the game's `user.cfg` (the game's folder, `LIVE` or `PTU`)
and restart the game. It also needs the telemetry passphrase you already set up:

```
server.game.telemetry.enabled = 1
server.game.telemetry.trigger.actions.enabled = 1
```

The **SYSTEMS** page has what the decks have no key for: lock/unlock ports, open/close/lock/unlock
doors, remote turrets 1 to 3, the advanced HUD, quantum engage, scan, and loading-area request.
It works only through the game's action call (a button shows UNBOUND until the game offers it).
Nothing that ends a flight (eject, emergency exit, self-destruct) is on any page. Screens that
change by themselves (AUTO page, readouts) never press anything: only your finger does.

## Showing the game on a second PC

Star-Panel on a **second PC** can show the game that runs on the first.

1. **Game PC:** Options > Tablet on (as above).
2. **Second PC:** Options > **Game PC**, *Look for game PCs* (or type its IP address), pick it.
3. **Game PC:** compare the four digits and click **Allow**. After that it reconnects by itself.

The second PC then shows the game PC's data in place of its own, and goes back to its own the
moment the link drops (never a frozen picture of the game). It only reads: it presses no keys and
sends no actions. **Stop and forget** (second PC) or **Forget** (game PC) ends it. Same
note as the tablet: use a home network, the link is not encrypted.

## What this branch does not update

Ship names, pictures and the ship lists are generated from a game install (`tools/gen_*.py`), and
this was built without one. The 5.0 PTU's ship changes (e.g. the Origin M60's new Combat
Interceptor role, the Anvil Auxilia, the Greycat MFC, the MISC Raptor, the Pelican) are not in
the data pack here; they arrive with the next data export from a PC that has the game.

## If it doesn't connect

- **No PC listed:** tap *Enter the PC's IP address* and type the one shown under Options > Tablet.
  VPNs and guest Wi-Fi often block the search, or the connection itself.
- **Port in use:** another Star-Panel is already serving. It uses port 7943 (TCP and UDP).
- **Linux, buttons do nothing:** your user needs `/dev/uinput`; `install.sh` prints the rule.

## Safety

Only tablets you allowed can press keys, and only the keys on these pages. Each end proves it
holds the pairing secret, and every message from the tablet is signed. The connection is not
encrypted: use it on your home network, not a shared one. **Forget** under Options > Tablet
removes a tablet.

## Trying it without the game

`star-panel --tablet --demo` serves made-up data and prints key presses instead of sending them.

## Building

`sh tools/package_tablet.sh` makes `dist/star-panel-mfd.apk`. Without the GTK and WebKit
development packages on Linux, build the PC program with `cargo build --no-default-features`
(the harvestable map then opens in your browser).

## The bottom row, and NAV mode

Along the bottom of every page are the ship's warning lights: **PROX, RADAR, HIT, MISSILE**. When the ship is
in **NAV mode** the screen changes to what matters on a quantum run: the **jump** (time left,
destination, distance), the **quantum fuel** (the big dial) and **where you are** (the station).

## Your own warning voices

The built-in voices are synthetic (a Betty-style warning voice and a calm GPWS-style height voice).
The well-known recordings are commercial, so none is shipped. To use any voice pack you have: put
16-bit PCM WAV files named like the built-in ones (`radar_500.wav`, `missile_lock.wav`,
`warning.wav` … the names in `data/voice/`) in a `voice` folder in Star-Panel's config folder.
Those replace the built-in line of the same name.

## ASK: questions on the tablet

The **ASK** tab has question buttons (respawn, best hauler/miner/salvage ship, where to mine an ore, a
price, "what is a medbed"). A tap sends the question to the PC, which runs **Melfina** (your own
program, run as it is: `melfina sc "<question>"` for cited passages) and shows the answer. Off until you
make `ask.json` in Star-Panel's config folder:

```json
{ "enabled": true, "melfina": "melfina", "provider": "gemini", "model": "gemini-2.5-flash", "key": "YOUR-KEY" }
```

- `provider`: `gemini`, `openai` (any OpenAI-compatible endpoint: also set `endpoint`, e.g. `https://host/v1`, and `model`), or `none` (Melfina's own short answer, nothing leaves the PC).
- `key`: or leave it out and set the environment variable `STAR_PANEL_ASK_KEY`. It is never logged and goes only in the request header.
- Only the question and Melfina's passages go to the model: not your ship, name, place or session. Free tiers of some services may use what you send to improve their products: check the terms of the one you pick.
- If the model fails or runs out of free calls, Melfina's own short answer is shown with the reason. One question at a time.
- Melfina's data comes from sources with their own terms (personal use only); Star-Panel does not ship any of it.

## Themes

The tablet takes the PC's **deck style** (Industrial, Cockpit steel, Glass HUD, Retro CRT, Modern): the key
pictures are drawn in it and the screen's colours follow. Change it on the PC (the window's "Deck style" menu) and the
tablet restyles within a second. Until the PC says, the tablet shows the Glass HUD.

## The clock

The screen's header shows the PC's real-world time and date (seconds included), in the PC's own time zone. The PC
sends it when the tablet signs in and every 30 s; the tablet counts the seconds in between.

## Future ideas

- **Spooner Systems-style visuals** (noted 2026-12-21, not started). The user likes the look of
  https://systems.citizenspooner.com/ (shields face by face, power screen, missile flash). Its licence is
  all rights reserved and forbids copying its code or design, so nothing may be taken from it. Either get
  written permission from its author first, or build the same ideas in our own design from a plain
  description of what is wanted.
