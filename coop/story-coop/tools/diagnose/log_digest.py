#!/usr/bin/env python3
"""Digest of one player's ReVIved logs, for a crash report in the repo.

    python3 -I tools/diagnose/log_digest.py <Send-Logs ZIP | Larp folder | folder of logs> [--name PLAYER]

Reads the client log (revived-lan-client.log or client.log) and larp's own output (play.log.err) of every
session it finds and prints, per session: the ReVIved version, how long it ran, whether larp reported an
exception (code, module+offset, the stack's module+offset lines, the registers), the last summary lines of
the client log. User folders and IPv4 addresses are blanked.

The repo takes words, hashes, addresses and numbers, never raw logs: paste this digest, not the files.
"""

import io, os, re, sys, zipfile

CLIENT = (
    "revived-lan-client.log",
    "client.log",
    "client-2.log",
    "revived.log",
    "revived-2.log",
)
LARP = ("play.log.err", "play-2.log.err", "play.log", "play-2.log")
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def scrub(line: str) -> str:
    line = ANSI.sub("", line.rstrip("\r\n"))
    line = re.sub(r"(?i)\b([a-z]):\\users\\[^\\\s]+", r"\1:\\Users\\<user>", line)
    return re.sub(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", "<ip>", line)


def sources(path):
    """(session name, file name, text) for every log under a ZIP or a folder."""
    if os.path.isfile(path) and path.lower().endswith(".zip"):
        with zipfile.ZipFile(path) as z:
            for n in sorted(z.namelist()):
                base = n.rsplit("/", 1)[-1]
                if base in CLIENT + LARP:
                    yield n.rsplit("/", 1)[0] or ".", base, z.read(n).decode(
                        "utf-8", "replace"
                    )
        return
    for root, _, files in sorted(os.walk(path)):
        if root.count(os.sep) - path.count(os.sep) > 3:
            continue
        for base in sorted(files):
            if base in CLIENT + LARP:
                with io.open(
                    os.path.join(root, base), encoding="utf-8", errors="replace"
                ) as f:
                    yield os.path.relpath(root, path), base, f.read()


def client_digest(text):
    lines = [scrub(l) for l in text.splitlines()]
    out = []
    ver = next((l for l in lines if "ReVIved " in l and " loaded from " in l), None)
    out.append(
        "version: "
        + (
            re.sub(r" loaded from .*\\", lambda m: " loaded from ...\\", ver)
            if ver
            else "not found"
        )
    )
    stamps = [
        float(m.group(1))
        for l in lines
        for m in [re.match(r"\[\s*(\d+\.\d+)\]", l)]
        if m
    ]
    out.append(
        f"client log: {len(lines)} lines, last line at {stamps[-1]:.0f} s"
        if stamps
        else f"client log: {len(lines)} lines"
    )
    for key in ("dedicated:", "budget:", "frame ticks:", "rtt "):
        last = next((l for l in reversed(lines) if key in l), None)
        if last:
            out.append("last " + key.strip(": ") + ": " + last[:400])
    for word in (
        "panic",
        "disconnected",
        "timed out",
        "please update",
        "name taken",
        "connection lost",
    ):
        hits = [l for l in lines if word in l.lower()]
        if hits:
            out.append(f"'{word}' lines: {len(hits)}, last: {hits[-1][:300]}")
    out.append("last 6 lines:")
    out += ["  " + l[:300] for l in lines[-6:]]
    return out


def larp_digest(text):
    lines = [scrub(l) for l in text.splitlines()]
    out = [f"larp output: {len(lines)} lines"]
    starts = [
        i for i, l in enumerate(lines) if l.startswith("larp: ") and "exception" in l
    ]
    gpu = [
        l
        for l in lines
        if l.startswith("larp: host GPU failure") or l.startswith("[advisor]")
    ]
    for l in gpu[:4]:
        out.append(l[:420])
    if not starts and any(l.startswith("larp: host GPU failure") for l in gpu):
        return out
    if not starts:
        out.append(
            "no exception reported by larp (a hang, a close, or a crash larp did not catch)"
        )
        out.append("last 3 lines: " + " / ".join(l[:160] for l in lines[-3:]))
        return out
    out.append(f"exception lines: {len(starts)}")
    seen = set()
    for i in starts:
        head = lines[i]
        if head.replace("unhandled", "first-chance") in seen:
            out.append(head)
            continue
        seen.add(head.replace("unhandled", "first-chance"))
        out.append(head)
        for l in lines[i + 1 : i + 40]:
            if l.startswith("larp: ") or not l.startswith(" "):
                break
            out.append(l[:400])
    fps = next((l for l in reversed(lines) if " fps, " in l), None)
    if fps:
        out.append("last frame rate line: " + fps[fps.find("larp_gpu") :][:200])
    return out


def main():
    argv, name, args = sys.argv[1:], "?", []
    while argv:
        a = argv.pop(0)
        if a == "--name" and argv:
            name = argv.pop(0)
        else:
            args.append(a)
    if len(args) != 1:
        sys.exit(__doc__)
    found = {}
    for session, base, text in sources(args[0]):
        found.setdefault(session, []).append((base, text))
    if not found:
        sys.exit("no ReVIved or larp logs found there")
    print(f"# ReVIved log digest, player {name}, {len(found)} session folder(s)")
    for session in sorted(found):
        print(f"\n## {session}")
        for base, text in found[session]:
            print(f"### {base}")
            for l in (client_digest(text) if base in CLIENT else larp_digest(text)):
                print(l)


if __name__ == "__main__":
    main()
