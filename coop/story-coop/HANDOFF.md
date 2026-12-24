# Handoff: Story Co-op 0.12.0

## 0.12.0 (Upgrade GT(a), 2026-12-24): up to four players, the host leads

Wire format changed (0.11.0 can't join): `Story::Board` (tag 9), `Story::Part` (tag 10), `CarHit.at`, `Scene.people`; tag 6
(the skip vote) is retired.

- `client/src/game/boarding.rs`: a player's game says which car and seat they are getting into (`GET_VEHICLE_PED_IS_ENTERING`)
  and the body here does it itself (`TASK_ENTER_VEHICLE`). What hasn't sat down in time is put in the seat, as before.
  What the game does with that task (24.12.2026): beside a driver of another relationship group it refuses within 0.5 s
  (so body and driver are in group PLAYER meanwhile); a body busy with something else is refused for a second or two (it
  stops first, and is asked again up to 4 times); parked cars of the street are locked for it (it tries the door, then goes
  on with its player); **on the wrong side of a car with somebody in it, it pulls them out and slides across**, whatever the
  flags. So the body goes round the car with its player first, and `GET_JACK_TARGET` naming one of us stops it.
- Delay: what drives is drawn up to 160 ms ahead of its last update (`AHEAD_DRIVING_US`), 80 ms on foot; the least buffer is 0.
  A player's dot and name are where their body or car stands here (`seen_at`), not where they last said they were.
- `car_hits.rs`: our fire is what the game's own record of a car's damage says (`HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY`), not
  everything within 1.5 s of the fire button; an explosion made here for another player is nobody's; a hit is about the car
  that stood there (`CarHit.at`). A copy that is a wreck while its player drives on is made anew.
- `scripts.rs`: the host's mission waits for the furthest player. The others start and skip none, whatever their own F8 says.
- `together/marks.rs`: between missions the host tells where one can be begun; of its own mission starts a friend's map shows
  only those (`BLIP_MODIFIER_HIDDEN`).
- `together/scene.rs`: the people a mission puts into a scene are not part of the scene's own file, so the friend saw it
  empty. The host tells each (`Story::Part`: model and outfit), the friend makes them and adds them to the scene
  (rva 0x522a80; **0x197b5b0 is the one that takes one out**). `SCENE_CURRENT` names a scene only once it plays. The loading
  screens are scenes too (`LOADING_LIST`). Cars a mission puts into a scene are only written to the log so far.
  What an entry of a scene is: the function at vtable + 0x30 (2 person, 3 car, 4 object); + 0x110 the entity (`ENTITY_OF`).
- `client/src/game/left.rs`: cars players left here and wrecks that were replaced go again, one every 2 s at most. The game
  never took one away: 27 burning wrecks after 2.5 minutes, and 21 fps instead of 30.
- Script commands: GTA VI's hash is the complement of GTA V's with its two halves swapped
  (`!((v5 << 32) | (v5 >> 32))`); about one in four of V's is gone (e.g. door locks, `SET_PED_CAN_BE_DRAGGED_OUT`).
- Test commands: `stage LABEL [M]`, `cast`, `enter_body [SEAT] [car=MODEL] [group=HASH]`; bot: `COOP_BOT_SCENE`,
  `COOP_BOT_PARTS` (or `@FILE`), `COOP_BOT_BOARD`, `COOP_BOT_ROUND`, `COOP_BOT_SITS`, `COOP_BOT_STILL`.

# Handoff: Story Co-op 0.9.5

## 0.11.0 (Upgrade GT(a), 2026-12-23): missions together

- `client/src/game/scripts.rs`: script threads (table RVA 0x9df7858). A mission is a thread that imports module 0xB63FE7D7.
  Turn +0x34C = 100 makes the game pass a thread over (held); state +0x344 = 5 has it taken down. Host: held until the
  friend is within 60 m. Friend: taken down at its first tick, held after three times in a minute. `skip_tick`: VIper's
  `arm_skip_mission`.
- `client/src/game/guns.rs`: `Story::Gift` (tag 8) and the friend's weapons in `story-coop-mine.txt`.
- IS_PED_SHOOTING never said yes for a rifle; own shots come from the ammo and from the fire button (`fire_button`).
- Test commands: `scripts`, `flag`, `guns`, `gift`, `skip`, `combat`; bot: `COOP_BOT_FAR`, `COOP_BOT_STORY`, `COOP_BOT_DRIVE`.

## 0.9.5: multi-runtime support (LarpCity, larp-more-better, VODKA, Nerr, Bandaid)

Built, tested, and packaged into a separate folder (`dist\multi-runtime-0.9.5\`, leaving the live 0.9.4 `dist\Host-Kit` and
`dist\Friend-Kit` untouched). Plays with 0.9.x, and lets Host and Friend mix any of the 5 Xbox Series `1.0.2.1` runtimes.

- **In-game DLL (`client/src/core/save_watcher.rs`, `client/src/game/dedicated.rs`):**
  - `detect_save_dir` now checks `REVIVED_SAVE_DIR`, `LARP_DATA_DIR`, `<exe-dir>\..\data\...` (LarpCity / `larp-more-better` /
    Nerr / Bandaid in `bin\`), `<exe-dir>\data\...` (VODKA / root `bandaid.exe`), and `%LOCALAPPDATA%\larp\data\...` (Bandaid default).
  - `translated_lock` now accepts both `disp32` (`48 8d 80 <i32> c3`, 17 bytes) and `disp8` (`48 8d 40 <i8> c3`, 14 bytes)
    TLS adapter thunks, in addition to untouched `LOCK_ENTER` bytes (covering `larp-more-better`'s `LARP_TLS_KEEP_INDEX=1`).
- **Launcher & CLI scripts (`launcher/src/larp.rs`, `saves.rs`, `story_coop.rs`, `story_coop_main.rs`, `kit/*.ps1`):**
  - Added `RuntimeKind` (`LarpCity`, `LarpMoreBetter`, `Vodka`, `Nerr`, `Bandaid`) with auto-detection, path normalization
    (`root_of`), per-runtime `data_dir`/`mods_dir`/`cache_dir`/`game_dir` resolution, and process detection across
    `larp.exe`, `larp-znver5.exe`, `vodka.exe`, and `bandaid.exe`.
  - **LarpCity / `larp-more-better`:** launches via `bin\launch.ps1` / `series-*.cmd` or direct `exe` (supporting `bin\larp-znver5.exe` and `options.ini` `data_dir`).
  - **VODKA:** reads portable or `%APPDATA%\app.skuza.vodka\launcher-config.json` and launches `vodka.exe run ... --console <series-x|series-s>` with `LARP_MODS_DIR`, `LARP_DATA_DIR`, `LARP_CACHE_DIR`.
  - **Nerr:** installs `story-coop.dll` to `runtime\mods\`, reads `runtime\game-dir.txt` / `data-dir.txt` / `cache-dir.txt`, and launches `runtime\bin\larp.exe` directly with clean `LARP_*` env (never setting `LARP_MODS_DISABLE`).
  - **Bandaid:** reads `options.ini` and `game-dir.txt` (accepting either folder or full path to `game_scarlett_master.exe`), resolves saves from `options.ini` `data_dir` or `%LOCALAPPDATA%\larp\data`, and launches `bandaid.exe` directly with `LARP_MFG_UNLOCKER_DLL=<mods>\story-coop.dll` (bypassing Bandaid's `scripts\launch.ps1`, which strips `LARP_*`).
- **Packaging (`kit/package-kits.ps1`):** added `-OutDir` and `-VersionTag` parameters so release builds can be staged into separate directories without overwriting an active `Host-Kit`.

---

# Handoff: Story Co-op 0.9.4

## 0.9.4: pause menu stops the world when alone, keeps it running when a friend is connected

Built, tested and packaged; not yet played in a live two-player session. Plays with 0.9.x, though both PCs need 0.9.4 for
the pause fix. 0.9.3 (programs and source) is in `dist\previous-0.9.3`. Send the friend the new `dist\StoryCoop-Friend-Kit.zip`.

- **Why the pause menu still paused the game in 0.9.3:** the game's pause screen (`PauseScreen`, vtable `0x61B2670`)
  acquires its own type-1 system pause token in `0x2356950` -> `0x2356A40` (setting `SYS_PAUSE` `0x7446278`), and other
  `PAUSES_GAME` (`0x400`) UI apps acquire one in `0x5EA9A80`, bypassing the legacy `0x2226A70` (`ASK`) path.
- **What changed (`client/src/game/pause.rs`, `dedicated.rs`, `session.rs`, `entry.rs`):**
  - `pause::keep_running` is now driven by `Session::has_other_players()` instead of `Phase::Joined`: when not connected or
    hosting/playing alone, pause stops the world normally; when another player is connected, hitting pause on either host or
    client keeps the world running for both.
  - Suppresses all three menu-pause paths while another player is connected: `0x2356980` (`PauseScreen` enter/resume `jne`
    -> `jmp`, skipping both `did_pause` and `0x2356A40`), `0x5EA9A80` (generic `PAUSES_GAME` UIApp token acquirer -> `ret`),
    and the legacy `0x2226A76`. Streaming (`0x23D5150`), system/save/focus (`0x28BB490`, `0x292F8B0`, `0x2AFE820`), and
    script pauses are untouched.
  - If a friend joins while you are already paused alone, `pause::release_held_if_pending()` releases any currently held
    `PauseScreen` / `PAUSES_GAME` pause token on the game thread through `0x59A31D0` so the world resumes with the menu open.
  - `pause::menu_open()` now checks `UIAppManager` (`0x999ABD8`) for an active/exiting `PauseScreen` (including when a
    sub-screen like Settings or Map is open over it) or `PAUSES_GAME` UIApp in addition to `0x74517C0`, so `hands_off()`
    actually holds back character/vehicle controls while navigating menus over the running world.
  - `entry.rs` logs `"in a menu (paused)"` vs `"in a menu (the world goes on)"` based on `RealGame::frozen()`.

**Only a live session can verify:** opening the Pause Menu, Map, and Settings both solo (world stops) and with a friend
connected (world keeps running for both, menu keys do not move/jump/drive the character), and a friend joining while paused.

---

# Handoff: Story Co-op 0.9.3

## 0.9.3: an archive could write outside the save folder

Built, tested and packaged; not yet played. Plays with 0.9.x. 0.9.2 (programs and source) is in `dist\previous-0.9.2`.
Send the friend the new `dist\StoryCoop-Friend-Kit.zip`: the fix that protects their PC is in it.

- The in-game save unpacker refused only `..` and `:`. An entry such as `0009000000000001/c/slot//Windows/x` was written
  at the top of the drive (shown by a test before the fix). Both the unpacker and the server's upload check now use
  `revived_net::proto::safe_entry_name`; one bad name rejects the whole archive.
- A friend asking for the latest save by hand heard nothing when it failed. They get an alert now.

The kits' `Expand-Archive` and the launcher's `zip` extraction need no change (the first was tried, the second is the
crate's own guard).

Netcode: not changed and not re-measured. The one open saving is bandwidth, not delay: the server sends a follower every
entity of each new report, also ones that have not moved. Sending those less often depends on how long a copy lives
without word, so try it only with a session to look at.

---

# Handoff: Story Co-op 0.9.2

## 0.9.2: edge cases and races

Built, tested and packaged; not yet played. Plays with 0.9.x. 0.9.1 (programs and source) is in `dist\previous-0.9.1`.

Could lose progress:

- Launcher: a slot that equalled the shared save stayed selected, and the next start put it over everything played since.
- Launcher: a save the game made just before it was closed was overwritten by the older shared one. It asks now.
- Launcher: a server left running by a closed launcher kept the old save and password. This kit's own is stopped first.
- A host who couldn't fetch the other player's newer save could still upload over it by hand or with `/passhost`.
- The `.story-coop-active` marker was written after the save: cut short, the co-op save was backed up as the personal one.

In the session (`SESSION_NO` counts them):

- After a quick reconnect the host's markers and objective were never told again; in mid-mission all script markers were.
- After a server restart a 0.9.1 host was switched back to the character in the settings.
- "Reunite" or "Pass Story Host" pressed while offline was carried out on coming back.
- A clock held still by a mission made the friend's sky run a quarter of an hour ahead and back.
- A skip the game refused used up both votes, and the friend could not vote again.
- After `/passhost` the old host's objective was told back as the new host's own.
- 0.9.1 made a player's car inside one the game was still taking in.
- `meta.json` open elsewhere while a save came in: the friend never heard of that save.

**Only a session can show** the in-session ones. Not looked at again: the cars' and people's sync (swept in 0.8.x).

### Netcode measured again (2026-12-17)

As good as 0.8.1. 0.8.0, 0.9.0 and 0.9.2 in alternation on one PC; 0.8.1 is what was written down then (no source kept).

| How late the friend sees the host / the host sees the friend | 0.8.0 | 0.8.1 (then) | 0.9.0 | 0.9.2 |
|---|---|---|---|---|
| Good link, 34 and 25 fps (simulated) | 40 / 46 ms | 28 / 36 | 28 / 36 | 28 / 36 |
| 25 to 55 ms, 2 % lost (simulated) | 85 / 68 | 77 / 59 | 76 / 60 | 76 / 60 |
| 15 to 25 ms, 10 % lost (simulated) | 59 / 54 | 50 / 44 | 50 / 44 | 50 / 44 |
| Real sockets, PC idle (median of 3) | 59 / 58 | 51 / 48 | 55 / 55 | 55 / 55 |
| The same, 24 busy threads (every core) | 116 / 127 | 54 / 52 | 60 / 59 | 59 / 59 |
| The same, 48 busy threads | 259 / 284 | 53 / 52 | 58 / 59 | 59 / 59 |

Simulated rows: 0.9.x with 40 seeds, 0.8.0 with 4. About one real-socket run in four is 10 to 18 ms worse, in every
version. `real_sockets.rs` now runs its link and its copy of the mod's loop at raised priority: without that a busy PC held
up the test itself (93 ms for 0.9.2 with 24 busy threads). The kits weren't packaged again: only that test changed.

The "01:47" of the baseline save is when its file was written, not the time in the game.

---

# Handoff: Story Co-op 0.9.1

## 0.9.1: the audit (`coop_audit.md`)

Built, tested and packaged; not yet played. Send the friend the new `dist\StoryCoop-Friend-Kit.zip`: the server still
takes 0.9.0, but the fixes on their side (settings, safe save replacement) need the new kit. The 0.9.0 programs and
source are in `dist\previous-0.9.0`.

Fixed, with tests where a test can reach it (the rest needs a session):

- `/passhost` and `/swap` only from the Story Host; a swap is no longer undone by the host's game.
- The shared save carries no `SettingsProfileSettings`; only a whole save is accepted; uploads only from the Story Host.
- Save folders are swapped whole (launcher, scripts, live sync); a file in use changes nothing. Replaced ones are kept.
- HTTP slots per stranger and time limits; upload retries back off; backups pruned by number.
- The clock is the Story Host's (`Event::Clock`, host to server). The 0.1.1 logs show the
  server's clock in place of the save's. **Only a session can show** that the host's time is read right and the friend follows it.
- A car copy is not deleted with someone in it (only a session can show it).

Left as it is:

- The pause menu stays held also when you are alone in a session: that is what was asked for in 0.7.0.
- No encryption of our own: the README says to use a VPN or a throwaway password.
- Not bugs: the save download's 15 s limit is per read, not for the whole download; the tick runs on through loading;
  the kits' `REVIVED_GAME_THREAD=0` still reads the player in the game's frame, and `net_quality` models that loop.
- The netcode optimisations in the audit: not done, none was measured.
- New event types must wait for a minor version (an older patch drops the whole packet).

---

# Handoff: Story Co-op 0.9.0

Written 2026-12-17. (`docs/HANDOFF.md` is an old upstream file, unrelated.)

**Status:** 0.9.0 is built, tested and packaged into `dist\Host-Kit`, `dist\Friend-Kit` and
`dist\StoryCoop-Friend-Kit.zip`. **None of it has run in the game.** Nothing after 0.1.1 has been played in a real session.
The 0.8.1 programs and handoff are in `dist\previous-0.8.1` (no copy of its source was kept; what 0.9.0 added is in new
files and small hooks, listed below).

**Both PCs need 0.9.0:** it doesn't play with 0.8.x.

## The request

Add what Menyoo DX12 has and this mod hadn't: mission markers, car radio, building doors, shared cutscenes, objective text;
and the radio has to work with the user's own radio plugin, which the friend has as well.

## What was added

Everything is in `client/src/game/together/`, one file each; what goes between the games is `Event::Story`
(`crates/revived-proto/src/story.rs`, `docs/protocol.md`), relayed by `server/src/story.rs`.

| File | What | How |
|---|---|---|
| `marks.rs` | mission markers | those a script holds that weren't there before the mission; made here with the game's own blip calls |
| `words.rs` | objective line | the game's cached-objective line, only written while empty or ours |
| `radio.rs`, `plugin.rs` | car radio | AUDIO script commands; the plugin through two exports (`cr_coop_state`, `cr_coop_follow`) |
| `doors.rs` | doors | OBJECT door commands; unlocked through the scripts' flag layer, given back afterwards; the friend's game never unlocks the host's |
| `scene.rs` | cutscenes and the people in them | the scene is made, loaded, placed, started and let go of as the game's own code does |
| `sites.rs` | addresses | 23 functions with their first 16 bytes; a group whose bytes differ stays off |

Radio plugin (`..\radio-mod\custom-radio`): `coop_radio.hpp`, `coop_tick` in `plugin.cpp`, `RadioEngine::follow`.

## What is known and what isn't

Known: every address is right for 1.0.2.1 (`everything_is_where_it_is_expected` against the game's image); the decisions (what is
told, what isn't told back) have tests; the relay, a late joiner and a host who leaves have tests; the plugin follows a song in
its playback test.

**Only a session can show**, riskiest first:

1. Cutscenes on the friend's PC: whether a scene with no script behind it brings its own actors and takes the camera. If the
   game closes, the guard puts that scene on a list and it isn't tried again.
2. Which markers count as the mission's. Too many: look at `marks_tell`.
3. Whether `_CHANGE_ENTITY_RADIO_STATION` moves the dial of the car the player sits in, and whether
   `_FORCE_RADIO_STATION_TRACK` changes the song at once or at the next one.
4. Doors that shut by themselves in one game and not in the other.

The world log has `marks`, `radio` and `cutscene` events.

## Learned about the game (1.0.2.1)

- The cutscene on the screen: `u32` at `0x8002EDC` (0 = none). A scene: name hash +0x5C, asset id +0x70, flags +0x80, playlist
  +0x9A8, state +0x43C (6 to 9 running, 10 done), time +0x460.
- The scene object's script commands are registered in fn `0x1D7B380` by `joaat` of their names, so they can be named.
- Scene handles count references: keep `0x522190`, let go `0xD85ED0`.
- Skipping is forbidden during parts of a scene by bit 0x20 of +0x496, which the scene sets itself: don't touch it.
- Menyoo 4.3.1 passes the playlist where the flags belong, and 7 where the game passes 0 or 2 for a door. Its unit tests hold real
  addresses (`src/trainer.rs`, `v430_...` and `v431_...`).

## What is left

1. Send the friend `dist\StoryCoop-Friend-Kit.zip` and `..\radio-mod\share\GTA6-Radio-Stations.zip` (new plugin build).
2. The user's own game still has the old plugin build unless they said yes to installing it (old one:
   `..\radio-mod\backup-before-coop`).
3. First session: the list above, and still open from before: the pause menu (0.7.0), damage (0.8.0). Then
   `python tools\diagnose\compare_worlds.py`.

## Good to know

- `story-coop-mod` is not a git repository; `CLAUDE.md` and `AGENTS.md` here describe the upstream team's workflow, not this copy.
- If the source changes: `cargo test --release --workspace`, **then** `cargo build --release` here and in `launcher` (tests leave
  their own `revived.dll` behind), then `kit\package-kits.ps1` with the kit's programs and the game closed. It keeps the shared
  save, settings and logs in `dist\Host-Kit`.
- The launcher shows `COOP_VERSION` in `launcher/src/story_coop.rs`: change it with the version in `Cargo.toml`.
- Both `target` folders are deleted after packaging.
- To check the addresses again:

  ```powershell
  $env:REVIVED_IMAGE = "H:\Downloads\Larp\cache\images\larp-image-b99f876b74d4a77f.dll"; cargo test --release -p revived --lib -- --ignored expected
  ```

- To measure a sync change: `net_quality` (`-p revived --test net_quality -- --nocapture`), `event_flow` (`-p revived-server`),
  `real_sockets` (`-p revived --test real_sockets -- --ignored --nocapture`).
