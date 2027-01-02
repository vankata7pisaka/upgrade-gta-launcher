#!/bin/bash
# Puts the files of the AMD engine together: stage.sh <new empty folder>
# Everything it copies was built here or comes from the WingVIn 0.1.22 release; nothing is downloaded.
set -e
TO="$1"; W=/d/UpgradeGTa-work/wingvin/WingVIn; M=/d/UpgradeGTa-work/mesa/upgrade
[ -n "$TO" ] && [ ! -e "$TO/upgrade-engine.exe" ] || { echo "usage: stage.sh <new folder>"; exit 2; }
mkdir -p "$TO/deps/mesa-inst" "$TO/built-in/mods/cheat-menu"
OUT=/d/UpgradeGTa-work/target/x86_64-pc-windows-msvc/release
cp $OUT/pengvin.exe "$TO/upgrade-engine.exe"
cp "$W"/{SDL3.dll,msvcp140.dll,vcruntime140.dll,vcruntime140_1.dll,CREDITS.txt,LICENSE.txt,KEYBINDS.txt} "$TO/"
# The letters of the counter and the F5 menu: their license goes with them.
{ printf '\n\n==== Passion One: the letters of the counter (F3) and the F5 menu ====\n\n'; cat /e/UpgradeGTa/engine/amd/crates/pengvin-canvas/PassionOne-OFL.txt; } >> "$TO/CREDITS.txt"
cp -r "$W/deps/fsr4" "$W/deps/xefg" "$TO/deps/"
cp -r "$W/deps/mesa-inst/." "$TO/deps/mesa-inst/"
cp $M/vulkan_radeon.dll "$TO/deps/mesa-inst/bin/vulkan_radeon.dll" # ours (build-driver.sh) in place of theirs
cp -r "$W/built-in/ray-regeneration" "$TO/built-in/"
# Of its seven extra mods only the menu, which opens with F5 in place of GrandTheftMenu (own_menu in packages.rs).
cp $OUT/cheat_menu.dll /e/UpgradeGTa/engine/amd/mods/cheat-menu/{icon.svg,mod.toml} "$TO/built-in/mods/cheat-menu/"
cat > "$TO/README.txt" <<'R'
The AMD engine of Upgrade GT(a) Launcher.

This is a modified version of WingVIn 0.1.22 (GPL-3.0-or-later, LICENSE.txt), made by its authors
named in CREDITS.txt: https://radicle.network/nodes/oak.radicle.garden/rad:z3LpR11DDTA6XyYrPfBAXGt4DGCho
Changed by Upgrade GT(a) in January 2027: memory use on 8 GB cards, frame generation, the counter (F3), the look and
the order of the pause menu's page, the icon, the lettering (Passion One, SIL Open Font License), the driver in
deps\mesa-inst (Mesa 26.3.3 with our changes, MIT), the folders for saves and mods, which the launcher gives, and the
key F5 for the menu in built-in\mods\cheat-menu, which opens where GrandTheftMenu is switched on (that one cannot draw here).
The changed source belongs to this program and is published with it. Do not report problems of this version to WingVIn.
R
( cd "$TO" && du -sh . && find . -type f | wc -l )
