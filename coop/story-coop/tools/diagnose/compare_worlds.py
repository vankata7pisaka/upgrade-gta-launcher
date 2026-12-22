#!/usr/bin/env python3
"""Lays the host's and the friend's world logs over each other and says where the two games differed.

    python compare_worlds.py [LOG_FOLDER]            the newest session in the folder (default: the Host-Kit's logs)
    python compare_worlds.py HOST.jsonl FRIEND.jsonl

Both logs carry the server's clock, so a moment in one is the same moment in the other.
"""

import bisect
import json
import math
import re
import sys
from collections import defaultdict
from pathlib import Path

NAME = re.compile(r"^(host|friend)-(.+)-(\d+)-world-(\d+)\.jsonl$")
PARKED, DRIVEN = 1 << 6, 1 << 0


def load(paths):
    """The log's lines by kind, in order. A last line cut off by the game's end is left out."""
    out = defaultdict(list)
    for p in paths:
        for line in Path(p).read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                d = json.loads(line)
            except ValueError:
                continue
            out[d.get("k")].append(d)
    for k in ("p", "w", "e"):
        out[k].sort(key=lambda d: d["t"])
    return out


def newest(folder):
    sessions = defaultdict(list)
    for p in Path(folder).iterdir():
        m = NAME.match(p.name)
        if m:
            sessions[(m[1], int(m[3]))].append((int(m[4]), p))
    pick = {}
    for role in ("host", "friend"):
        times = [t for r, t in sessions if r == role]
        if not times:
            sys.exit(f"no {role} world log in {folder}")
        pick[role] = max(times)
    # A friend who rejoined has several logs; the host's is the one that was running when the friend's began.
    before = [t for r, t in sessions if r == "host" and t <= pick["friend"] + 120]
    pick["host"] = max(before) if before else pick["host"]
    return [[p for _, p in sorted(sessions[(r, pick[r])])] for r in ("host", "friend")]


def dist(a, b):
    return math.dist(a[:3], b[:3])


def near(lines, times, t, within):
    i = bisect.bisect_left(times, t)
    best = min(
        (j for j in (i - 1, i) if 0 <= j < len(times)),
        key=lambda j: abs(times[j] - t),
        default=None,
    )
    return lines[best] if best is not None and abs(times[best] - t) <= within else None


def at_time(lines, times, t, get):
    """A position from `get(line)` at `t`, between the two lines around it."""
    i = bisect.bisect_left(times, t)
    if not 0 < i < len(times) or times[i] - times[i - 1] > 1500:
        return None
    a, b = get(lines[i - 1]), get(lines[i])
    if a is None or b is None:
        return None
    f = (t - times[i - 1]) / max(1, times[i] - times[i - 1])
    return [x + (y - x) * f for x, y in zip(a, b)]


def pct(v, q):
    v = sorted(v)
    return v[min(len(v) - 1, int(len(v) * q))] if v else float("nan")


def spread(v, unit="m"):
    return (
        f"median {pct(v, .5):.2f} {unit}, 95% under {pct(v, .95):.2f} {unit}, worst {max(v):.2f} {unit}"
        if v
        else "nothing to compare"
    )


class Report:
    def __init__(self, t0):
        self.t0, self.findings = t0, []

    def clock(self, t):
        s = max(0, t - self.t0) / 1000
        return f"{int(s // 60)}:{s % 60:04.1f}"

    def spans(self, what, times, gap=1500, least=1000):
        """Joins moments into stretches; only those that last count."""
        start = last = None
        for t in times + [None]:
            if start is not None and (t is None or t - last > gap):
                if last - start >= least:
                    self.findings.append(
                        (start, f"{what} for {(last - start) / 1000:.1f} s")
                    )
                start = None
            if t is not None:
                start, last = (t if start is None else start), t


def swings(seq):
    """How often a speed along one line changes its sign: a car going back and forth."""
    signs = [s for s in seq if abs(s) > 0.3]
    return sum(1 for a, b in zip(signs, signs[1:]) if a * b < 0)


def compare_player(rep, seen_by, real, who, viewer):
    """`real`: the log of the player `who`; `seen_by`: the other one's."""
    times = [d["t"] for d in real["p"]]
    errs, car_errs, wrong_seat, no_body = [], [], [], []
    steps = defaultdict(list)
    prev = None
    for d in seen_by["p"]:
        peer = next(iter(d["peers"]), None)
        truth = near(real["p"], times, d["t"], 300)
        if peer is None or truth is None:
            continue
        # They are drawn this far in the past, on purpose.
        t = d["t"] - peer["delay"]
        me, body = truth["me"], peer["body"]
        if body is None:
            no_body.append(d["t"])
            continue
        where = at_time(real["p"], times, t, lambda x: x["me"]["p"])
        if me["car"] is None and body["in"] == "none" and where:
            errs.append(dist(body["p"], where))
        if (me["car"] is not None) != (body["in"] != "none"):
            wrong_seat.append(
                (
                    d["t"],
                    (
                        "out of the car, but shown sitting in one"
                        if me["car"] is None
                        else "in a car, but shown outside"
                    ),
                )
            )
        copy = peer["copy"]
        if copy and me["car"] and me["car"]["seat"] == 0:
            where = at_time(
                real["p"], times, t, lambda x: x["me"]["car"] and x["me"]["car"]["p"]
            )
            if where:
                car_errs.append(dist(copy["p"], where))
                if me["car"]["s"] < 0.3 and prev and d["t"] - prev[0] < 1000:
                    h = me["car"]["h"]
                    fwd = (-math.sin(h), math.cos(h))
                    dt = (d["t"] - prev[0]) / 1000
                    steps[d["t"] // 5000].append(
                        (
                            (copy["p"][0] - prev[1][0]) * fwd[0]
                            + (copy["p"][1] - prev[1][1]) * fwd[1]
                        )
                        / dt
                    )
        prev = (d["t"], copy["p"]) if copy else None
    print(f"{who} on {viewer}'s screen")
    print(f"  on foot, body off by: {spread(errs)}")
    print(f"  driving, car off by:  {spread(car_errs)}")
    for text in sorted({w for _, w in wrong_seat}):
        rep.spans(
            f"{who} was {text} on {viewer}'s screen",
            [t for t, w in wrong_seat if w == text],
        )
    rep.spans(f"{who} had no body on {viewer}'s screen", no_body, least=5000)
    for at, seq in sorted(steps.items()):
        if swings(seq) >= 4:
            rep.findings.append(
                (
                    at * 5000,
                    f"{who}'s standing car went back and forth on {viewer}'s screen ({swings(seq)} turns in 5 s)",
                )
            )
    return bool(errs or car_errs)


def compare_traffic(rep, true, shown, host, friend):
    times = [d["t"] for d in true["w"]]
    index = [{(e[0], e[1]): e for e in d["list"]} for d in true["w"]]
    errs, missing, extra, rest, twice, late = defaultdict(list), [], [], [], [], []
    compared = 0
    # Since 0.2.0 traffic is drawn at the same moment in the past as the host's player; before, as last heard.
    version = (
        [int(x) for x in re.findall(r"\d+", shown["hdr"][0].get("mod", "0.2.0"))[:2]]
        if shown["hdr"]
        else [0, 2]
    )
    ptimes = [p["t"] for p in shown["p"]]
    for d in shown["w"]:
        if d["own"]:
            continue
        drawn = near(shown["p"], ptimes, d["t"], 400)
        peer = (
            next((p for p in drawn["peers"] if p["id"] == d["host"]), None)
            if drawn
            else None
        )
        t = d["t"] - (peer["delay"] if peer and version >= [0, 2] else 0)
        i = bisect.bisect_left(times, t)
        if not 0 < i < len(times) or times[i] - times[i - 1] > 2500:
            continue
        compared += 1
        a, b = index[i - 1], index[i]
        f = (t - times[i - 1]) / max(1, times[i] - times[i - 1])
        for e in d["list"]:
            k = (e[0], e[1])
            parked = e[0] == "v" and e[8] & PARKED
            if not parked:
                late.append(e[12])
            if k in a and k in b and a[k][2] == e[2] == b[k][2]:
                want = [a[k][j] + (b[k][j] - a[k][j]) * f for j in (3, 4, 5)]
                kind = (
                    "people"
                    if e[0] == "p"
                    else ("parked cars" if e[8] & PARKED else "driving cars")
                )
                errs[kind].append(dist(e[3:6], want))
            # Parked cars are reported in turns, so one can be missing from any single line.
            elif not any(
                k in x for x in (index[max(0, i - 10) : i + 1] if parked else (a, b))
            ):
                extra.append(1)
        mine = drawn
        if mine:
            have = {(e[0], e[1]) for e in d["list"]}
            close = [
                e
                for k, e in b.items()
                if k in a
                and e[0] == "v"
                and not e[8] & PARKED
                and dist(e[3:6], mine["me"]["p"]) < 80
            ]
            missing.append((sum((e[0], e[1]) not in have for e in close), len(close)))
        cars = [e for e in d["list"] if e[0] == "v"] + [
            [r[0], None, *r[1:]] for r in d["rest"] if r[0] == "v"
        ]
        # Two cars close together are a fault only if the host has fewer than two there.
        real = {
            k: e
            for x in index[max(0, i - 10) : i + 1]
            for k, e in x.items()
            if e[0] == "v"
        }.values()
        pairs = sum(
            1
            for x in range(len(cars))
            for y in range(x)
            if dist(cars[x][3:6], cars[y][3:6]) < 1.2
            and sum(dist(e[3:6], cars[x][3:6]) < 2.0 for e in real) < 2
        )
        if pairs:
            twice.append(d["t"])
        rest.append(
            (
                sum(r[0] == "v" for r in d["rest"]),
                sum(r[0] == "v" and r[5] > 1 for r in d["rest"]),
                sum(r[0] == "p" for r in d["rest"]),
            )
        )
    print(f"{host}'s traffic and people on {friend}'s screen ({compared} s compared)")
    if not compared:
        print("  nothing to compare: they were never in the same world")
        return
    for kind in ("driving cars", "parked cars", "people"):
        print(f"  {kind} off by: {spread(errs[kind])}")
    total = sum(n for _, n in missing)
    print(
        f"  driving cars within 80 m that {friend} did not have: {100 * sum(m for m, _ in missing) / max(1, total):.0f}%"
    )
    print(
        f"  copies of things {host} no longer had: {len(extra) / compared:.1f} at a time"
    )
    print(
        f"  only in {friend}'s game: {sum(r[0] for r in rest) / compared:.1f} cars ({sum(r[1] for r in rest) / compared:.1f} moving), {sum(r[2] for r in rest) / compared:.1f} people at a time"
    )
    print(f"  reports on moving things were {spread(late, 'ms')} old")
    rep.spans(
        f"two cars stood in the same place on {friend}'s screen",
        twice,
        gap=2500,
        least=2000,
    )


def compare_arrivals(rep, true, shown, host, friend):
    """Cars that came within reach of the host while driving: were they on the friend's screen by then?"""
    ptimes, wtimes = [d["t"] for d in true["p"]], [d["t"] for d in shown["w"]]
    there = missing = 0
    late = []
    for d in true["w"]:
        me, w = near(true["p"], ptimes, d["t"], 300), near(
            shown["w"], wtimes, d["t"], 700
        )
        if not me or not w or w["own"] or me["me"]["s"] < 8:
            continue
        have = {(e[0], e[1]) for e in w["list"]}
        close = [
            e for e in d["list"] if e[0] == "v" and dist(e[3:6], me["me"]["p"]) < 35
        ]
        gone = [e for e in close if (e[0], e[1]) not in have]
        there, missing = there + len(close) - len(gone), missing + len(gone)
        if gone:
            late.append(d["t"])
    if there + missing:
        print(
            f"  cars within 35 m of {host} while driving that {friend} could not see: {100 * missing / (there + missing):.0f}% of {there + missing}"
        )
    rep.spans(
        f"{host} drove past cars that were not on {friend}'s screen yet",
        late,
        gap=1500,
        least=0,
    )


def compare_env(rep, a, b):
    times = [d["t"] for d in a["w"]]
    clock, weather, mission = [], [], []
    for d in b["w"]:
        o = near(a["w"], times, d["t"], 700)
        if not o:
            continue
        x, y = o["env"], d["env"]
        if x["clock"] >= 0 and y["clock"] >= 0:
            off = (x["clock"] - y["clock"]) % 1440
            if min(off, 1440 - off) > 2:
                clock.append(d["t"])
        if x["weather"] != y["weather"]:
            weather.append(d["t"])
        if x["mission"] != y["mission"]:
            mission.append(d["t"])
    rep.spans("the time of day differed", clock, gap=2500, least=5000)
    rep.spans("the weather differed", weather, gap=2500, least=10000)
    rep.spans("only one game was in a mission", mission, gap=2500, least=5000)


def main(args):
    if len(args) == 2:
        files = [[args[0]], [args[1]]]
    else:
        default = Path(__file__).resolve().parents[2] / "dist" / "Host-Kit" / "logs"
        files = newest(args[0] if args else default)
    host, friend = (load(f) for f in files)
    names = []
    for log, role, f in ((host, "host", files[0]), (friend, "friend", files[1])):
        if not log["p"]:
            sys.exit(f"the {role}'s log has no world lines: {f[0]}")
        head = log["hdr"][0] if log["hdr"] else {}
        names.append(head.get("name", role))
        print(
            f"{role:6} {names[-1]}, mod {head.get('mod', '?')}: {Path(f[0]).name}, {(log['p'][-1]['t'] - log['p'][0]['t']) / 60000:.1f} min"
        )
    h, f = names
    start = max(host["p"][0]["t"], friend["p"][0]["t"])
    end = min(host["p"][-1]["t"], friend["p"][-1]["t"])
    if end <= start:
        sys.exit("the two logs are not from the same time")
    print(
        f"together for {(end - start) / 60000:.1f} min; times below count from when both were in the world\n"
    )
    rep = Report(start)
    for log, name in ((host, h), (friend, f)):
        rtt = [d["rtt"] for d in log["p"]]
        delay = [p["delay"] for d in log["p"] for p in d["peers"]]
        missed = [p["missed"] for d in log["p"] for p in d["peers"]]
        print(
            f"{name}: round trip {pct(rtt, .5):.0f} ms (95% under {pct(rtt, .95):.0f}), draws the other {pct(delay, .5):.0f} ms late, ran out of fresh positions {max(missed, default=0) - min(missed, default=0)} times"
        )
    print()
    compare_player(rep, host, friend, f, h)
    print()
    compare_player(rep, friend, host, h, f)
    print()
    compare_traffic(rep, host, friend, h, f)
    compare_arrivals(rep, host, friend, h, f)
    compare_env(rep, host, friend)
    print("\nWhat went wrong, in order")
    for t, text in sorted(rep.findings):
        print(f"  {rep.clock(t):>8}  {text}")
    if not rep.findings:
        print("  nothing found")
    print("\nEvents")
    for t, name, d in sorted(
        [(d["t"], h, d) for d in host["e"]] + [(d["t"], f, d) for d in friend["e"]],
        key=lambda x: x[0],
    ):
        if start - 1000 <= t <= end + 1000:
            print(f"  {rep.clock(t):>8}  {name}: {d['ev']} {d['d']}")


if __name__ == "__main__":
    main(sys.argv[1:])
