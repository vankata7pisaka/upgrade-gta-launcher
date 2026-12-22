"""Made-up logs with known faults: each one must be named, and a clean session must come out clean."""

import io
import json
import math
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import compare_worlds as cw

DELAY = 100


def car(x, s=0.0, seat=None, **more):
    c = {"m": "d2bcf538", "p": [x, 0.0, 5.0], "h": 0.0, "s": s, **more}
    return c if seat is None else {**c, "seat": seat}


def session(
    seat_fault=False, shaking=False, doubled=False, real_pair=False, late=False
):
    """60 s: the host sits in a standing car; the friend rides along, and gets out at 30 s."""
    host, friend = [{"k": "hdr", "name": "Hosty"}], [{"k": "hdr", "name": "Friendo"}]
    for t in range(1000, 61000, 200):
        out = t >= 30000
        shown_out = out and not seat_fault
        base = {"k": "p", "t": t, "host": 1, "rtt": 20}
        fr_car = None if out else {**car(0), "seat": 2, "of": "#1"}
        fr_at = [3.0, 0.0, 5.0] if out else [0.0, 0.0, 5.0]
        peer = {"h": 0, "s": 0, "lost": False, "delay": DELAY, "missed": 0}
        host.append(
            {
                **base,
                "own": True,
                "me": {
                    "id": 1,
                    "p": [0, 0, 5],
                    "h": 0,
                    "s": 0,
                    "car": {**car(0), "seat": 0},
                },
                "peers": [
                    {
                        **peer,
                        "id": 2,
                        "p": fr_at,
                        "car": fr_car,
                        "body": {
                            "p": fr_at if shown_out or not out else [0, 0, 5],
                            "in": "none" if shown_out else "me",
                        },
                        "copy": None,
                    }
                ],
            }
        )
        wobble = 0.8 * (-1) ** (t // 200) if shaking else 0.0
        copy = car(0, made=False)
        copy["p"] = [0.0, wobble, 5.0]
        copy["in"] = 1
        friend.append(
            {
                **base,
                "own": False,
                "me": {"id": 2, "p": fr_at, "h": 0, "s": 0, "car": fr_car},
                "peers": [
                    {
                        **peer,
                        "id": 1,
                        "p": [0, 0, 5],
                        "car": {**car(0), "seat": 0},
                        "body": {"p": [0, 0, 5], "in": "#1"},
                        "copy": copy,
                    }
                ],
            }
        )
    env = {"clock": 600, "weather": "a>b", "blend": 0, "mission": False, "wanted": 0}
    for t in range(1000, 61000, 1000):
        x = t / 1000 * 10
        host.append(
            {
                "k": "w",
                "t": t,
                "host": 1,
                "own": True,
                "env": env,
                "rest": [],
                "n": {},
                "list": [
                    ["v", 7, "aa", x, 20.0, 5.0, 0, 10, 1],
                    ["v", 8, "bb", 30.0, 0.0, 5.0, 0, 0, 64],
                ],
            }
        )
        rest = [["v", "bb", 30.1, 0.0, 5.0, 0.0]] if doubled or real_pair else []
        if real_pair:
            host[-1]["list"].append(["v", 9, "bb", 30.1, 0.0, 5.0, 0, 0, 64])
        friend.append(
            {
                "k": "w",
                "t": t,
                "host": 1,
                "own": False,
                "env": env,
                "rest": rest,
                "n": {},
                "list": [
                    [
                        "v",
                        7,
                        "aa",
                        x + 0.5 - DELAY / 100,
                        20.0,
                        5.0,
                        0,
                        10,
                        1,
                        x,
                        20.0,
                        5.0,
                        60,
                    ],
                    ["v", 8, "bb", 30.0, 0.0, 5.0, 0, 0, 64, 30.0, 0.0, 5.0, 60],
                ],
            }
        )
    if late:  # the host drives past car 7 while the friend's game has not made it yet
        for d in host:
            if d["k"] == "p":
                d["me"]["s"], d["me"]["p"] = 20, [d["t"] / 100, 10.0, 5]
        for d in friend:
            if d["k"] == "w" and 20000 <= d["t"] < 25000:
                d["list"] = d["list"][1:]
    return host, friend


def report(**faults):
    with tempfile.TemporaryDirectory() as d:
        for role, lines in zip(("host", "friend"), session(**faults)):
            text = (
                "\n".join(map(json.dumps, lines)) + '\n{"k":"p","t":'
            )  # cut off as when the game closes
            Path(d, f"{role}-x-1700000000-world-1.jsonl").write_text(text)
        out = io.StringIO()
        with redirect_stdout(out):
            cw.main([d])
        return out.getvalue()


class Faults(unittest.TestCase):
    def test_clean_session(self):
        r = report()
        self.assertIn("nothing found", r)
        self.assertIn("driving cars off by: median 0.50 m", r)

    def test_friend_left_in_the_seat(self):
        self.assertIn(
            "0:29.0  Friendo was out of the car, but shown sitting in one on Hosty's screen for 30.",
            report(seat_fault=True).replace("  0:29.0", "0:29.0"),
        )

    def test_standing_car_going_back_and_forth(self):
        r = report(shaking=True)
        self.assertIn("Hosty's standing car went back and forth on Friendo's screen", r)
        self.assertNotIn("shown sitting", r)

    def test_two_cars_in_one_place(self):
        self.assertIn(
            "two cars stood in the same place on Friendo's screen", report(doubled=True)
        )

    def test_cars_that_appear_after_the_host_has_passed(self):
        self.assertIn(
            "Hosty drove past cars that were not on Friendo's screen yet",
            report(late=True),
        )
        self.assertNotIn("drove past cars", report())

    def test_two_cars_the_host_has_side_by_side(self):
        self.assertNotIn("same place", report(real_pair=True))


if __name__ == "__main__":
    unittest.main()
