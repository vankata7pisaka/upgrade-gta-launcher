# The AMD engine of Upgrade GT(a) Launcher: its source

`upgrade-engine-amd-win64.zip` in the same release is built from this.

- `amd\`: a modified [WingVIn 0.1.22](https://radicle.network/nodes/oak.radicle.garden/rad:z3LpR11DDTA6XyYrPfBAXGt4DGCho)
  (commit `a26a45f`), GPL-3.0-or-later. Changed by Upgrade GT(a) in January 2027; `engine/amd.patch` in the launcher's
  repository shows every change.
- `mesa-upgrade.py`: our changes to the graphics driver. The driver is Mesa 26.3.3 (MIT,
  <https://archive.mesa3d.org/mesa-26.3.3.tar.xz>) with `amd\patches\windows\mesa.patch`, then this script.
- `art\`: what draws our icon, the loading screen and the letters of the counter and the F5 menu (Passion One, SIL Open
  Font License 1.1, `amd\crates\pengvin-canvas\PassionOne-OFL.txt`).
- `build-amd.sh`, `build-driver.sh`, `driver-id.sh`, `stage.sh`: how both were built and put together, with the folders
  of the PC they were built on. Needed: Rust 1.100.1, Clang 23.1.7, glslang 16.7.0, Visual Studio 2022's build tools and
  the Windows SDK 10.0.26100; for the driver also Meson, Ninja, Mako, PyYAML, win_flex_bison and zlib.

Please do not report problems of this version to WingVIn.
