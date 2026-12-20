"""Parity harness, Python side: runs the Python CoD HUD's screen reader
(detect.py, names.py, postgame.py, gameflow.py, capture.py's scaling, the
demo's blurred frame) on frames and dumps every reading, and every
text-recognition answer it was given, as JSON, for the Rust side
(examples/parity.rs) to read the same frames with the same answers and
require identical readings.

Text recognition is Windows-only, so both sides get synthetic answers: a
stub here answers each picture it's handed with words chosen by who asked
(a name cell, a scoreboard name, a score, the countdown banner) and seeded
by the picture's bytes; the answers are stored by the picture's bytes. The
Rust side looks each picture up by its bytes: a picture not in the table is
one the Rust reader built differently (a parity failure itself).

    /home/user/pyenv/bin/python tools/parity_dump.py OUT_DIR [EXTRA_FRAME...]

Writes OUT_DIR/dump.json and the frames (PNG, lossless: a JPEG variant is
stored as the picture Pillow decoded) in OUT_DIR/frames/. The frames: the
demo screenshot (web/assets/demo/game.png), the end-of-game scoreboard
(postgame.png), the CDL screenshot fixture, the drawn demo match
(demo.DemoGame) and any EXTRA_FRAME, each also scaled to 1440p, 720p and
900p, JPEG-compressed, darkened, shifted, noisy, and (the scoreboard) with
numbers rubbed out.
"""
import copy
import hashlib
import inspect
import io
import json
import os
import sys
import time

REPO = "/home/user/sccbroadcastengine"
sys.path[:0] = [os.path.join(REPO, "apps", "codhud"), REPO]

import numpy as np  # noqa: E402
from PIL import Image, ImageEnhance  # noqa: E402

from codhud import capture, demo, detect, gameflow, names, postgame  # noqa: E402
from codhud.config import DEFAULTS, WEB_DIR  # noqa: E402

PLAYERS = ["Shotzzy", "Dashy", "HyDra", "Kenny", "Scrap", "Simp", "aBeZy", "Cellium", "Pred", "Envoy",
           "Ghosty", "Kremp", "BigR3aL", "Zett7abyte", "Last__Stand", "Fri_9thalix", "6 SHOTZZY", "Psych9de1ic"]
TEAMS = ["OpTic Texas", "Atlanta FaZe", "LA Thieves", "Toronto Ultra", "Boston Breach"]


def key_of(image):
    h = hashlib.sha1()
    h.update(f"{image.mode}|{image.width}|{image.height}|".encode())
    h.update(image.tobytes())
    return h.hexdigest()


def arr_key(a):
    """A numpy picture's key (as an RGB / L image)."""
    a = np.ascontiguousarray(a)
    return key_of(Image.fromarray(a, "RGB" if a.ndim == 3 else "L"))


def seed_of(k, salt=""):
    return int(hashlib.sha1((k + salt).encode()).hexdigest()[:12], 16)


def mask_bits(m):
    return "".join("1" if v else "0" for v in np.asarray(m).ravel())


class StubOcr:
    """Answers by who asked, seeded by the picture; every answer kept."""

    def __init__(self):
        self.answers = {}

    def words(self, image):
        k = key_of(image)
        if k in self.answers:
            return [tuple(w) for w in self.answers[k]]
        callers = [f.function for f in inspect.stack()[1:6]]
        s = seed_of(k)
        w = image.width
        if "says_starting" in callers:
            pick = s % 5
            texts = [["MATCH", "STARTING", "IN"], ["STARTNG", "IN"], ["5"], [], ["SEARCH", "DESTROY"]][pick]
        elif "read_score" in callers:
            pick = s % 6
            if pick == 0:
                texts = []
            elif pick == 1:
                n = s // 7 % 10
                texts = [f"{n}{n}"]        # (the lone digit read twice)
            elif pick == 2:
                texts = ["1O", "5"]        # (look-alike letters)
            elif pick == 3:
                texts = [str(s // 11 % 400)]
            else:
                texts = [str(s // 13 % 251)]
        elif "read_words" in callers:
            pick = s % 6
            if pick == 0:
                texts = []
            elif pick == 1:
                texts = TEAMS[s // 7 % len(TEAMS)].split()
            else:
                texts = PLAYERS[s // 7 % len(PLAYERS)].split()
        elif "read_cell" in callers:
            pick = s % 7
            texts = [] if pick == 0 else PLAYERS[s // 7 % len(PLAYERS)].split()
        else:
            texts = ["?"]
        n = max(1, len(texts))
        # (x centres out of order now and then: the readers sort by x)
        order = list(range(len(texts)))
        if len(texts) > 1 and s % 3 == 0:
            order.reverse()
        out = []
        for i, t in zip(order, texts):
            out.append((t, (i + 0.5) * w / n + (s % 7) * 0.25, image.height / 2 + (s % 5) * 0.5))
        self.answers[k] = out
        return list(out)


class FakeNames:
    def __init__(self, ocr):
        self._ocr = ocr

    def available(self):
        return True

    def info(self):
        return {"names": ["Shotzzy", "Dashy", "", "Kenny", "Scrap", "", "aBeZy", "Cellium"], "card": ""}


def variants(name, img):
    """(label, raw picture) for a picture and its variants."""
    img = img.convert("RGB") if img.mode not in ("RGB", "RGBA") else img
    out = [(name, img)]
    out.append((name + "@1440p", img.convert("RGB").resize((2560, 1440), Image.BICUBIC)))
    out.append((name + "@720p", img.convert("RGB").resize((1280, 720), Image.BILINEAR)))
    out.append((name + "@900p", img.convert("RGB").resize((1600, 900), Image.LANCZOS)))
    buf = io.BytesIO()
    img.convert("RGB").save(buf, "JPEG", quality=80)
    out.append((name + "+jpeg", Image.open(io.BytesIO(buf.getvalue())).convert("RGB")))
    out.append((name + "+dark", ImageEnhance.Brightness(img.convert("RGB")).enhance(0.8)))
    shifted = Image.new("RGB", img.size)
    shifted.paste(img.convert("RGB"), (3, 2))
    out.append((name + "+shift", shifted))
    a = np.asarray(img.convert("RGB")).astype(np.int16)
    noise = np.random.default_rng(seed_of(name) % 2**32).normal(0, 5, a.shape)
    out.append((name + "+noise", Image.fromarray(np.clip(a + noise, 0, 255).astype(np.uint8))))
    return out


def readings(frame, smooth, ocr, book):
    """Everything the readers make of one frame (numpy 1920x1080 RGB)."""
    r = {}
    try:
        st, colours = detect.hud_reading(frame, DEFAULTS)
        r["hud"] = [st, colours]
    except Exception as e:
        r["hud"] = repr(e)
    r["spectated"] = detect.spectated(frame, DEFAULTS)
    cells = []
    for box in DEFAULTS["names"]["rows"] + [DEFAULTS["names"]["card"]]:
        cell = detect.crop(frame, box["x"], box["y"], box["w"], box["h"])
        cells.append([key_of(names.ink(cell)), names.read_cell(frame, box, ocr)])
    r["names"] = cells
    for label, f in (("pg", smooth), ("pg_nearest", frame)):
        r[label + "_lines"] = [int(v) for v in postgame.find_lines(f)]
        r[label + "_is"] = bool(postgame.is_postgame(f))
        try:
            r[label + "_scan"] = postgame.scan(f, ocr, names=True)
        except Exception as e:
            r[label + "_scan"] = repr(e)
        try:
            r[label + "_numbers"] = postgame.scan(f, None)
        except Exception as e:
            r[label + "_numbers"] = repr(e)
        try:
            r[label + "_read"] = postgame.read(f, ocr)
        except Exception as e:
            r[label + "_read"] = "error: " + str(e)
    g = {}
    for s in ("left", "right", "banner"):
        cell = detect.crop(frame, *gameflow._box({}, s))
        img = gameflow.score_ink(cell)
        g[s + "_ink"] = key_of(img) if img is not None else None
        g[s + "_glyphs"] = [mask_bits(m) for m in gameflow.glyphs(cell)]
        if s != "banner":
            try:
                g[s] = gameflow.read_score(cell, ocr, None, s, book)
            except Exception as e:
                g[s] = repr(e)
        else:
            g["banner_mask"] = int(gameflow.banner_mask(cell).sum())
            g["starting"] = bool(gameflow.says_starting(cell, ocr))
    r["gameflow"] = g
    return r


def strip_at(v):
    if isinstance(v, dict):
        return {k: strip_at(x) for k, x in v.items() if k not in ("at", "age")}
    if isinstance(v, list):
        return [strip_at(x) for x in v]
    return v


def main():
    out_dir = sys.argv[1]
    os.makedirs(os.path.join(out_dir, "frames"), exist_ok=True)
    ocr = StubOcr()
    sources = [("game", Image.open(os.path.join(WEB_DIR, "assets", "demo", "game.png"))),
               ("postgame", Image.open(os.path.join(WEB_DIR, "assets", "demo", "postgame.png")))]
    cdl = Image.new("RGB", (1920, 1080))
    cdl.paste(Image.open(os.path.join(REPO, "apps", "codhud", "tests", "fixtures", "cdl-top.png")).convert("RGB"))
    sources.append(("cdl", cdl))
    game = demo.DemoGame()
    for i, ch in enumerate([{}, {"hud": "score"}, {"hud": "off"}, {"dead": {0, 6}, "objective": {3, 5}, "spectated": 2},
                            {"spectated": 6, "dead": set(), "objective": set()}]):
        m = dict(game.moment(5 + i * 9), **ch)
        sources.append((f"demogame{i}", Image.fromarray(game.draw(m))))
    for p in sys.argv[2:]:
        sources.append((os.path.basename(p), Image.open(p)))
    # The scoreboard with numbers rubbed out (a row, a column, one cell).
    pg = sources[1][1].convert("RGB")
    a = np.asarray(postgame.load_picture(open(os.path.join(WEB_DIR, "assets", "demo", "postgame.png"), "rb").read())).copy()
    lines = postgame.find_lines(a)
    if lines:
        y = lines[0] + postgame.ROW_DY + postgame.ROW_STEP
        b = a.copy(); b[y - 18:y + 18, 676:1194] = b[y - 30, 700]
        sources.append(("pg-row-gone", Image.fromarray(b)))
        b = a.copy(); b[:, 1100:1194] = b[lines[0] + 5, 1150]
        sources.append(("pg-damage-gone", Image.fromarray(b)))
        b = a.copy(); b[y - 18:y + 18, 782:876] = 255
        sources.append(("pg-white-cell", Image.fromarray(b)))
    del pg

    frames, book = [], gameflow.DigitBook(None)
    dump = {"frames": [], "answers": None}
    n = 0
    for name, src in sources:
        for label, raw in variants(name, src):
            fn = f"{n:03d}.png"
            raw.save(os.path.join(out_dir, "frames", fn))
            n += 1
            frame = capture.to_reference(raw)
            smooth = capture.smooth_reference(raw)
            rec = {"label": label, "file": fn, "ref": arr_key(frame), "smooth": arr_key(smooth),
                   "readings": readings(frame, smooth, ocr, book)}
            dump["frames"].append(rec)
            frames.append((label, frame, smooth))
            print(label, file=sys.stderr)
    dump["book"] = {d: [mask_bits(m) for m in ms] for d, ms in sorted(book.book.items())}

    # The demo's frame with the HUD blurred away.
    shown, hidden = demo.ScreenshotDemo().frames()
    dump["demo_hidden"] = arr_key(hidden)

    # The post-game reader over a sequence: each scoreboard look a second apart.
    reader = postgame.PostgameReader()
    fake = FakeNames(ocr)
    cfg = copy.deepcopy(DEFAULTS)
    cfg["match"]["left"]["name"], cfg["match"]["right"]["name"] = "OpTic Texas", "Atlanta FaZe"
    seq = []
    t = 1000.0
    for label, frame, smooth in frames:
        if not label.startswith(("postgame", "pg-")):
            continue
        for _ in range(3):
            try:
                reader.look(smooth, cfg, fake, t)
                err = None
            except Exception as e:
                err = repr(e)
            seq.append({"label": label, "t": t, "error": err, "info": strip_at(reader.info())})
            t += 1.0
        t += 30.0 if label.endswith("noise") else 0.0
    dump["postgame_seq"] = seq

    # The game flow reader over every frame, half a second apart.
    gf = gameflow.GameFlowReader()
    gf.book = gameflow.DigitBook(None)
    gseq = []
    t = 5000.0
    for label, frame, smooth in frames:
        hud = detect.hud_reading(frame, DEFAULTS)[0]
        try:
            gf.look(frame, hud, ocr, {}, t)
            err = None
        except Exception as e:
            err = repr(e)
        gseq.append({"label": label, "t": t, "hud": hud, "error": err, "info": strip_at(gf.info()),
                     "summary": gf.summary()})
        t += 0.5
    dump["gameflow_seq"] = gseq
    dump["answers"] = ocr.answers
    with open(os.path.join(out_dir, "dump.json"), "w") as f:
        json.dump(dump, f)
    print(f"{n} frames, {len(ocr.answers)} text answers", file=sys.stderr)


if __name__ == "__main__":
    main()
