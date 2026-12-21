# GTA VI Online Story Mode Co-op (Jason & Lucia)

Built on **ReVIved-MP** for GTA VI (`game_scarlett_master.exe`, Xbox Series `1.0.2.1`) across **LarpCity**, **`larp-more-better`**, **VODKA**, **Nerr**, and **Bandaid**, tailored for 2-player online Story Mode co-op with independent cameras, automatic **Jason + Lucia** protagonist roles, and a **shared savegame**.

## Supported Runtimes (`0.9.5`)
Point the launcher's **Settings** tab (or the CLI script) at your runtime folder — it auto-detects:
- **LarpCity (`larp`)**: `bin\larp.exe`, mods in `mods\`, saves in `data\` (or `options.ini` `data_dir`).
- **`larp-more-better`**: `bin\larp.exe` / `bin\larp-znver5.exe`, mods in `mods\`, saves in `data\` (or `options.ini` `data_dir`).
- **VODKA**: `vodka.exe`, reads `launcher-config.json` (portable or `%APPDATA%\app.skuza.vodka\`), mods in `mods\`.
- **Nerr**: `runtime\bin\larp.exe`, mods in `runtime\mods\`, saves in `runtime\data\` (or `runtime\data-dir.txt`).
- **Bandaid**: `bin\bandaid.exe` / `bandaid.exe` / `target\release\bandaid.exe`, loads `mods\story-coop.dll` via `LARP_MFG_UNLOCKER_DLL`, saves in `options.ini` `data_dir` or `%LOCALAPPDATA%\larp\data`.

Host and Friend do not need to use the same runtime fork — e.g., Host on LarpCity can play with Friend on VODKA, Nerr, `larp-more-better`, or Bandaid.

## Shared Savegame
Pick any of your personal save slots (or an existing co-op campaign `.zip`) in the launcher's **Saves** tab — the launcher packages it into `shared-save\current.zip` automatically.
- Both you and your friend keep your own personal saves untouched — the launchers back up your personal saves to `<runtime>\save-backups\personal-*\` before activating Story Co-op, and **`Restore-Personal-Saves.cmd`** (or the Saves tab button) switches you back anytime.
- Your personal graphics/audio/control settings (`SettingsProfileSettings`) stay on your own PC: they are not part of the shared save.
- If your runtime holds a newer save than the shared one (the game was closed right after saving, or you played alone meanwhile), **Host & Play** asks which of the two goes on. The other one is kept in `shared-save\backups\`.
- A save that a later launch or restore replaces is kept too (`<runtime>\save-backups\previous-*\`, the last 5). Close the game before launching or restoring: with the save folder in use, nothing is changed.

## Quick Start

### 1. Connect Both PCs (Pick One)
- **Radmin VPN** or **Tailscale** / **ZeroTier** (easiest — zero router setup; share your `26.x.x.x` or `100.x.x.x` IP).
- **Or Port Forward** on the Host's router:
  - **UDP `7777`** (real-time gameplay sync)
  - **TCP `7778`** (shared savegame download & live sync)

Port forwarding sends everything unencrypted, the session password included: anyone on the path can read it. Set a password you use nowhere else, or use one of the VPNs, which encrypt.

### 2. Host PC (You — Jason by default)
1. Open the **`Host-Kit`** folder and double-click **`StoryCoop-Launcher.exe`** (or CLI fallback `Host-StoryCoop.cmd`).
2. In the **Saves** tab, pick **any savegame** you want:
   - Your active co-op campaign (`shared-save\current.zip`),
   - **Any individual personal save slot** from your LarpCity saves (auto-detected with mission titles & timestamps!),
   - Named campaign snapshots (`campaigns\*.zip`), rolling backups, or any custom `.zip` / save folder!
3. On the **Host** tab, choose **Jason** or **Lucia**, check your preset (`Series X` / `Series S`), and click **Host & Play**.
4. Share your IP (click **Copy** in the right-hand Quick Stats panel, or send your Public IP if port-forwarded).

### 3. Friend PC (Lucia by default)
1. Send your friend **`StoryCoop-Friend-Kit-v0.9.5.zip`**.
2. They extract it and double-click **`StoryCoop-Launcher.exe`** (or CLI fallback `Join-StoryCoop.cmd`).
3. In the **Settings** tab they confirm their runtime folder (LarpCity, `larp-more-better`, VODKA, Nerr, or Bandaid), then on the **Join** tab they enter your Host IP and click **Check Host** -> **Download Save & Join**.
4. The launcher automatically:
   - Downloads your exact latest shared save (SHA-256 verified) over TCP `7778`,
   - Backs up their personal saves safely (keeps their own `SettingsProfileSettings`),
   - Installs `story-coop.dll`, and
   - Launches the game connected to you!
5. As soon as they load into the world, the mod automatically switches them to **Lucia**!

## In-Game Controls (F8 Menu)
Press **F8** in-game and open **`Story Co-op`** (first item on the main menu):
- **Your role / Shared save**: live status readout (`Jason (Story Host)` / `Lucia (With Host)` or `Lucia (Roaming)` + current save revision).
- **Reunite with Partner**: instantly teleports you next to your partner (or directly into a passenger seat if they're driving).
- **Pass Story Host to Partner** (`/passhost`): saves & transfers Story Host to your partner (keeping you as Jason and your friend as Lucia) so your friend can lead **Lucia-only** missions natively! Only the current Story Host can do this.
- **Stealth Wingman (Solo Stealth)** (`/stealth`): ghosts your body on Host's screen during solo stealth missions so guards don't get alerted while you tag along.
- **Lock mission markers while roaming** (`on` by default): prevents accidental story mission starts while roaming during Host's mission (turn off in 1 click if a specific store robbery checks the mission flag).
- **Swap Jason / Lucia** (`/swap`): swaps protagonist roles on the fly. Story Host only, outside missions.
- **Sync Shared Save Now**: forces an immediate save upload (Story Host) or download (Partner).
- **Auto-reunite after cutscenes** (`on` by default): automatically moves Partner to Host if a mission cutscene teleports Host away (automatically skipped if Partner is roaming far away on their own).

## Handling Jason-Only & Lucia-Only Missions
You have **three seamless ways** to play solo-character missions:
1. **Play the Solo Mission Together (Wingman Co-op)**: Stay within `160 m` of the Story Host. All mission enemies and mission vehicles sync to you, your shots damage the Host's mission enemies, and you can ride shotgun or drive getaway. For stealth-only sections, toggle **`Stealth Wingman`** in F8.
2. **Roam Vice City & Rob Stores While Host Does the Solo Mission**: Drive more than `220 m` away from the Story Host. The server automatically gives you your **own live local Vice City area** (full traffic, pedestrians, police, and working unscripted store robberies!) while locking accidental Story Mission starts until Host finishes. Drive back within `160 m` (or press **Reunite**) anytime to rejoin the mission!
3. **Who Leads a Lucia-Only Mission?**:
   - **Pass the Torch (recommended for big Lucia missions)**: Press **`F8 -> Story Co-op -> Pass Story Host to Partner`** (or `/passhost`). Your save auto-uploads and syncs to your friend, Story Host transfers to your friend (they stay **Lucia**, you stay **Jason**!), and they load the synced save and lead the Lucia-only mission natively while you wingman or roam & rob stores! When finished, their autosave syncs straight back to you.
   - **Quick Character Wheel Switch**: Or Host can simply switch to Lucia via GTA VI's normal character wheel — the mod never fights Host's protagonist and automatically flips Partner to Jason until Host switches back!

## How Shared Saves & Dual Missions Work
- **Smart Hybrid World Authority**: Within `160 m`–`220 m` of Story Host, Host ALWAYS keeps world authority (Partner can't steal the mission area by getting wanted); past `220 m`, Partner gets their own live roaming area for robberies!
- **Mission-Aware AI Partner Binding**: Only deduplicates/binds AI Lucia when Friend is nearby (`<= 150 m`) AND AI Lucia is actually active in the mission (`<= 120 m` or script-owned) — never drags a safehouse partner into a solo Jason mission!
- **Automatic Live Save Sync**: Whenever the active Story Host completes a mission (autosave) or saves manually, `story-coop.dll` detects the updated save, uploads it to `story-coop-server.exe` (keeping up to 20 rolling backups in `shared-save\backups\`), and pushes the new revision to the other player automatically.
- **One time of day.** The friend's clock follows the Story Host's game, so the save's own time stays.
- **Missions still run on the Story Host's PC.** What the Partner sees of them is listed below.

## The Mission on Both Screens (new in 0.9.0)
- **Mission markers.** The Host's mission markers are on the Partner's map and minimap too, and move with their target.
- **Objective text.** The Host's objective comes up on the Partner's screen. If the Partner's own game has an objective of its own, that one stays.
- **Car radio.** Both hear the same station in a car, and as near as the game allows the same song at the same place. Driver or passenger: whoever changes it last decides.
  - **With the Custom Radio plugin on both PCs** its stations are shared too. The two live stations are found by their name in `stations.txt`. On **Custom** both hear the same song if both have it (a music file with the same file name, or the same YouTube link); otherwise the game says which song the other one is playing. Plex, Spotify and Apple Music are not shared. Both PCs need the plugin's newest build for this; with an older one only the station is shared.
- **Doors of buildings.** A door one of you opens or shuts does the same for the other. A door the Host's mission unlocked is unlocked for the Partner while they are with the Host.
- **Cutscenes.** A Partner within `220 m` of the Host watches the mission's cutscenes as well, at the same place in them.
  - **Skipping:** the Host's normal skip button works as always and ends it for both. Or vote: hold **Enter** (or **A / Cross**); when both have voted, it is skipped, if the game allows skipping at that moment.
  - **If the Partner's game closes during one,** that cutscene is never shown on that PC again (`Larp\mods\story-coop-skipped-scenes.txt`; delete the file to try again). All of them can be turned off in **F8 -> Story Co-op -> Watch the host's cutscenes**.

## How the World Stays the Same on Both PCs
- **One world.** Near the Story Host, the friend's game makes no traffic or pedestrians of its own; everything it shows comes from the Host's game. What a script in the friend's game won't let go of is hidden. Past `220 m` the friend's game runs its own area again.
- **One moment.** The Host's player, car, traffic and pedestrians are all drawn at the same moment, about `0.05 s` ago on a good connection (`0.1 s` across the country), so a car the Host hits is where the Host hit it, and shots, broken glass and dents show when the one who caused them gets there. The delay follows the connection; a single hitch doesn't raise it.
- **Ready before you arrive.** Cars are sent for where each player will be in the next few seconds, and the ones reached first are made first.
- **A car belongs to whoever drives or hits it.** When the friend rams one of the Host's cars, the friend's game runs it until it has come to rest, and the Host's game follows; then it is the Host's again. Cars that a mission is moving, and all pedestrians, stay with the Host.
- **Every frame with its own time.** What a game sends is what one of its frames had, with that frame's time, so it moves evenly on the other PC also when the games run at 25 to 35 frames a second.
- **A lost connection comes back by itself.** After 10 seconds of silence (at once when the server was started again) the game says so, and you are back in as soon as the Host can be reached; nobody has to start the game again.
- **The Story Host is the one on the PC the server runs on,** whoever is in first, until they pass it on with `/passhost`. A friend who is in alone plays in their own world, and their saves are not shared. A save made meanwhile is fetched then.
- **The pause menu stops the world when alone, and keeps it running when a friend is connected (0.9.4).** While you are not connected or hosting solo, pause stops the world as usual. While another player is connected, opening the pause menu, map, or settings on either PC keeps the world running for both (traffic drives on, your partner keeps moving, and your character/car ignores menu input). If your friend joins while you are already paused, the world starts running again with your menu still open; when they leave, pause stops the world again. You can be hurt while the world runs behind the menu, so stop somewhere safe. To always pause in co-op too, set `REVIVED_MENU_PAUSES=1` before starting the launcher.
- **Both PCs need the same version.** The server turns away a friend whose first two version numbers differ (0.8 and 0.9 don't mix).

## Logs: Finding Out Why the Two Games Differ
Both games log what they show (players, cars, traffic, pedestrians, clock, weather, mission) with the server's clock on every line. While you play, the friend's game sends its logs straight to the Host over TCP `7778`, with the same password as the shared save; only connected players can send.

- **On the Host PC:** `Host-Kit\logs\` gets both players' logs: `host-<name>-...` and `friend-<name>-...`. `-world-1.jsonl` is the world log, `-mod.log` the mod's own.
- **Compare them:** `python tools\diagnose\compare_worlds.py` in the `story-coop-mod` folder. It lists how far apart the two games were and when something went wrong (someone shown in a car they had left, a car going back and forth, two cars in one place).
- **On each PC:** `Larp\mods\story-coop-logs\` keeps that PC's own world logs (the newest 20).
- **Turn it off:** set `REVIVED_LOG_UPLOAD=0` (nothing is sent) or `REVIVED_WORLD_LOG=0` (nothing is logged or sent) before starting the launcher.

**Update both PCs together.** The fixes for cars and traffic are on the side that shows them, so a friend on the old version still sees the old problems.

## Returning to Solo Play
Run **`Restore-Personal-Saves.cmd`** to restore your personal saves from `Larp\save-backups\` and move `story-coop.dll` to `Larp\mods-off\`.
