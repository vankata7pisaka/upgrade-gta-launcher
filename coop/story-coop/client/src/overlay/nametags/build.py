#!/usr/bin/env python3
"""Rebuilds tags.gfx from Main.hx (A74 name tags).

Needs haxe 4.3 and DejaVuSans-Bold.ttf (Debian/Ubuntu: apt install haxe fonts-dejavu-core).
Compiles an uncompressed SWF 10, drops SetBackgroundColor (the movie must stay see-through),
puts the GFx exporter-info tag (1000) of the previous tags.gfx in front and writes the "GFX"
signature, as the original A-2 build had. With the old Main.hx this reproduces A-2's tags.gfx byte for byte.

    python3 client/src/overlay/nametags/build.py
"""

import os
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"


def tags(data):
    nbits = data[8] >> 3
    off = 8 + (5 + 4 * nbits + 7) // 8 + 4
    head, out = data[8:off], []
    while off < len(data):
        h = struct.unpack("<H", data[off : off + 2])[0]
        start = off
        code, length = h >> 6, h & 63
        off += 2
        if length == 63:
            length = struct.unpack("<I", data[off : off + 4])[0]
            off += 4
        off += length
        out.append((code, data[start:off]))
        if code == 0:
            break
    return head, out


def lossless(raw):
    """A85: rewrites a DefineBitsJPEG2 tag (21) that holds PNG data, as Haxe writes @:bitmap PNGs,
    as DefineBitsLossless2 (36): premultiplied ARGB, zlib. Every GFx version reads that one.
    """
    import io
    import zlib
    from PIL import Image

    h = struct.unpack("<H", raw[:2])[0]
    body = raw[6:] if (h & 63) == 63 else raw[2:]
    char_id, img = body[:2], body[2:]
    if img[:8] != b"\x89PNG\r\n\x1a\n":
        return raw
    im = Image.open(io.BytesIO(img)).convert("RGBA")
    px = bytearray()
    for r, g, b, a in im.getdata():
        px += bytes((a, r * a // 255, g * a // 255, b * a // 255))
    data = (
        char_id
        + bytes([5])
        + struct.pack("<HH", im.width, im.height)
        + zlib.compress(bytes(px), 9)
    )
    return struct.pack("<HI", (36 << 6) | 63, len(data)) + data


def main():
    gfx = os.path.join(HERE, "tags.gfx")
    _, old = tags(open(gfx, "rb").read())
    exporter = [raw for code, raw in old if code == 1000]
    if not exporter:
        sys.exit("previous tags.gfx has no exporter tag (1000)")
    with tempfile.TemporaryDirectory() as tmp:
        for f in ("Main.hx", "TagBuild.hx"):
            shutil.copy(os.path.join(HERE, f), tmp)
        # A85: the icon pack's PNGs, embedded as bitmaps (@:bitmap in Main.hx).
        shutil.copytree(os.path.join(HERE, "icons"), os.path.join(tmp, "icons"))
        shutil.copy(
            os.environ.get("NAMETAG_FONT", FONT),
            os.path.join(tmp, "DejaVuSans-Bold.ttf"),
        )
        swf = os.path.join(tmp, "tags.swf")
        subprocess.run(
            [
                "haxe",
                "-main",
                "Main",
                "-swf",
                swf,
                "-swf-version",
                "10",
                "-D",
                "swf-header=1920:1080:30:000000",
                "-D",
                "no-swf-compress",
                # Declares playerTag/joinAlert/debugMenu/sessionBar on the root class: the game's AS3 root
                # is sealed, so assigning undeclared properties throws and main() never finishes.
                "--macro",
                "addMetadata('@:build(TagBuild.fields())', 'flash.Boot')",
            ],
            cwd=tmp,
            check=True,
        )
        data = open(swf, "rb").read()
    if data[:3] != b"FWS":
        sys.exit("expected an uncompressed SWF")
    head, new = tags(data)
    body = exporter[0] + b"".join(
        lossless(raw) if code == 21 else raw for code, raw in new if code != 9
    )
    out = (
        b"GFX"
        + bytes([data[3]])
        + struct.pack("<I", 8 + len(head) + len(body))
        + head
        + body
    )
    open(gfx, "wb").write(out)
    print(f"tags.gfx: {len(out)} bytes; tags {[c for c, _ in tags(out)[1]]}")


if __name__ == "__main__":
    main()
