# Upgrade GT(a) Launcher

A Windows launcher and runtime for playing the Xbox Series version of GTA VI on a PC from **your own copy**, built on
[vodka-rdna](https://github.com/VGLALALA/vodka-rdna) (VODKA, the fast fork of the `larp` compatibility layer, made to run on
AMD Radeon cards), with its own changes to the core, a faster engine for newer AMD cards and an online mode for up to four players.

> **This repository contains no game files, game code, game assets, saves or caches.** You need your own copy of the game.
> The project is independent of the game's developer and publisher, and of the authors of VODKA, vodka-rdna and Story Co-op.

Players: see **[README-BG.md](README-BG.md)** (Bulgarian) for setup, the online mode and removal.

## Install

1. Download `Upgrade-GTa-Launcher-win64.zip` from the [newest release](https://github.com/vankata7pisaka/upgrade-gta-launcher/releases/latest).
   To check it, compare `Get-FileHash -Algorithm SHA256 .\Upgrade-GTa-Launcher-win64.zip` with `SHA256SUMS.txt` of the same release.
2. Extract it to a folder of its own, outside the game folder.
3. Start `Upgrade GT(a) Launcher.exe`, point it to your game folder and press **Play**.

## Engines

The launcher picks the engine for the card and downloads it at the first Play, checked against its SHA-256. The
Drive page → Engine picks another one by hand. Saves and mods are the same in all of them.

| Card | Engine | Download |
|---|---|---|
| AMD RX 6000, 7000, 9000 | Our fork of [WingVIn 0.1.22](https://radicle.network/nodes/oak.radicle.garden/rad:z3LpR11DDTA6XyYrPfBAXGt4DGCho) (Vulkan), source in `upgrade-engine-amd-source.zip` of the release, changes in [`engine`](engine) | 150 MB |
| NVIDIA and all others | [Vodka Continued 1.1.5](https://git.gtahub.st/ClemEsBot1/vodka-continued/src/tag/vodka-continued-1.1.5) by ClemEsBot1 and others (DirectX 12), from its authors' release | 40 MB |
| Any, as a fallback | Classic: this repository's `vodka.exe` | in the ZIP |

## Updates

The launcher looks for a newer release of this repository each time it starts. When there is one, a bar at the top shows
its version and its notes (what it adds); **Update & Restart** downloads the ZIP, checks it against `SHA256SUMS.txt`,
replaces only the release's own files and starts the new launcher. Settings, saves, other mods and the shader and pipeline
caches are kept: the caches are keyed by what made each entry, so an update compiles again only what it changed.

## What differs from vodka-rdna

- **Core (`vodka.exe`)**: tuning for 8 GB cards (RX 6650 XT class), frame generation fixes, an in-game trainer (F9),
  game-language selection, a performance overlay, and other fixes listed in [CHANGELOG.md](CHANGELOG.md).
- **Launcher**: hardware presets, a graphics override, safe start after a GPU device reset, the online panel in **MODS**.
- **Online mode** (Story Co-op 0.9.5, GPL-3.0, source in [`coop/story-coop`](coop/story-coop)): two players in one story,
  a private password server started by the host's launcher (UDP 7777, save sync on TCP 7778), the host's save shared with
  the friend, both players as the same character if wanted, separate cash and two personal car slots each (F8).
  Play over [Tailscale](https://tailscale.com) or any network where the friend can reach the host's address.

## Building

Rust (toolchain in `rust-toolchain.toml`) with the MSVC build tools, and Node.js for the launcher's web UI. The scripts in
[`build-scripts`](build-scripts) are the ones used for the releases; they keep everything on `E:\UpgradeGTa` and need their
paths adjusted for another machine.

- `build.ps1 -Core`: `vodka.exe` (fat LTO, x86-64-v3).
- `build.ps1 -Launcher -Test`: the launcher, with its tests.
- `build-coop.ps1`: the online mod (`revived.dll`, installed as `mods\story-coop.dll`) and its server
  (`revived-server.exe`, installed as `coop\story-coop-server.exe`).
- `assemble.ps1`: puts the release folder together with the runtimes (D3D12 Agility SDK, FidelityFX, SDL3, shader
  replacements) from a vodka-rdna release.
- [`engine`](engine): the AMD engine's changes and the scripts it is built with.
- `make-release.ps1`: makes `Upgrade-GTa-Launcher-win64.zip` and `SHA256SUMS.txt` from that folder.

To publish an update: raise the version in `launcher/package.json`, `launcher/src-tauri/Cargo.toml` and
`launcher/src-tauri/tauri.conf.json`, add its notes to the top of `CHANGELOG.md`, build, run `make-release.ps1`, and
publish a GitHub release tagged `v<version>` with the two files and the notes as its description.

## License

GPL-3.0, as vodka-rdna, VODKA, WingVIn, Vodka Continued and Story Co-op: see [LICENSE](LICENSE). Third-party runtimes in the release keep their own
licenses (`licenses/`, `D3D12/LICENSE.txt`). The original vodka-rdna README is kept as [README-vodka-rdna.md](README-vodka-rdna.md).
