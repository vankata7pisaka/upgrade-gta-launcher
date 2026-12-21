# client/src/overlay (Agent A, A67)
Name tags, distance, edge arrows, HUD; later pause-map blips, player list, chat box, connect box.
- `mod.rs`: the layout (plain math, tested anywhere): `Frame` in, `Item`s (tags, edge arrows) out, fitted to
  larp's 16:9 picture.
- `win.rs`: v0 draws in its own window, owned by larp's, click-through, colour-keyed black, ~30 fps, shown
  only while the game is in front. A Present hook (Agent B's lane) can replace the window and keep the layout.
- Off with `overlay = false` in revived.toml or `REVIVED_OVERLAY=0`.
