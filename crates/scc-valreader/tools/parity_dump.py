"""Parity harness, Python side: runs the Python VALORANT reader on frames and
dumps every reading (and every text-recognition answer it was given) as JSON,
for the Rust side (examples/parity.rs) to read the same frames with the same
answers and require identical readings.

Text recognition is Windows-only, so both sides get synthetic answers: a stub
here finds the pieces of ink in each picture the reader hands over (the label
words it rendered itself are recognised as those words; anything else gets a
number, a name, a clock... depending on who asked, seeded by the pixels) and
the answers are stored by the picture's bytes. The Rust side looks each
picture up by its bytes: a picture not in the table is a picture the Rust
reader built differently (a parity failure itself).

    /home/user/pyenv/bin/python tools/parity_dump.py OUT.json FRAME_OR_DIR...

A directory of a recording (frames/NNNNNN-SSSSSS.ss.jpg) is also read in
sequence (agents learned, digit shapes learned, the clock taken from the file
names), as the live reader would."""
import glob
import hashlib
import inspect
import json
import os
import sys
import time

REPO = "/home/user/sccbroadcastengine"
sys.path[:0] = [os.path.join(REPO, "apps", "valhud"), REPO]

CLOCK = [1_000_000.0]
time.time = lambda: CLOCK[0]   # (the readers' rate limits: a clock the dump controls)

from PIL import Image  # noqa: E402
from valhud import reader, selectreader, killfeed, glyphbank, timeouts  # noqa: E402

NAMES = ["Panda", "Nate", "lilzahzah", "Jerk", "peroR", "Gora46", "Juwan", "bang", "Asuna", "Derke", "Boaster",
         "Chronicle", "Leo", "Alfajer", "yay", "Demon1", "Ethan", "Boostio", "C0M", "Victor"]
TAGS = ["FIT", "SEN", "100T", "NRG", "FUT"]


def key_of(image):
    h = hashlib.sha1()
    h.update(f"{image.mode}|{image.width}|{image.height}|".encode())
    h.update(image.tobytes())
    return h.hexdigest()


def _seed(*parts):
    return int(hashlib.sha1("|".join(map(str, parts)).encode()).hexdigest()[:12], 16)


_label_masks = {}


def _labels():
    """The label words' ink, cropped to it: {(w, h, ink bytes): text}."""
    for (text, height), img in list(reader._label_cache.items()):
        if (text, height) in _label_masks:
            continue
        g = img.convert("L")
        box = g.point(lambda v: 255 if v < 128 else 0).getbbox()
        if not box:
            continue
        c = g.crop(box).point(lambda v: 1 if v < 128 else 0)
        _label_masks[(text, height)] = ((c.width, c.height, c.tobytes()), text)
    return {k: t for k, t in _label_masks.values()}


def blobs(image):
    """[(x0, y0, x1, y1, ink bytes)] the pieces of dark ink, by lines then left to right."""
    g = image.convert("L")
    w, h = g.size
    px = g.load()
    dark = [[px[x, y] < 128 for x in range(w)] for y in range(h)]
    rows = [any(r) for r in dark]
    bands, y = [], 0
    while y < h:
        if rows[y]:
            s = y
            gap = 0
            while y < h and (rows[y] or gap < 3):
                gap = 0 if rows[y] else gap + 1
                y += 1
            bands.append((s, y - gap))
        y += 1
    out = []
    for y0, y1 in bands:
        cols = [any(dark[yy][x] for yy in range(y0, y1)) for x in range(w)]
        x = 0
        while x < w:
            if cols[x]:
                s = x
                gap = 0
                while x < w and (cols[x] or gap < 10):
                    gap = 0 if cols[x] else gap + 1
                    x += 1
                x1 = x - gap
                ys = [yy for yy in range(y0, y1) if any(dark[yy][s:x1])]
                by0, by1 = ys[0], ys[-1] + 1
                bits = bytes(1 if dark[yy][xx] else 0 for yy in range(by0, by1) for xx in range(s, x1))
                out.append((s, by0, x1, by1, bits))
            x += 1
    return out


def _digits(seed, n):
    s = str(seed % 10 ** n).zfill(n) if n > 1 else str(seed % 10)
    if n > 1 and s[0] == "0" and seed % 3:
        s = str(1 + seed % 9) + s[1:]
    return s


def _number(seed, w, h):
    n = max(1, min(4, round(w / (0.55 * max(1, h)))))
    text = _digits(seed, n)
    r = (seed >> 20) % 100
    if r < 6:
        i = (seed >> 8) % len(text)
        text = text[:i] + "OlSBZ"[(seed >> 12) % 5] + text[i + 1:]
    elif n == 4 and r < 50:
        text = text[0] + "," + text[1:]
    return text


def _caller():
    for fi in inspect.stack()[2:]:
        mod = fi.frame.f_globals.get("__name__", "")
        if mod.startswith("valhud.") and fi.function != "words":
            return mod, fi.function, fi.frame.f_locals
    return "", "", {}


class StubOcr:
    """Synthetic text recognition (see the module's docs); every answer kept by picture."""

    def __init__(self, table):
        self.table = table

    def words(self, image):
        k = key_of(image)
        if k in self.table:
            return [tuple(w) for w in self.table[k]]
        mod, fn, local = _caller()
        labels = _labels()
        found = blobs(image)
        is_label = [labels.get((b[2] - b[0], b[3] - b[1], b[4])) for b in found]
        words = []
        for i, ((x0, y0, x1, y1, bits), lab) in enumerate(zip(found, is_label)):
            seed = _seed(k, i, bits[:64])
            cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
            w, h = x1 - x0, y1 - y0
            if lab:
                text = lab if (seed % 50) else lab.upper()
            elif any(is_label):
                if (seed >> 30) % 100 < 5:
                    continue   # (a number the recognition missed)
                text = _number(seed, w, h)
            elif fn == "read_score_line":
                text = f"{seed % 2}:{(seed >> 4) % 60:02d}" if abs(cx - image.width / 2) < image.width * 0.2 \
                    else _number(seed, w, h)
            elif fn == "read_summary" and "texts" in local:
                text = " / ".join(str((seed >> s) % 25) for s in (0, 8, 16))
            elif fn == "_timeout_words":
                text = ["TACTICAL", "TIMEOUT", "STARTING", "TIME0UT"][seed % 4]
            elif fn == "read_timeout":
                text = ["ATTACKERS", "DEFENDERS", "ATTACK", "DEF"][seed % 4]
            else:
                r = (seed >> 24) % 100
                if i == 0 and r < 18 and len(found) > 1:
                    text = TAGS[seed % len(TAGS)] + " |"
                elif r >= 90:
                    text = "|"
                else:
                    text = NAMES[seed % len(NAMES)]
            words.append((text, round(cx, 2), round(cy, 2)))
        self.table[k] = [list(w) for w in words]
        return words


def jsonable(v):
    if isinstance(v, dict):
        return {(k if isinstance(k, str) else json.dumps(jsonable(k))): jsonable(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [jsonable(x) for x in v]
    return v


def face_digest(face):
    if face is None:
        return None
    return hashlib.sha1(face.astype("int16").tobytes()).hexdigest()


def reset():
    reader._timeout_ocr_at[0] = 0.0


def one(img, ocr):
    """Every reading off one frame on its own."""
    out = {}
    frame = reader.Frame(img)
    reset()
    up = reader.read_frame(img, ocr, {}, None)
    out["frame"] = jsonable(up)
    seats = {(p["team"], p["slot"]): p["agent"] for p in up["players"] if p.get("agent")}
    attackers = up["match"].get("attackers")
    out["killfeed_bars"] = jsonable(killfeed.find_bars(frame))
    if attackers:
        out["killfeed"] = jsonable(killfeed.read(frame, seats, attackers))
    out["select"] = jsonable(selectreader.read(img, ocr, {}, None, None))
    out["summary_open"] = reader.summary_open(frame)
    if out["summary_open"]:
        out["summary"] = jsonable(reader.read_summary(frame, ocr))
    out["spectated_text"] = reader.spectated_text(frame, ocr)
    out["spectated_agent"] = jsonable(reader.spectated_agent(frame))
    out["clock"] = face_digest(reader.clock_face(frame))
    out["history"] = jsonable(reader.round_history(frame))
    out["scoreboard_open"] = reader.scoreboard_open(frame)
    out["in_match"] = reader.in_match(frame)
    out["select_header"] = reader.select_header(frame)
    out["timeout_bar"] = jsonable(reader.timeout_bar(frame))
    return out


def stamp(path):
    base = os.path.basename(path).rsplit(".", 1)[0]
    try:
        return float(base.split("-", 1)[1])
    except (IndexError, ValueError):
        return None


def sequence(paths, ocr):
    """A recording's frames in order, with what the live reader keeps between them."""
    known, bank = {}, glyphbank.GlyphBank(None)
    names, layout = {}, selectreader.Layout()
    watch, tw = reader.ClockWatch(), timeouts.TimeoutWatch()
    out = []
    t0 = CLOCK[0]
    for i, path in enumerate(paths):
        t = stamp(path)
        CLOCK[0] = t0 + (t if t is not None else i * 1.5)
        img = Image.open(path).convert("RGB")
        frame = reader.Frame(img)
        reset()
        up = reader.read_frame(img, ocr, dict(known), bank)
        for side, slot, agent in up.get("seen_agents") or []:
            known[(side, slot)] = agent
        sel = selectreader.read(img, ocr, names, layout, ["Panda Nate", "lilzahzah", "Gora46"])
        m = up["match"]
        paused = watch.see(reader.clock_face(frame), now=CLOCK[0], timeout=bool(m.get("timeout")),
                           buy=m.get("phase") == "buy")
        if m.get("attackers"):
            tw.step(m.get("timeout"), m.get("attackers"), now=CLOCK[0])
        tw.check(now=CLOCK[0])
        out.append({"frame": jsonable(up), "select": jsonable(sel), "paused": paused,
                    "timeout_live": jsonable(tw.live()), "known": len(known)})
    return out


def readable(path):
    try:
        Image.open(path).convert("RGB")
        return True
    except Exception:
        print(f"skipped (unreadable): {path}")
        return False


def main(argv):
    dest, sources = argv[0], argv[1:]
    table = {}
    ocr = StubOcr(table)
    frames, seqs = [], []
    for src in sources:
        if os.path.isdir(src):
            fr = os.path.join(src, "frames")
            paths = sorted(glob.glob(os.path.join(fr if os.path.isdir(fr) else src, "**", "*.*"), recursive=True))
            paths = [p for p in paths if p.lower().endswith((".png", ".jpg", ".jpeg", ".webp")) and readable(p)]
            if os.path.isdir(fr):
                seqs.append({"name": src, "paths": paths, "steps": sequence(paths, ocr)})
        else:
            paths = [src]
        for p in paths:
            img = Image.open(p).convert("RGB")
            frames.append({"path": p, "pixels": key_of(img), "out": one(img, ocr)})
    # Timing: read_frame alone, answers replayed from the table.
    replay = StubOcr(table)
    took = []
    for f in frames:
        img = Image.open(f["path"]).convert("RGB")
        reset()
        t = time.perf_counter()
        reader.read_frame(img, replay, {}, None)
        took.append((time.perf_counter() - t) * 1000)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump({"frames": frames, "sequences": seqs, "ocr": table,
                   "timing_ms": {"read_frame": took}}, f)
    took.sort()
    print(f"{len(frames)} frames, {len(seqs)} sequences, {len(table)} OCR pictures; "
          f"read_frame median {took[len(took) // 2]:.1f} ms" if took else "no frames")


if __name__ == "__main__":
    main(sys.argv[1:])
