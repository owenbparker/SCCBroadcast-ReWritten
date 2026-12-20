"""Parity harness, Python side: runs the Python R6 HUD's screen readers
(reader.py's spectator HUD boxes, names.ink, capture.to_reference, and
scoreboard.py with scc_shared/ocrtable.py for the post-game scoreboard) on
frames and dumps every reading, and every text-recognition answer it was
given, as JSON, for the Rust side (examples/parity.rs) to read the same
frames with the same answers and require identical readings.

Text recognition is Windows-only, so both sides get synthetic answers:

* the spectator HUD: a stub answers each picture by its size (which box it
  is) with words seeded by the picture's bytes, stored by those bytes. The
  Rust side looks each picture up by its bytes: a picture not in the table
  is one the Rust reader built differently (a parity failure itself).
* the scoreboard: ocrtable's made-up lines are written with a font, which
  Rust can't draw byte-for-byte as Pillow does, so the answers are stored in
  the order they were asked for (with the asker and the picture's size) and
  replayed in that order. The answers come from the drawn scoreboard's
  layout (the names and numbers and where they stand), with words dropped
  and misread now and then, as Windows does.

    /home/user/pyenv/bin/python tools/parity_dump.py OUT_DIR

Writes OUT_DIR/dump.json and the frames (PNG, lossless) in OUT_DIR/frames/.
"""
import hashlib
import inspect
import io
import json
import os
import random
import sys

REPO = "/home/user/sccbroadcastengine"
sys.path[:0] = [os.path.join(REPO, "apps", "r6hud"), REPO]

import numpy as np  # noqa: E402
from PIL import Image, ImageDraw, ImageEnhance, ImageFont  # noqa: E402

from r6hud import capture, names, reader, scoreboard  # noqa: E402
from r6hud.config import DEFAULTS, WEB_DIR  # noqa: E402
from scc_shared import ocrtable  # noqa: E402

FONT = os.path.join(WEB_DIR, "fonts", "Inter.ttf")
PLAYERS = ["Rexen", "Spoit", "Canadian", "Ambi", "Surf", "P9", "Guardz", "hashom-7", "jlaD", "Tr1ixd",
           "6 SHOTZZY", "Beaulo", "Shaiiko", "Pengu", "BiBoo", "Fri_9thalix"]


def key_of(image):
    h = hashlib.sha1()
    h.update(f"{image.mode}|{image.width}|{image.height}|".encode())
    h.update(image.tobytes())
    return h.hexdigest()


def arr_key(a):
    a = np.ascontiguousarray(a)
    return key_of(Image.fromarray(a, "RGB" if a.ndim == 3 else "L"))


def seed_of(k, salt=""):
    return int(hashlib.sha1((k + salt).encode()).hexdigest()[:12], 16)


# --- the spectator HUD ---------------------------------------------------------------

def box_size(key):
    b = DEFAULTS["reader"][key]
    return ((b["w"] + 16) * 3, (b["h"] + 16) * 3)


class HudOcr:
    """Answers by the box (the picture's size), seeded by the picture."""

    def __init__(self):
        self.answers = {}
        self.truth = {}

    def words(self, image):
        k = key_of(image)
        if k in self.answers:
            return [tuple(w) for w in self.answers[k]]
        s = seed_of(k)
        size = image.size
        box = next((b for b in ("score_left", "score_right", "timer", "spectated") if box_size(b) == size), None)
        if box and s % 10 < 6:
            texts = str(self.truth.get(box, "")).split()
        elif size in (box_size("score_left"), box_size("score_right")):
            texts = [[], ["3"], ["12"], ["O"], ["1", "2"], ["l0"], ["7"], ["4"], ["13"], ["x"]][s % 10]
        elif size == box_size("timer"):
            texts = [[], ["2:59"], ["0:07"], ["1.45"], ["45"], ["2", ":", "05"], ["0:3O"], ["1:12"]][s % 8]
        elif size == box_size("spectated"):
            texts = [] if s % 6 == 0 else PLAYERS[s // 7 % len(PLAYERS)].split()
        else:
            texts = ["?"]
        n = max(1, len(texts))
        order = list(range(len(texts)))
        if len(texts) > 1 and s % 3 == 0:
            order.reverse()
        out = [(t, (i + 0.5) * image.width / n + (s % 7) * 0.25, image.height / 2 + (s % 5) * 0.5)
               for i, t in zip(order, texts)]
        self.answers[k] = out
        return list(out)


def font(size):
    return ImageFont.truetype(FONT, size)


def draw_hud(m):
    """A made-up spectator frame: the scene, the top bar (rounds either side
    of the timer), the spectated player's name at the bottom."""
    rng = random.Random(m["seed"])
    img = Image.new("RGB", (1920, 1080), (40, 46, 38))
    d = ImageDraw.Draw(img)
    for _ in range(40):      # (the scene: blocks of colour)
        x, y = rng.randrange(0, 1900), rng.randrange(0, 1060)
        d.rectangle((x, y, x + rng.randrange(20, 300), y + rng.randrange(20, 200)),
                    fill=(rng.randrange(256), rng.randrange(256), rng.randrange(256)))
    if m.get("hud", True):
        d.rectangle((700, 56, 1220, 120), fill=(16, 18, 24))
        d.rectangle((846, 62, 846 + 57, 62 + 51), fill=m.get("left_colour", (30, 100, 190)))
        d.rectangle((1014, 62, 1014 + 55, 62 + 51), fill=m.get("right_colour", (210, 110, 30)))
        d.text((846 + 29, 88), str(m["left"]), font=font(36), fill=(250, 250, 250), anchor="mm")
        d.text((1014 + 28, 88), str(m["right"]), font=font(36), fill=(250, 250, 250), anchor="mm")
        d.text((912 + 47, 88), m["timer"], font=font(30), fill=m.get("timer_colour", (240, 240, 240)), anchor="mm")
        if m.get("name"):
            d.rectangle((760, 1000, 1159, 1049), fill=(10, 10, 14))
            d.text((960, 1025), m["name"], font=font(30), fill=(255, 255, 255), anchor="mm")
    return img


def variants(name, img):
    img = img.convert("RGB")
    out = [(name, img)]
    out.append((name + "@1440p", img.resize((2560, 1440), Image.BICUBIC)))
    out.append((name + "@720p", img.resize((1280, 720), Image.BILINEAR)))
    out.append((name + "@900p", img.resize((1600, 900), Image.LANCZOS)))
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=80)
    out.append((name + "+jpeg", Image.open(io.BytesIO(buf.getvalue())).convert("RGB")))
    out.append((name + "+dark", ImageEnhance.Brightness(img).enhance(0.8)))
    shifted = Image.new("RGB", img.size)
    shifted.paste(img, (3, 2))
    out.append((name + "+shift", shifted))
    a = np.asarray(img).astype(np.int16)
    noise = np.random.default_rng(seed_of(name) % 2**32).normal(0, 5, a.shape)
    out.append((name + "+noise", Image.fromarray(np.clip(a + noise, 0, 255).astype(np.uint8))))
    return out


R_VARIANTS = [
    ("default", {}),
    ("no-names", {"names": False}),
    ("no-scores", {"scores": False}),
    ("timer-off", {"timer": dict(DEFAULTS["reader"]["timer"], enabled=False)}),
]


# --- the scoreboard ------------------------------------------------------------------

COLS = (1080, 1190, 1270, 1350, 1450)


def board_layout(dx=0, dy=0, sx=1.0, sy=1.0, gone=()):
    """The drawn scoreboard's words in reference pixels: [(text, x, y, w, h,
    kind, row)], kind "name" or the column number."""
    out = []
    r = 0
    for t, team in enumerate(scoreboard.SAMPLE):
        for i, (name, *nums) in enumerate(team):
            y = (300 if t == 0 else 640) + i * 54
            if r not in gone:
                out.append((name, 600, y - 12, len(name) * 14, 24, "name", r))
            for c, (v, x) in enumerate(zip(nums, COLS)):
                s = str(v)
                w = len(s) * 13
                out.append((s, x - w / 2, y - 11, w, 22, c, r))
            r += 1
    return [(t, x * sx + dx, y * sy + dy, w * sx, h * sy, k, row) for t, x, y, w, h, k, row in out]


def row_values():
    return [list(p[1:]) for team in scoreboard.SAMPLE for p in team]


def row_names():
    return [p[0] for team in scoreboard.SAMPLE for p in team]


class BoardOcr:
    """ocrtable._ocr for the scoreboard: answers from the layout, kept in order."""

    def __init__(self):
        self.calls = []
        self.layout = []
        self.row_ys = []

    def words(self, image):
        i = len(self.calls)
        rng = random.Random(i * 7919 + 13)
        stack = inspect.stack()[1:4]
        asker = stack[0].function
        f = image.width / 1920.0
        out = []
        if asker in ("quick_words", "ocr_words"):
            loc = stack[0].frame.f_locals
            second = asker == "ocr_words" and loc["variant"] is not loc["big"]
            for t, x, y, w, h, kind, row in self.layout:
                if kind != "name" and len(t) == 1 and rng.random() < 0.8:
                    continue          # (lone digits are often missed)
                if kind == "name" and rng.random() < (0.25 if second else 0.08):
                    continue
                if kind != "name" and rng.random() < 0.05:
                    t = t.replace("0", "O").replace("1", "l")
                out.append((t, x * f, y * f, w * f, h * f))
            rec = {"asker": asker, "size": list(image.size), "n": i}
        elif asker == "image_rows":
            loc = stack[0].frame.f_locals
            c, values, n = loc["c"], loc["values"], loc["n"]
            repeat = loc.get("repeat")
            row = min(range(len(self.row_ys)), key=lambda k: abs(self.row_ys[k] - c["y"])) if self.row_ys else 0
            col = len(values)
            vals = row_values()[row] if row < len(row_values()) else []
            v = str(vals[col]) if col < len(vals) else "7"
            pick = rng.randrange(10)
            if pick == 0:
                texts = ["max", "max"]
            elif pick == 1:
                texts = ["max", (v * 3 if repeat else v).replace("1", "l").replace("0", "O"), "max"]
            elif pick == 2 and repeat:
                texts = ["max", v * 2 + "9", "max"]
            elif pick == 3:
                texts = ["max", v[:1], ",", v[1:] or "0", "max"] if len(v) > 1 else ["max", v * (3 if repeat else 1), "max"]
            else:
                texts = ["max", v * 3 if repeat else v, "max"]
            texts = [t for t in texts if t]
            x = 40
            for t in texts:
                out.append((t, x, 30, len(t) * 20, 40))
                x += len(t) * 20 + 12
            rec = {"asker": asker, "size": list(image.size), "row": row, "col": col, "n_variant": n}
        else:       # (_read_name, read_name: a name read again)
            pick = rng.randrange(5)
            gone = [row_names()[r] for r in self.gone] or ["Ambi"]
            if pick == 0:
                texts = []
            elif pick == 1:
                texts = ["|", "a"]
            else:
                texts = gone[rng.randrange(len(gone))].split()
            x = 10
            for t in texts:
                out.append((t, x, 8, len(t) * 30, 40))
                x += len(t) * 30 + 15
            rec = {"asker": asker, "size": list(image.size)}
        rec["words"] = [list(w) for w in out]
        self.calls.append(rec)
        return list(out)


def draw_board(gone_names=()):
    img = scoreboard.sample()
    if gone_names:
        d = ImageDraw.Draw(img)
        r = 0
        for t, team in enumerate(scoreboard.SAMPLE):
            colour = (30, 100, 190) if t == 0 else (210, 110, 30)
            for i, _ in enumerate(team):
                y = (300 if t == 0 else 640) + i * 54
                if r in gone_names:
                    d.rectangle((590, y - 20, 1000, y + 20), fill=tuple(c * 45 // 100 for c in colour))
                r += 1
    return img


def strip_at(v):
    if isinstance(v, dict):
        return {k: strip_at(x) for k, x in v.items() if k not in ("at", "age")}
    if isinstance(v, list):
        return [strip_at(x) for x in v]
    return v


def main():
    out_dir = sys.argv[1]
    os.makedirs(os.path.join(out_dir, "frames"), exist_ok=True)
    dump = {"hud": [], "board": []}
    n = 0

    # The spectator HUD.
    ocr = HudOcr()
    moments = [
        {"seed": 1, "left": 0, "right": 0, "timer": "2:59", "name": "Rexen"},
        {"seed": 2, "left": 1, "right": 0, "timer": "0:45", "name": "hashom-7"},
        {"seed": 3, "left": 1, "right": 1, "timer": "1:07", "name": "Tr1ixd", "left_colour": (210, 110, 30),
         "right_colour": (30, 100, 190)},
        {"seed": 4, "left": 2, "right": 1, "timer": "0:03", "name": "", "timer_colour": (230, 40, 40)},
        {"seed": 5, "left": 12, "right": 11, "timer": "2:15", "name": "6 SHOTZZY"},
        {"seed": 6, "hud": False},
        {"seed": 7, "left": 0, "right": 0, "timer": "", "name": "Beaulo", "left_colour": (240, 240, 240)},
    ]
    seq_reader = reader.Reader()
    seq_reader._tried, seq_reader._ocr = True, ocr
    scored = []
    seq_reader.on_score = lambda a, b: scored.append([a, b])
    for i, m in enumerate(moments):
        for label, raw in variants(f"hud{i}", draw_hud(m)):
            fn = f"{n:03d}.png"
            raw.save(os.path.join(out_dir, "frames", fn))
            n += 1
            frame = capture.to_reference(raw)
            ocr.truth = {"score_left": m.get("left", ""), "score_right": m.get("right", ""),
                         "timer": m.get("timer", ""), "spectated": m.get("name", "")}
            boxes = {}
            for k in ("score_left", "score_right", "timer", "spectated"):
                b = DEFAULTS["reader"][k]
                boxes[k] = key_of(names.ink(reader.crop(frame, b["x"], b["y"], b["w"], b["h"])))
            reads = {}
            for vname, ch in R_VARIANTS:
                r = dict(DEFAULTS["reader"], **ch)
                one = reader.Reader()
                one._tried, one._ocr = True, ocr
                try:
                    one.read(frame, r)
                    reads[vname] = strip_at(one.info())
                except Exception as e:
                    reads[vname] = repr(e)
            # (the reader that keeps going: frames one after another)
            seq_reader.read(frame, DEFAULTS["reader"])
            seq = strip_at(seq_reader.info())
            seq["spec_cand"] = seq_reader._spec_cand
            seq["timer"] = seq_reader.timer      # (however old: the Rust side reads slower)
            seq["keepers"] = [[seq_reader.left.value, seq_reader.left._cand],
                              [seq_reader.right.value, seq_reader.right._cand]]
            seq["scored"] = list(scored)
            dump["hud"].append({"label": label, "file": fn, "ref": arr_key(frame), "boxes": boxes,
                                "reads": reads, "seq": seq})
            print(label, file=sys.stderr)
    dump["hud_answers"] = ocr.answers

    # The post-game scoreboard.
    bocr = BoardOcr()
    ocrtable._ocr = bocr
    boards = [
        ("board", draw_board(), {}),
        ("board-name-gone", draw_board({3}), {"gone": {3}}),
        ("board-names-gone", draw_board({1, 7}), {"gone": {1, 7}}),
        ("board-shift", None, {"dx": -40, "dy": 30}),
        ("board-720p", None, {"res": (1280, 720)}),
        ("board-1440p", None, {"res": (2560, 1440)}),
        ("board-jpeg", None, {"jpeg": True}),
        ("board-dark", None, {"dark": True}),
        ("board-noise", None, {"noise": True}),
        ("hud-no-board", draw_hud(moments[1]), {"none": True}),
    ]
    base = draw_board()
    orders = [("default", scoreboard.ORDER), ("kda", scoreboard.order_of("score,kills,deaths,assists"))]
    for label, img, how in boards:
        if img is None:
            img = base
            if "dx" in how:
                s = Image.new("RGB", img.size, (18, 20, 26))
                s.paste(img, (how["dx"], how["dy"]))
                img = s
            if "res" in how:
                img = img.resize(how["res"], Image.BICUBIC)
            if how.get("jpeg"):
                buf = io.BytesIO()
                img.save(buf, "JPEG", quality=80)
                img = Image.open(io.BytesIO(buf.getvalue())).convert("RGB")
            if how.get("dark"):
                img = ImageEnhance.Brightness(img).enhance(0.8)
            if how.get("noise"):
                a = np.asarray(img).astype(np.int16)
                noise = np.random.default_rng(seed_of(label) % 2**32).normal(0, 5, a.shape)
                img = Image.fromarray(np.clip(a + noise, 0, 255).astype(np.uint8))
        fn = f"{n:03d}.png"
        img.save(os.path.join(out_dir, "frames", fn))
        n += 1
        frame = Image.fromarray(capture.to_reference(img))
        gone = how.get("gone", ())
        bocr.gone = sorted(gone)
        if how.get("none"):
            bocr.layout = [("ATK", 860, 70, 40, 20, "name", 0), ("3", 870, 76, 12, 22, 0, 0)]
            bocr.row_ys = []
        else:
            bocr.layout = board_layout(how.get("dx", 0), how.get("dy", 0), gone=gone)
            bocr.row_ys = [y + 12 + how.get("dy", 0) for _, _, y, _, _, k, _ in board_layout(gone=()) if k == "name"]
        rec = {"label": label, "file": fn, "ref": key_of(frame), "reads": {}}
        for oname, order in orders:
            start = len(bocr.calls)
            ocrtable.debug.clear()
            try:
                res = scoreboard.read_screen(frame, order)
            except Exception as e:
                res = repr(e)
            rec["reads"][oname] = {"result": res, "debug": list(ocrtable.debug), "calls": [start, len(bocr.calls)]}
        dump["board"].append(rec)
        print(label, file=sys.stderr)
    dump["board_calls"] = bocr.calls
    with open(os.path.join(out_dir, "dump.json"), "w") as f:
        json.dump(dump, f)
    print(f"{n} frames, {len(ocr.answers)} HUD answers, {len(bocr.calls)} scoreboard answers", file=sys.stderr)


if __name__ == "__main__":
    main()
