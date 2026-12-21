# ReVIved Launcher

The window players use to set up larp, join or host a ReVIved session, written in Rust (egui). Its version is its
own, separate from the mod's `0.<milestone>.<n>`.

## What it does (3.0)

A top bar (palm and wordmark, the pages, servers up, players online, the launcher's and the mod's versions) over the
pages below. Colours come from `src/theme.rs` (Original, Slate, Daylight, Leonida dusk, Warming), the values of the
Launcher 3.0 mockups.

| Page | What |
|---|---|
| **Servers** | `src/servers.rs`: asks every server it knows (favourites, recent ones, the one it hosts) and the local network's broadcast addresses on the default port with the status query (`RVQ1`, `revived-proto::info`, servers 0.0.79+), and lists name, tags, players, ping (lowest and highest seen), uptime, version. Quick stats for the picked one (players by name, peak seen, world sync, PvP, description), **JOIN**, favourites (star), filters (has space, my version, no password, ping under 80), search, refresh and auto-refresh every 30 s. **Quick Join** ranks the answers by your ping and player-count limits (`servers::quick_join`). An update banner when GitHub has a newer release. |
| **Join** (the old Play, reached from Servers) | Player name (the server's rule: 1-24 bytes), console (Series S/X), the host's address and port, password (never saved), recent servers, which save to start from, extra `REVIVED_*` settings. **LAUNCH** shows its steps first, then: puts the release's `mods\revived-*.dll` in `Larp\mods` (older ReVIved DLLs to `mods-off`, never deleted), swaps the save if one was chosen (larp's current save moves to `Larp\save-backups\<time>\`), and starts larp's own `series-s.cmd` / `series-x.cmd` with the same `REVIVED_*` settings as `tools/tester-release/Join-Larp.ps1`, its log going to a new session folder. **No mods** starts plain larp (`LARP_NO_MODS=1`). **Split screen** (A121) starts two games side by side: game 1 on `Larp\data`, game 2 on a fresh copy (`Larp\data-p2`) once game 1 is in the world, each with Mouse & keyboard or Controller 1-4. Those two and No mods start `bin\larp.exe` directly with launch.ps1's switches (`larp::direct_command`). |
| **Host** | Server listing (name, description, up to 5 tags, max players, welcome message), lobby type, PvP, password, address and port, world sync; presets (built-in and your own, no passwords). **Splitscreen** card (3.0.1): a second player on this PC plays too, on a controller, with the two windows side by side or top and bottom; with it on, **Play on this PC (2 players)** starts both games on the running server (`split::Layout`), and it's saved with presets. A preview of the listing, the address to send (copy), **START SERVER**: writes `server\revived-server.toml` (`host::server_toml`), runs `revived-server.exe --config`, shows its output. |
| **Saves** | larp's current save with each slot's in-game title (read from the save header): **Back up now**, **Export as zip…** (to send a friend; it imports with "Add save zip…"), **Keep it as a slot**. **Save slots**: named saves in `%APPDATA%\ReVIved\slots\<name>\`: Load now, Next launch, Export, Rename, Delete (two clicks). **Backups**: every swap leaves one in `Larp\save-backups\<time>\` (never overwritten, even two in one second): Restore, Export, Delete. **Saves from elsewhere**: folders or zips the player added, or found in `Downloads\revived\saves`. Nothing that touches larp's own save runs while larp is open. |
| **Sessions** | Every launch, newest first, from its folder `%APPDATA%\ReVIved\sessions\<time>\` (`session.toml`, `client.log`, `client-2.log`): how long, players (most at once, who), ping (average, lowest, highest from the 5-second summary lines), out-of-sync counts (car and traffic corrections, turn snaps, unknown weapons, dropped shots and hits, slow ticks of all ticks, game stalls) and errors. Also the older `Larp\mods\revived-lan-client.log` from Join-Larp. |
| **Settings** | Themes (cards drawn in each theme, a preview, follow Windows' light/dark), Game (larp): the Larp folder, `bin\larp.exe` and the game folder in `game-dir.txt`; You: name and console; Updates. |
| **Update** | `src/update.rs`: the release list of `DerpyLeader/ReVIved-MP` from `api.github.com` (with `curl.exe`, built into Windows 10/11), the newest stable (or test) release, its notes. **Install** downloads the zip, checks every file against its `SHA256SUMS.txt`, keeps the current mod DLL and launcher in `%APPDATA%\ReVIved\versions\` (last 3 of each), puts the new DLL in `mods\`, and swaps a newer launcher on restart (`swap-launcher.cmd`). The launcher version comes from a `Launcher x.y.z` line in the release notes (`build-zip.sh` writes a notes draft with it). **Roll back** puts a kept version back, the mod and the launcher separately. |
| **Info** | Links (GitHub, releases, Discord), the team, playing over a VPN, credits, the licence and the disclaimers. |

Choices are kept in `%APPDATA%\ReVIved\launcher.toml` (no passwords). Unzipped save zips are cached in
`%APPDATA%\ReVIved\save-cache\`.

It looks for `mods\`, `server\` and `presets\` **beside its exe**, i.e. at the root of the unzipped ReVIved release
(`tools/tester-release/build-zip.sh` puts it there as `ReVIved-Launcher.exe`). `REVIVED_LAUNCHER_HOME=<folder>`
points it elsewhere (development).

## Build

Its own cargo workspace, so the mod's builds and CI are untouched:

```sh
cd launcher
cargo test                                                     # the logic (src/lib.rs and modules), any OS
cargo build --release --target x86_64-pc-windows-gnu           # target/x86_64-pc-windows-gnu/release/revived-launcher.exe
```

The window is Windows only. `cargo build --features preview` builds it on Linux, to look at it under Xvfb:
`REVIVED_LAUNCHER_PAGE=servers|quick|play|host|saves|sessions|settings|larp|update|info` opens a page,
`REVIVED_LAUNCHER_THEME=<theme>` picks a theme, `REVIVED_LAUNCHER_SHOT_AT=<frame>` when to take the shot,
`REVIVED_LAUNCHER_CHECK=1` lets a screenshot run still ask GitHub, `REVIVED_LAUNCHER_OPEN=<start seconds>` opens a session's details, `REVIVED_LAUNCHER_SHOT=<file.png>` saves a
screenshot after a moment and closes (screenshots stay out of the repo).

## Layout

- `src/lib.rs`, `larp.rs`, `saves.rs`, `join.rs`, `host.rs`, `config.rs`, `sessions.rs`, `split.rs`, `servers.rs`,
  `update.rs`, `theme.rs`: the logic, no UI, with unit tests.
- `src/gui3.rs`: the Launcher 3.0 pages (top bar, Servers, Quick Join, Host, Settings, Update, Info).
- `src/gui.rs`: the window (egui/eframe 0.38, glow). Windows' own fonts when present (Segoe UI, Cascadia Mono,
  Segoe Fluent Icons), egui's otherwise.
- `assets/`: the neon palm (`palm.png` in the window, `revived.ico` for the exe via `build.rs`).

## Next

- Join codes and the public server list (Phase 2 services: P2.4, P2.6), then the relay.
- A warning when the larp build differs from the one ReVIved was validated on.
- Character look (much later).
