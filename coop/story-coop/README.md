# GTA VI Story Co-op Mode (Jason & Lucia)

[![Windows 10 / 11](https://img.shields.io/badge/Windows-10%20%7C%2011-B57BFF?style=for-the-badge&labelColor=101013)](https://github.com/voidlab5/story_coop_mode/releases/latest)
[![Version 0.9.5](https://img.shields.io/badge/Story%20Co--op-0.9.5-E040FB?style=for-the-badge&labelColor=101013)](https://github.com/voidlab5/story_coop_mode/releases/latest)
[![Written in Rust](https://img.shields.io/badge/written%20in-Rust-B57BFF?style=for-the-badge&labelColor=101013)](Cargo.toml)
[![License GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-6E48A8?style=for-the-badge&labelColor=101013)](LICENSE)

**2-player online Story Mode co-op for GTA VI** (Xbox Series build `1.0.2.1` on PC), built on [ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP). Play through the story together as **Jason and Lucia** with independent cameras, a live-synced shared savegame, synced traffic, missions, cutscenes, doors, and car radio — across **LarpCity**, **larp-more-better**, **VODKA**, **Nerr**, and **Bandaid**.

> **Download the latest release:** [GitHub Releases](https://github.com/voidlab5/story_coop_mode/releases/latest) — grab **`StoryCoop-Host-Kit-v0.9.5.zip`** for the host PC and **`StoryCoop-Friend-Kit-v0.9.5.zip`** for the joining player.

> [!IMPORTANT]
> **Unofficial fan project.** Not affiliated with, endorsed, or approved by Rockstar Games, Take-Two Interactive, Microsoft, or Xbox. **No game files, game code, saves, keys, or download links are included here.** Sessions run exclusively on player-hosted servers and never connect to Rockstar or Xbox services. Licensed under **GPL-3.0-or-later** — see [LEGAL.md](LEGAL.md) and [LICENSE](LICENSE).

---

## Supported Runtimes (`0.9.5`)

Story Co-op automatically detects which GTA VI `1.0.2.1` runtime you point it to (in both `StoryCoop-Launcher.exe` and the PowerShell CLI scripts) and mixes players across different runtimes seamlessly — for example, a Host on LarpCity can play with a Friend on VODKA, Nerr, `larp-more-better`, or Bandaid.

| Runtime | Detected Executable | Mod Path & Loader | Save Location (`7952987A\saves\`) | Notes |
|---|---|---|---|---|
| **LarpCity (`larp`)** | `bin\larp.exe` | `mods\story-coop.dll` (built-in loader) | `data\` (or `options.ini` `data_dir`) | Launches via `bin\launch.ps1` / `series-*.cmd`. |
| **`larp-more-better`** | `bin\larp.exe` or `bin\larp-znver5.exe` | `mods\story-coop.dll` (deferred loader) | `data\` (or `options.ini` `data_dir`) | Compatible with `LARP_TLS_ELIDE` / `LARP_TLS_KEEP_INDEX` and `disp8`/`disp32` TLS thunks. |
| **VODKA** | `vodka.exe` | `mods\story-coop.dll` (`LARP_MODS_DIR`) | `launcher-config.json` `paths.data_dir` (fallback `data\`) | Reads portable or `%APPDATA%\app.skuza.vodka\launcher-config.json`. |
| **Nerr** | `runtime\bin\larp.exe` | `runtime\mods\story-coop.dll` (built-in loader) | `runtime\data\` (or `runtime\data-dir.txt`) | Launches `runtime\bin\larp.exe` directly without `LARP_MODS_DISABLE`. |
| **Bandaid** | `bin\bandaid.exe`, `bandaid.exe`, or `target\release\bandaid.exe` | `mods\story-coop.dll` via `LARP_MFG_UNLOCKER_DLL` | `options.ini` `data_dir` (fallback `%LOCALAPPDATA%\larp\data`) | Launches `bandaid.exe` directly so `scripts\launch.ps1` does not clear `LARP_MFG_UNLOCKER_DLL`; preserves your `options.ini`. |

> [!TIP]
> All 5 runtimes must run the **Xbox Series `1.0.2.1`** build (`game_scarlett_master.exe`, title image `larp-image-*.dll`). Both players only need matching Story Co-op mod versions (`0.9.x`) — you do not need to run the same emulator fork on both PCs.

---

## Features

- **Multi-runtime support (`0.9.5`)** — Auto-detects **LarpCity**, **`larp-more-better`**, **VODKA**, **Nerr**, and **Bandaid** in the launcher and CLI scripts, including each runtime's save directory, mod loader, TLS thunk layout, and config format.
- **Automatic Jason & Lucia roles** — Host plays Jason (or Lucia) and the joining partner automatically switches to the other protagonist. Swap roles outside missions anytime (`/swap`), or pass Story Host to let your partner lead Lucia-only missions (`/passhost`).
- **Live shared savegame sync** — Host picks any personal save slot (or active co-op campaign) in the launcher. Partner downloads it automatically (SHA-256 verified) over TCP `7778`. Every autosave or manual save by the Story Host syncs automatically with up to 20 rolling backups. Personal saves are backed up safely and graphics/audio/control settings (`SettingsProfileSettings`) stay local to each PC.
- **Hybrid world authority (mission wingman + free roaming)** — Within `160 m`–`220 m` of the Story Host, both players share one live world (host traffic, pedestrians, mission enemies, mission vehicles, police, weather, and game clock). Past `220 m`, the partner automatically gets their own live local area to roam or rob stores while locking accidental story mission starts.
- **Missions on both screens** — Synced mission map/minimap markers, objective text, building doors, shared car radio (with optional Custom Radio plugin support), and shared cutscenes within `220 m` (with skip voting).
- **Vehicle & combat sync** — Ride together as driver and passenger, damage and vehicle parts sync across screens, dynamic vehicle handoff when ramming traffic, and partner shots damage the host's mission enemies.
- **Co-op-aware pause menu (`0.9.4`)** — When playing or hosting alone, pausing stops the world as usual. When both players are connected, opening the pause menu, map, or settings on either PC keeps the world running for both while blocking character/vehicle inputs behind the menu. If a friend joins while you are already paused, the world resumes automatically. (Set `REVIVED_MENU_PAUSES=1` to force pausing in co-op.)
- **In-game F8 Story Co-op menu** — Reunite/teleport to partner (or straight into their passenger seat), Pass Story Host, Stealth Wingman mode for solo stealth sections, toggle mission lock while roaming, manual save sync, and full trainer/diagnostics tools.
- **Automatic reconnect & diagnostic logs** — Drops reconnect automatically without restarting the game. Both games record synchronized world logs sent to `Host-Kit\logs\` for comparing desyncs via `tools\diagnose\compare_worlds.py`.

---

## Quick Start

### 1. Connect Both PCs
Pick one:
- **VPN (easiest, encrypted):** **Radmin VPN**, **Tailscale**, or **ZeroTier** — share your `26.x.x.x` or `100.x.x.x` IP with zero router configuration.
- **Port forwarding** on the host's router:
  - **UDP `7777`** — real-time gameplay sync
  - **TCP `7778`** — shared savegame download & live sync

> [!NOTE]
> Direct port forwarding sends session traffic unencrypted (including the session password). Use a throwaway session password or connect over an encrypted VPN.

### 2. Host PC
1. Download and extract **`StoryCoop-Host-Kit-v0.9.5.zip`**.
2. Run **`StoryCoop-Launcher.exe`** (or CLI fallback `Host-StoryCoop.cmd`).
3. On the **Settings** tab, point the launcher to your runtime folder (**LarpCity**, **larp-more-better**, **VODKA**, **Nerr**, or **Bandaid**). The detected runtime badge updates automatically.
4. On the **Saves** tab, choose any of your personal save slots (or an existing co-op campaign / `.zip`).
5. On the **Host** tab, pick **Jason** or **Lucia**, select your preset (`Series X` / `Series S`), and click **Host & Play**.
6. Share your IP (VPN or public) with your partner.

### 3. Friend PC
1. Download and extract **`StoryCoop-Friend-Kit-v0.9.5.zip`**.
2. Run **`StoryCoop-Launcher.exe`** (or CLI fallback `Join-StoryCoop.cmd`).
3. On the **Settings** tab, confirm your runtime folder (**LarpCity**, **larp-more-better**, **VODKA**, **Nerr**, or **Bandaid**).
4. On the **Join** tab, enter the host's IP (and password if set), click **Check Host**, then **Download Save & Join**.
5. The launcher backs up your personal saves (keeping your own `SettingsProfileSettings`), downloads the host's shared save, installs `story-coop.dll`, and launches the game.

### Returning to Solo Play
Click **Restore Personal Saves (Solo)** in the launcher's **Saves** tab, or run **`Restore-Personal-Saves.cmd`** inside your kit folder (with the game closed) to restore your personal saves from `<runtime>\save-backups\` and move `story-coop.dll` aside to `<runtime>\mods-off\`.

---

## Where to Find Logs (for Bug Reports)

- **Host PC (contains BOTH host & friend logs):**
  - `Host-Kit\logs\` — `host-<name>-...` and `friend-<name>-...` (`-mod.log` + `-world-1.jsonl`).
- **Each PC's local mod logs:**
  - **LarpCity / `larp-more-better` / VODKA / Bandaid:** `<runtime>\mods\story-coop-host.log` or `story-coop-friend.log`, plus `<runtime>\mods\story-coop-logs\`.
  - **Nerr:** `<runtime>\runtime\mods\story-coop-host.log` or `story-coop-friend.log`, plus `<runtime>\runtime\mods\story-coop-logs\`.

---

## In-Game Controls (`F8` Menu)

Press **`F8`** in-game and select **`Story Co-op`**:

| Option | Command / Action | Description |
|---|---|---|
| **Reunite with Partner** | — | Teleports next to your partner, or directly into a free passenger seat if they are driving. |
| **Pass Story Host to Partner** | `/passhost` | Uploads your save and transfers Story Host to your partner (keeping your current characters) so they can lead Lucia-only missions natively. Story Host only, outside missions. |
| **Stealth Wingman** | `/stealth` | Ghosts the partner's body on the host's screen during solo stealth sections so guards aren't alerted. |
| **Lock mission markers while roaming** | Toggle (`on`) | Prevents accidental story mission triggers while roaming far from the host during a mission. |
| **Swap Jason / Lucia** | `/swap` | Swaps protagonist roles on the fly. Story Host only, outside missions. |
| **Sync Shared Save Now** | — | Forces an immediate save upload (Story Host) or download (Partner). |
| **Watch the host's cutscenes** | Toggle (`on`) | Plays the host's mission cutscenes on the partner's screen when within `220 m`, with the people in them. Only the Story Host can skip one. |
| **Auto-reunite after cutscenes** | Toggle (`on`) | Moves the partner to the host if a cutscene teleports them away (skipped when roaming far away). |

---

## Handling Solo-Character Missions

1. **Wingman Co-op:** Stay within `160 m` of the Story Host. Mission enemies and vehicles sync to both players, your shots damage the host's mission enemies, and you can toggle **Stealth Wingman** for stealth segments.
2. **Roam While Host Runs a Solo Mission:** Travel past `220 m` to get your own live Vice City area (traffic, peds, police, store robberies) while keeping story triggers locked until the host finishes.
3. **Lucia-Only Missions:** Use **`F8 → Story Co-op → Pass Story Host to Partner`** (`/passhost`) so your partner loads the synced save and leads the Lucia mission natively, or switch with the normal character wheel (the mod automatically flips the partner to Jason).

---

## Building from Source

Requires Rust (Windows `x86_64-pc-windows-msvc` toolchain) and PowerShell.

```powershell
# 1. Run workspace tests
cargo test --release --workspace

# 2. (Optional) Verify game memory signatures against your cached title image
$env:REVIVED_IMAGE = "path\to\larp-image-b99f876b74d4a77f.dll"
cargo test --release -p revived --lib -- --ignored expected

# 3. Build release binaries (mod DLL + server + GUI launcher)
cargo build --release
Push-Location launcher
cargo test --release
cargo build --release --bin story-coop-launcher
Pop-Location

# 4. Package kits (optionally into a separate folder with -OutDir and -VersionTag)
.\kit\package-kits.ps1 -OutDir dist\multi-runtime-0.9.5 -VersionTag v0.9.5
```

---

## Project Layout

| Path | Description |
|---|---|
| `client/` | `story-coop.dll` (`revived` crate) — in-game hook, world/vehicle/ped/mission/radio/cutscene sync, pause handling, save watcher, F8 menu |
| `server/` | `story-coop-server.exe` — UDP gameplay relay, hybrid area authority, TCP save-sync & log server |
| `launcher/` | `StoryCoop-Launcher.exe` — GUI launcher for host & friend (5-runtime auto-detection, save picker, safe backups, server management) |
| `crates/revived-proto` | Shared wire protocol (`Event`, `PlayerState`, `AmbientEntity`, `Story` sync) |
| `crates/revived-net` | UDP/TCP networking, reliability, clock sync, and safe archive path checks |
| `kit/` | Packaging script (`package-kits.ps1`), multi-runtime CLI launchers, teleport presets (`locations.tsv`), server template, and kit README |
| `tools/diagnose/` | World log diagnostics (`compare_worlds.py`, `log_digest.py`) |
| `HANDOFF.md` | Release changelog and engineering notes (`0.9.0` – `0.9.5`) |

---

## Credits & License

- Built on **[ReVIved-MP](https://github.com/DerpyLeader/ReVIved-MP)** (GPL-3.0-or-later).
- Compatible with **LarpCity (`larp`)**, **`larp-more-better`**, **VODKA**, **Nerr**, and **Bandaid** (all running the Xbox Series `1.0.2.1` title build).
- Licensed under the **GNU General Public License v3.0 or later** ([LICENSE](LICENSE)). See [LEGAL.md](LEGAL.md) for full notices and third-party attributions.
