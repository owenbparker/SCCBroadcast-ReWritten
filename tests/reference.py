"""Reference (pure numpy) versions of the VALORANT reader's matching code,
for the parity tests.

COPIED VERBATIM from SCCBroadcastEngine apps/valhud/valhud/reader.py
(commit 059109dbad5e20420d72bf56ce684d0e6b80597d, 2026-12-06): letterbox,
Frame, templates, windows, ncc_many, _ncc, _agent_icon, _agent_refs,
_icon_bank, _refs_banks, _identify_agent, health_bar, top_portrait,
row_cell. The only changes: the image folders point at tests/fixtures
(WEB_DIR layout replaced by AGENTS_DIR / REFS_DIR, see _agent_icon), and
_identify_agent takes the ncc_many to use (ncc=...) so the native one can be
swapped in. Keep in step with reader.py when its matching changes.
"""

import os

FIXTURES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures")
AGENTS_DIR = os.path.join(FIXTURES, "agents")       # <Agent>.png (web/hud/Resources/Agentes/<Agent>/<Agent>.png)
REFS_DIR = os.path.join(FIXTURES, "reader_refs")    # web/reader_refs
AGENTS = sorted(f[:-4] for f in os.listdir(AGENTS_DIR) if f.endswith(".png"))

REF_H = 1080
TOP_X = {"left": [466, 532, 598, 664, 730], "right": [1191, 1257, 1323, 1389, 1455]}
BAR_Y = (76, 82)
BAR_HALF = 20
PORTRAIT_Y, PORTRAIT_SIZE = 30, 40
ROW_TOP = {"left": 338, "right": 569}
ROW_H = 34
BOARDS = {5: {"top": ROW_TOP, "rows": 5, "seats": {"left": [1, 2, 3, 4, 5], "right": [1, 2, 3, 4, 5]}},
          2: {"top": {"left": 471, "right": 539}, "rows": 2, "seats": {"left": [4, 5], "right": [1, 2]}}}
COLS = {"portrait": (573, 607), "name": (634, 812), "ult": (812, 933),
        "ult_have": (812, 867), "ult_need": (879, 933),
        "k": (934, 973), "d": (974, 1013),
        "a": (1014, 1053), "weapon": (1060, 1168), "shield": (1170, 1204), "creds": (1204, 1294)}

_icons, _refs, _icon_banks, _refs_by_shape = {}, {}, {}, {}


def _np():
    import numpy
    return numpy


def _row_top(frame, side):
    return getattr(frame, "board", BOARDS[5])["top"][side]


def letterbox(image):
    """(top, bottom): the black bars above and below a 16:9 picture on a
    taller screen (16:10, 4:3), in pixels; (0, 0) for none. The bars are
    where a 16:9 picture would leave them, and must be black there (a dark
    scene can make the black run further, never shorter)."""
    np = _np()
    w, h = image.size
    inner = round(w * 9 / 16)
    if h - inner < max(8, h * 0.02):
        return 0, 0
    top = (h - inner) // 2
    bottom = h - inner - top
    step = max(1, w // 240)
    g = np.asarray(image.convert("L"))[:, ::step]
    if (g[:max(1, top - 1)] <= 8).all() and (g[h - max(1, bottom - 1):] <= 8).all():
        return top, bottom
    return 0, 0


class Frame:
    """A captured frame and the mapping from 1920x1080 coordinates to it."""

    def __init__(self, image):
        # A capture of just the top of the window says how tall the whole was.
        info = image.info if hasattr(image, "info") else {}
        full = info.get("full_height", image.height)
        self.image = image if getattr(image, "mode", "") == "RGB" else image.convert("RGB")   # (read only: no copy)
        # The game's picture inside black bars (a 16:10 or 4:3 screen showing
        # 16:9): the layout is found inside them.
        self.top, bottom = (0, 0) if "full_height" in info else letterbox(self.image)
        self.geom = (self.image.width, full, self.top, bottom)   # (see RegionFrame)
        full -= self.top + bottom
        self.k = full / REF_H
        self.cx = self.image.width / 2

    def x(self, x):
        return round(self.cx + (x - 960) * self.k)

    def y(self, y):
        return round(self.top + y * self.k)

    def crop(self, x0, y0, x1, y1, size=None):
        """A region given in 1080p coordinates, resized back to 1080p scale
        (or to size) so the measurements below hold at any resolution."""
        from PIL import Image
        img = self.image.crop((self.x(x0), self.y(y0), self.x(x1), self.y(y1)))
        target = size or (x1 - x0, y1 - y0)
        return img if img.size == target else img.resize(target, Image.BILINEAR)


def templates(rgb, mask):
    """Templates for ncc_many: rgb (A, n, 3), mask (A, n) (1 where a pixel
    counts). Worked out once and kept."""
    np = _np()
    mask = np.asarray(mask, dtype=np.float64)
    tm = np.asarray(rgb, dtype=np.float64) * mask[..., None]
    return mask, tm.reshape(len(tm), -1), tm.sum(axis=2), (tm * tm).sum(axis=2)


def windows(win, inside):
    """Windows for ncc_many, worked out once: win (O, n, 3) (0 where outside
    the picture), inside (O, n) (1 where a window's pixel is in it)."""
    np = _np()
    win = np.ascontiguousarray(win, dtype=np.float64)
    O = win.shape[0]
    flat = win.reshape(O, -1)
    three = np.ones(3)
    return (flat, np.asarray(inside, dtype=np.float64), (win.reshape(-1, 3) @ three).reshape(O, -1),
            ((flat * flat).reshape(-1, 3) @ three).reshape(O, -1))


def ncc_many(win, inside, bank, prepared=None):
    """Normalised cross-correlation of every window against every template,
    each over the pixels both cover (the same number _ncc gives for each
    pair, all at once: a few matrix products instead of thousands of small
    numpy calls, which held the whole app up).

    win, inside: see windows() (or prepared=windows(win, inside), to compare
    the same windows with several banks); bank: templates(). Returns ((A, O)
    scores, (A, O) pixels compared)."""
    np = _np()
    mask, tflat, tsum, tsq = bank
    flat, inside, wsum, wsq = prepared or windows(win, inside)
    count = mask @ inside.T                       # pixels compared
    n = 3 * count                                 # values compared (3 a pixel)
    sa = mask @ wsum.T                            # the windows' side
    saa = mask @ wsq.T
    sb = tsum @ inside.T                          # the templates' side
    sbb = tsq @ inside.T
    sab = tflat @ flat.T
    with np.errstate(divide="ignore", invalid="ignore"):
        safe = np.maximum(n, 1)
        va = saa - sa * sa / safe
        vb = sbb - sb * sb / safe
        cov = sab - sa * sb / safe
        d = np.sqrt(np.maximum(va, 0) * np.maximum(vb, 0))
        ok = (n > 0) & (va > 1e-9 * np.maximum(saa, 1)) & (vb > 1e-9 * np.maximum(sbb, 1))
        out = np.where(ok, cov / np.where(ok, d, 1), 0.0)
    return out, count


def _ncc(a, b):
    np = _np()
    a = a - a.mean()
    b = b - b.mean()
    d = np.sqrt((a * a).sum() * (b * b).sum())
    return float((a * b).sum() / d) if d else 0.0


def _agent_icon(agent, size):
    np = _np()
    from PIL import Image
    key = (agent, size)
    if key not in _icons:
        path = os.path.join(AGENTS_DIR, agent + ".png")
        t = np.asarray(Image.open(path).convert("RGBA").resize((size, size), Image.LANCZOS), dtype=np.float32)
        _icons[key] = (t[..., :3], t[..., 3] > 128)
    return _icons[key]


def _agent_refs(agent, kind):
    np = _np()
    from PIL import Image
    key = (agent, kind)
    if key not in _refs:
        _refs[key] = []
        if kind and os.path.isdir(REFS_DIR):
            for name in sorted(os.listdir(REFS_DIR)):
                if name.lower().startswith(f"{agent}-{kind}".lower()) and name.endswith(".png"):
                    img = Image.open(os.path.join(REFS_DIR, name)).convert("RGB")
                    _refs[key].append(np.asarray(img, dtype=np.float32))
    return _refs[key]


def _icon_bank(agents, s):
    """templates() of these agents' icons at size s."""
    np = _np()
    key = (tuple(agents), s)
    bank = _icon_banks.get(key)
    if bank is None:
        icons = [_agent_icon(a, s) for a in agents]
        bank = templates(np.stack([rgb.reshape(-1, 3) for rgb, _ in icons]),
                         np.stack([m.reshape(-1) for _, m in icons]))
        if len(_icon_banks) > 64:
            _icon_banks.clear()
        _icon_banks[key] = bank
    return bank


def _refs_banks(agents, kind):
    """The real portraits of these agents, by size: {(h, w): (templates(),
    the agent's index for each)}. Kept."""
    np = _np()
    key = (tuple(agents), kind)
    banks = _refs_by_shape.get(key)
    if banks is None:
        found = {}
        for i, agent in enumerate(agents):
            for ref in _agent_refs(agent, kind):
                found.setdefault(ref.shape[:2], []).append((i, ref))
        banks = {}
        for (h, w), refs in found.items():
            banks[(h, w)] = (templates(np.stack([r.reshape(-1, 3) for _, r in refs]), np.ones((len(refs), h * w))),
                             np.array([i for i, _ in refs]))
        if len(_refs_by_shape) > 64:
            _refs_by_shape.clear()
        _refs_by_shape[key] = banks
    return banks


def _identify_agent(crop, sizes, slack, agents, kind, ncc=None):
    ncc = ncc or ncc_many
    np = _np()
    slide = np.lib.stride_tricks.sliding_window_view
    c = np.asarray(crop, dtype=np.float64)
    if c.ndim == 2:
        c = np.repeat(c[..., None], 3, axis=2)
    c = c[..., :3]
    H, W = c.shape[:2]
    best = np.full(len(agents), -1.0)
    # Every real portrait of one size at once (one matrix product per size,
    # not one per portrait).
    for (h, w), (bank, owner) in _refs_banks(agents, kind).items():
        if H < h or W < w:
            continue
        v = slide(c, (h, w, 3))[:, :, 0].reshape(-1, h * w, 3)
        score, _ = ncc(v, np.ones(v.shape[:2]), bank)
        np.maximum.at(best, owner, score.max(axis=1))
    for s in sizes:
        # The crop padded with nothing round it, so a window can hang off its
        # edges (only the pixels on the crop count, as before).
        pad = slack + s
        padded = np.zeros((H + 2 * pad, W + 2 * pad, 3))
        padded[pad:pad + H, pad:pad + W] = c
        on = np.zeros((H + 2 * pad, W + 2 * pad))
        on[pad:pad + H, pad:pad + W] = 1
        lo, hi = pad - slack, pad + slack + 1
        v = slide(padded, (s, s, 3))[lo:hi, lo:hi, 0].reshape(-1, s * s, 3)
        inside = slide(on, (s, s))[lo:hi, lo:hi].reshape(-1, s * s)
        # (offsets whose overlap with the crop is under 10 px a side don't count)
        span = [min(H, d + s) - max(0, d) for d in range(-slack, slack + 1)]
        spanx = [min(W, d + s) - max(0, d) for d in range(-slack, slack + 1)]
        wide = np.array([[sy >= 10 and sx >= 10 for sx in spanx] for sy in span]).reshape(-1)
        score, count = ncc(v, inside, _icon_bank(agents, s))
        score = np.where(wide[None, :] & (count >= 120), score, -np.inf)
        best = np.maximum(best, score.max(axis=1))
    out = [(round(float(b), 3), agent) for b, agent in zip(best, agents)]
    out.sort(reverse=True)
    return out


def health_bar(frame, side, slot):
    """(alive, health 0-100) from the bar under a portrait."""
    x = TOP_X[side][slot - 1]
    strip = frame.crop(x - BAR_HALF, BAR_Y[0], x + BAR_HALF, BAR_Y[1])
    # White when healthy, red when low: any bright or red pixel is bar (the
    # bar's frame is a dull grey, never either). At a few HP the bar is a
    # pixel or so of red, so one column is enough: a dead player has no bar.
    # (_bar_pixel for every pixel at once: pixel by pixel was most of the
    # fast loop's time, ten times a second)
    np = _np()
    a = np.asarray(strip.convert("RGB") if strip.mode != "RGB" else strip, dtype=np.int16)
    r, g, b = a[..., 0], a[..., 1], a[..., 2]
    bar = (a.max(axis=2) >= 170) | ((r >= 90) & (r - g >= 40) & (r - b >= 30))
    lit = int(bar.any(axis=0).sum())
    if lit < 1:
        return False, 0
    if lit >= strip.width - 2:
        return True, 100   # full (the bar's ends are soft)
    return True, max(1, round(100 * lit / strip.width))


def top_portrait(frame, side, slot):
    x = TOP_X[side][slot - 1]
    from PIL import Image
    crop = frame.crop(x - 20 - 3, PORTRAIT_Y - 3, x + 20 + 3, PORTRAIT_Y + PORTRAIT_SIZE + 3)
    return crop.transpose(Image.FLIP_LEFT_RIGHT) if side == "right" else crop


def row_cell(frame, side, row, col, pad=0):
    x0, x1 = COLS[col]
    y0 = _row_top(frame, side) + ROW_H * row
    return frame.crop(x0, y0 + pad, x1, y0 + ROW_H - pad)
