"""Reader parity: what the Python stock reader reads off made-up game
frames, for crates/scc-smashhud/examples/parity.rs to read the same frames
and compare.

    python tools/parity_dump.py OUT_DIR [SCENARIOS]       parity frames + readings
    python tools/parity_dump.py --fixtures DIR            the test frames of tests/test_smash.py

Only the boxes around the stock icons are kept of each frame (the reader
looks nowhere else): each frame is a PNG of the two boxes' areas, one under
the other, and the JSON says where they go in a 1920x1080 frame.
"""

import json
import os
import random
import sys

import numpy as np
from PIL import Image

APP = "/home/user/sccbroadcastengine/apps/smashhud"
sys.path.insert(0, APP)
sys.path.insert(0, os.path.join(APP, "tests"))

from smashhud.crews import CrewTracker  # noqa: E402
from smashhud.stocks import StockRow  # noqa: E402
import test_smash as T  # noqa: E402

W, H = 1920, 1080


def area(box, w=W, h=H):
    """The pixels the reader can look at for a box (with a margin)."""
    x0, y0, x1, y1 = (int(round(v * s)) for v, s in zip(box, (w, h, w, h)))
    x0, x1 = sorted((max(0, min(w - 1, x0)), max(1, min(w, x1))))
    y0, y1 = sorted((max(0, min(h - 1, y0)), max(1, min(h, y1))))
    return max(0, x0 - 2), max(0, y0 - 2), min(w, x1 + 2), min(h, y1 + 2)


def save_frame(img, boxes, path):
    """The two boxes' areas of a frame, one under the other: -> their places."""
    parts, places, y = [], [], 0
    for b in boxes:
        x0, y0, x1, y1 = area(b, img.shape[1], img.shape[0])
        parts.append(img[y0:y1, x0:x1])
        places.append([x0, y0, x1 - x0, y1 - y0, y])
        y += y1 - y0
    width = max(p.shape[1] for p in parts)
    out = np.zeros((y, width, 3), np.uint8)
    for p, (_x, _y, w, h, at) in zip(parts, places):
        out[at:at + h, :w] = p
    Image.fromarray(out).save(path, optimize=True)
    return places


def fixtures(out):
    """tests/test_smash.py's frames, as tests/smash.rs reads them."""
    os.makedirs(out, exist_ok=True)
    boxes = [T.BOXES["left"], T.BOXES["right"]]
    frames = {}

    def keep(name, **kw):
        frames[name] = {"args": kw, "places": save_frame(T.frame(**kw), boxes, os.path.join(out, name + ".png"))}

    keep("f3_3", left=3, right=3)
    for n in (2, 1, 0):
        keep(f"f{n}_3_s{n}", left=n, right=3, seed=n)
    keep("f2_3_c", left=2, right=3, centred=True)
    keep("f1_3_c", left=1, right=3, centred=True)
    keep("f0_0", left=0, right=0)
    keep("f3_3_c72", left=3, right=3, chars=(7, 2))
    keep("f2_3_c72", left=2, right=3, chars=(7, 2))
    t = 0.0
    for n in (3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2):
        s = int(t * 10)
        name = f"f{n}_3_s{s}"
        if name not in frames:
            keep(name, left=n, right=3, seed=s)
        t += 0.2
    with open(os.path.join(out, "frames.json"), "w") as f:
        json.dump({"boxes": T.BOXES, "frames": frames}, f, indent=1)
    print(f"{len(frames)} frames in {out}")


# --- parity: made-up crew battles ----------------------------------------------


def icon(seed, size):
    rng = np.random.default_rng(seed)
    img = np.zeros((size, size, 3), np.float32)
    yy, xx = np.mgrid[:size, :size]
    m = max(3, size // 6)
    for _ in range(6):
        cx, cy = rng.integers(m, size - m, 2).tolist()
        r = int(rng.integers(max(2, size // 8), max(3, size // 3)))
        img[(xx - cx) ** 2 + (yy - cy) ** 2 < r * r] = rng.integers(40, 255, 3)
    edge = (xx - size / 2) ** 2 + (yy - size / 2) ** 2
    img[edge > (size / 2 - 2) ** 2] = 10
    return img


class Look:
    """How one scenario's frames look: icon size, gap, where, the stage, noise."""

    def __init__(self, rng, count):
        self.count = count
        self.size = rng.choice([22, 28, 34, 34, 40, 48])
        self.gap = rng.choice([2, 4, 4, 6])
        self.noise = rng.choice([0, 3, 6, 6, 10])
        self.shift = rng.randrange(0, 255)
        self.gain = rng.choice([1.0, 1.0, 0.8, 1.2])
        y = rng.randrange(800, 1000)
        self.at = [(rng.randrange(300, 800), y), (rng.randrange(1000, 1500), y)]
        self.jitter = [rng.randrange(-2, 3) for _ in range(8)]
        self.slack = rng.choice([0, 0, 1, 2])
        self.centred = rng.random() < 0.4

    def boxes(self):
        out = []
        for i, (x, y) in enumerate(self.at):
            j = self.jitter[i * 4:i * 4 + 4]
            s = self.slack
            out.append([(x - 2 - s + j[0]) / W, (y - 2 - s + j[1]) / H,
                        (x + self.count * (self.size + self.gap) - 2 + s + j[2]) / W,
                        (y + self.size + 2 + s + j[3]) / H])
        return out

    def frame(self, counts, chars, seed):
        img = np.zeros((H, W, 3), np.float32)
        rng = np.random.default_rng(1000 + seed)
        for b in self.boxes():
            x0, y0, x1, y1 = area(b)
            yy, xx = np.mgrid[y0:y1, x0:x1]
            bg = np.stack([(xx * 0.1 + self.shift + seed * 7) % 255, (yy * 0.15) % 255,
                           ((xx + yy) * 0.05) % 255], -1).astype(np.float32)
            if self.noise:
                bg += rng.normal(0, self.noise, bg.shape)
            img[y0:y1, x0:x1] = bg
        for (x, y), n, ch in zip(self.at, counts, chars):
            if n is None:
                continue
            pic = icon(ch, self.size) * self.gain
            step = self.size + self.gap
            start = x + (self.count - n) * step // 2 if self.centred else x
            for i in range(n):
                img[y:y + self.size, start + i * step:start + i * step + self.size] = pic
        if self.noise:
            for b in self.boxes():
                x0, y0, x1, y1 = area(b)
                img[y0:y1, x0:x1] += rng.normal(0, self.noise / 2, (y1 - y0, x1 - x0, 3))
        return np.clip(img, 0, 255).astype(np.uint8)


def battle(rng, count):
    """A crew battle's readings over time: (counts, characters) per frame."""
    chars = [rng.randrange(1, 60), rng.randrange(1, 60)]
    shown = [count, count]
    out = []
    for _game in range(rng.randrange(1, 4)):
        for _ in range(rng.randrange(4, 9)):
            out.append((list(shown), list(chars)))
        while all(shown):
            side = rng.randrange(2)
            shown[side] -= 1
            for _ in range(rng.randrange(3, 10)):
                out.append((list(shown), list(chars)))
            if rng.random() < 0.15:   # a flicker
                out.append(([shown[0] + 1, shown[1]], list(chars)))
            if rng.random() < 0.1:    # the game ends before the last KO shows
                break
        for _ in range(rng.randrange(20, 40)):   # results screen
            out.append(([0, 0], list(chars)))
        loser = 0 if shown[0] < shown[1] else 1
        chars[loser] = rng.randrange(1, 60)
        shown = [count, count]
        if rng.random() < 0.5:   # the winner comes back on fewer
            shown[1 - loser] = rng.randrange(1, count + 1)
    return out


def parity(out, scenarios):
    os.makedirs(out, exist_ok=True)
    rng = random.Random(7)
    cases = []
    n = 0
    for k in range(scenarios):
        count = rng.choice([3, 3, 3, 2, 4, 5])
        look = Look(rng, count)
        boxes = look.boxes()
        rows = [StockRow(count), StockRow(count)]
        tracker = CrewTracker(count)
        frames = []
        t = 0.0
        for i, (counts, chars) in enumerate(battle(rng, count)):
            img = look.frame(counts, chars, seed=k * 1000 + i)
            name = f"s{k:03d}_{i:03d}.png"
            places = save_frame(img, boxes, os.path.join(out, name))
            got = [rows[s].read(img, boxes[s]) for s in range(2)]
            characters = [rows[s].character for s in range(2)]
            events = tracker.feed(t, {"left": got[0], "right": got[1]},
                                  {"left": characters[0], "right": characters[1]})
            frames.append({"file": name, "places": places, "t": t, "shown": counts, "counts": got,
                           "characters": characters, "events": [list(e) for e in events]})
            t += 0.2
            n += 1
        cases.append({"count": count, "boxes": boxes, "frames": frames})
        print(f"scenario {k}: {len(frames)} frames", file=sys.stderr)
    with open(os.path.join(out, "parity.json"), "w") as f:
        json.dump({"cases": cases}, f)
    print(f"{n} frames in {len(cases)} scenarios -> {out}")


if __name__ == "__main__":
    if sys.argv[1] == "--fixtures":
        fixtures(sys.argv[2])
    else:
        parity(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 40)
