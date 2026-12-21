# Legal notices and disclaimers

Please read this before using, copying or sharing ReVIvedMP. It says what ReVIvedMP is and isn't, what this repository
holds and doesn't, and what you are responsible for. It is a plain description, not legal advice, and laws differ
from country to country.

## 1. Unofficial fan project, no affiliation

ReVIvedMP is an unofficial, non-commercial fan project made by volunteers. It is **not affiliated with, endorsed,
sponsored, approved or supported by** Rockstar Games, Take-Two Interactive Software, Inc., Microsoft, Xbox or any of
their companies. Nothing here is official, and none of those companies is responsible for it. Please don't ask them
for help with it.

## 2. Trademarks

*Grand Theft Auto*, *GTA*, *Grand Theft Auto VI*, *Rockstar Games* and their logos are trademarks or registered
trademarks of Take-Two Interactive Software, Inc. *Xbox* and *Xbox Series X|S* are trademarks of Microsoft. Other
names are the property of their owners.

They appear here only to say which game and platform ReVIvedMP works with (nominative use). ReVIvedMP uses none of
their logos, artwork or fonts. The ReVIvedMP name (called ReVIved until December 2026), the neon-palm logo and the banner are the project's own.

## 3. What this repository contains, and what it doesn't

**It contains only** the project's own work: source code (Rust, plus small Python, PowerShell and shell tools),
documentation, test jobs, the launcher's artwork, and screenshots of the launcher's own windows made with made-up
sample data.

**It does not contain, link to, or tell you where to find:**
- any game files: no executables, packages, scripts, models, textures, audio, video, text or save files from the game;
- any game code, in source, binary, decompiled or disassembled form;
- any leaked, pre-release, stolen or pirated material;
- any keys, licences, accounts, decryption or unpacking tools, or anything made to get around copy protection or
  access controls on a game or a console;
- any screenshots or recordings of the game.

**Information about the game.** To make two copies of the game agree, the documentation records facts observed while
the game runs: memory addresses and data layouts in one game version, numeric identifiers (hashes), the names of 816
script functions as published in the third-party ScriptHookVI SDK, and 1,112 map place names with coordinates for the
launcher's teleport presets. These are short factual references written in the project's own words and numbers. They
are not copies of the game's code or assets, and they are useless without the game.

## 4. What ReVIvedMP does and doesn't do

- ReVIvedMP is a **mod**: a DLL that the separate open-source program *larp* loads, plus ReVIvedMP's own server, test bot
  and launcher. It changes nothing on disk that belongs to the game. It only lets players' games exchange positions
  and events with each other.
- ReVIvedMP's code was written independently by the project, for interoperability between players' games. It does not
  copy, decompile, decrypt, unpack or redistribute the game or any part of it.
- **It is not a way to get the game.** ReVIvedMP does not provide, sell, share or help anyone obtain any copy of any
  game. Requests for game files, builds, dumps, keys or download links are not answered and are deleted.
- **It stays offline from official services.** ReVIvedMP never connects the game to Rockstar Games, GTA Online, the
  Rockstar Games Launcher, Xbox network or any other official service, and it does not touch their servers, accounts
  or anti-cheat. Sessions run only on a server one of the players hosts.
- **It is not a cheat.** It doesn't work in, and isn't made for, any official online mode, and gives no advantage
  over players who don't use it.

## 5. Your responsibility

- Use ReVIvedMP only with a copy of the game you have the legal right to use. **Do not use it with a pirated, leaked,
  stolen or otherwise unlawful copy.**
- You are responsible for following the laws where you live and any agreements you have accepted, including
  Rockstar Games' and Microsoft's terms of service. Some of those terms restrict modifying, reverse engineering or
  running a game outside the platform it was sold for. Read them and decide for yourself whether you may use ReVIvedMP.
- If you host a session, you are responsible for who you let in and for the server's logs (see section 8).

## 6. Licence

ReVIvedMP is free software: you can redistribute it and/or modify it under the terms of the **GNU General Public
License, version 3 or (at your option) any later version**, as published by the Free Software Foundation. The full
text is in [LICENSE](LICENSE). The licence covers ReVIvedMP's own code and docs only. It gives no rights in the game or
in anyone's trademarks.

## 7. No warranty, no liability

ReVIvedMP is provided **"as is", without warranty of any kind**, express or implied, including the implied warranties
of merchantability and fitness for a particular purpose (GPL-3.0, sections 15 and 16). It is unfinished test
software. It can crash, desync, damage or lose save files, or behave in ways nobody expected.

To the extent the law allows, the authors and contributors are **not liable** for any damage, loss or claim arising
from using, misusing or being unable to use ReVIvedMP, including lost saves, data or time. Use it at your own risk, and
back up your saves first (the launcher's Saves page does this).

## 8. Privacy

- The launcher keeps its settings on your own PC (`%APPDATA%\ReVIved`). It never saves passwords.
- ReVIvedMP has **no telemetry**. Nothing is sent to the project or to anyone else. Data goes only to the server you
  choose to join.
- The launcher's server list asks the servers you've joined or saved, and the ones on your own network, for their
  name and player count. A server answering sees your network address, as it would when you join.
- The launcher's update check (Settings > Updates, on by default, can be turned off) downloads the public release
  list of the ReVIvedMP repository from GitHub (`api.github.com`), and a release's zip when you install it. GitHub
  sees your network address as with any download; the launcher sends nothing about you or your PC.
- A session server sees each player's chosen name, network address and in-game state. It can write these to its own
  log, and to a recording folder if its host turns that on. Those files stay on the host's PC.

## 9. Free, non-commercial

ReVIvedMP is free. Nobody is paid for it, and it has no donations, ads, paid features, in-game purchases or
monetisation of any kind. Please don't sell it or put it behind a paywall.

## 10. Third-party work and credits

| Work | Licence | How ReVIvedMP uses it |
|---|---|---|
| *larp* (a fork of Marvisak's VIctory) | GPL-3.0-or-later | The separate program that runs the game and loads ReVIvedMP. Not included here, apart from a few small pieces of its data-reading code that were ported into ReVIvedMP under the same licence. |
| An earlier GPL project of the same team (snotyep/team-workspace) | GPL-3.0-or-later | The loader's call-hook code was ported from it. |
| Kelvaroq launcher (Stellarr Studio) | GPL-3.0-or-later | Inspired the launcher's window layout. No code taken. |
| ScriptHookVI SDK | its own terms | Script function names referenced in the docs (section 3). No SDK code included. |
| DejaVu fonts | DejaVu font licence ([client/src/overlay/nametags/DejaVu-LICENSE](client/src/overlay/nametags/DejaVu-LICENSE)) | Font in the name-tag overlay. |
| Rust crates (egui/eframe, serde, toml, zip, image, rfd, windows-sys and others) | MIT and/or Apache-2.0 (see each crate) | Libraries the programs are built with, fetched by Cargo. Not included here. |

The launcher's notices are in [launcher/NOTICE.md](launcher/NOTICE.md).

## 11. Rights holders

If you hold rights in something and believe it appears here without permission, **tell us and it will be taken down
promptly. No formal notice is needed.** Open an issue titled **"Rights holder request"** saying what it is and where
it is (a file, a line or a commit is enough). We will remove it and, where needed, from the history too. You can
also use GitHub's own DMCA process.

---

*Last reviewed 2026-12-09. These notices describe the project in good faith. They are not legal advice, and they do
not guarantee that using ReVIvedMP is lawful everywhere or for everyone.*
