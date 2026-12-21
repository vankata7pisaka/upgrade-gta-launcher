# pipelines-list

A release may ship here the list of the pipelines the game creates, so that a fresh
install's first start does not compile the ~23,500 world pipelines while the game waits
(about 10 minutes). The list itself is not in this repository: the owner decides whether
to ship one.

What may be put here, and nothing else (`scripts/build-release.ps1` and the updater take
only these two names):

- `created-pipelines.bin`: every pipeline the game creates, as shader container hashes by
  stage and graphics state (blend, rasterizer, depth-stencil, formats, topology, and the
  input layout with its semantic names such as POSITION, COLOR, TEXCOORD). No shader code.
- `quad-pipelines.txt`: the keys (hashes) of the pipelines drawn with a quad mask variant.

Never put `created-shaders.bin` here: it holds the game's own shader binaries. Each user's
`vodka.exe prepare-shaders <game> --pipelines` (the launcher's Prepare Shaders, run on the
first Play by itself) makes it locally from their own game files, matching every container
the list names by its BLAKE3 hash.

## Producing the list

1. Play once with an empty cache until the world has loaded (the game creates its whole
   set then), and quit normally so the lists are saved.
2. Copy `created-pipelines.bin` and `quad-pipelines.txt` from the cache's `pipelines`
   folder (`<cache>\pipelines\`, e.g. `vodka-run\cache\pipelines\`) into this folder.
3. Run `scripts/build-release.ps1`: it zips them as `pipelines-list/...` beside vodka.exe.

A list from a different game build names some containers the game files no longer hold:
those pipelines are compiled at the start as before (`without_a_stored_shader` in the log).
