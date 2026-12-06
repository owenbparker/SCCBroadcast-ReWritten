"""scc_native's matching must give the numpy reader's numbers (to 1e-6) on
real crops from 1080p fixture frames, and the same agent rankings."""

import os
import sys

import numpy as np
import pytest
from PIL import Image

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import reference as ref  # noqa: E402

import scc_native  # noqa: E402

FIX = ref.FIXTURES
TOL = 1e-6


def frame(name):
    return ref.Frame(Image.open(os.path.join(FIX, name)).convert("RGB"))


def same(a, b, tol=TOL):
    a, b = np.asarray(a), np.asarray(b)
    assert a.shape == b.shape, (a.shape, b.shape)
    assert np.all(np.isfinite(a) == np.isfinite(b))
    fin = np.isfinite(a)
    err = float(np.max(np.abs(a[fin] - b[fin]))) if fin.any() else 0.0
    assert err <= tol, f"max difference {err}"


def crops():
    """(kind, PIL crop) portraits from the fixture frames, as the reader cuts them."""
    tab = frame("tab_scoreboard.png")
    out = [("top", ref.top_portrait(tab, side, slot)) for side in ("left", "right") for slot in (1, 2, 3, 4, 5)]
    out += [("row", ref.row_cell(tab, side, r, "portrait")) for side in ("left", "right") for r in range(5)]
    two = frame("top_bar_2v2.png")
    out += [("top", ref.top_portrait(two, "left", 4)), ("top", ref.top_portrait(two, "right", 1))]
    # an icon pasted off to one side, hanging off the crop's edge
    icon = Image.open(os.path.join(ref.AGENTS_DIR, "Sage.png")).convert("RGBA").resize((44, 44))
    bg = Image.new("RGB", (46, 46), (40, 60, 80))
    bg.paste(icon, (6, -3), icon)
    out.append(("top", bg))
    return out


def icon_windows(crop, s, slack=3):
    """The windows reader._identify_agent builds for icon size s."""
    slide = np.lib.stride_tricks.sliding_window_view
    c = np.asarray(crop, dtype=np.float64)[..., :3]
    H, W = c.shape[:2]
    pad = slack + s
    padded = np.zeros((H + 2 * pad, W + 2 * pad, 3))
    padded[pad:pad + H, pad:pad + W] = c
    on = np.zeros((H + 2 * pad, W + 2 * pad))
    on[pad:pad + H, pad:pad + W] = 1
    lo, hi = pad - slack, pad + slack + 1
    v = slide(padded, (s, s, 3))[lo:hi, lo:hi, 0].reshape(-1, s * s, 3)
    inside = slide(on, (s, s))[lo:hi, lo:hi].reshape(-1, s * s)
    origins = [(dy, dx) for dy in range(-slack, slack + 1) for dx in range(-slack, slack + 1)]
    return v, inside, origins


def test_random_is_pairwise_ncc():
    # reader's test_ncc_many_is_ncc, against the native version
    rng = np.random.RandomState(4)
    win = rng.randint(0, 255, (6, 50, 3)).astype(float)
    inside = (rng.rand(6, 50) > 0.2).astype(float)
    win *= inside[..., None]
    rgb = rng.randint(0, 255, (3, 50, 3)).astype(float)
    mask = (rng.rand(3, 50) > 0.3).astype(float)
    got, count = scc_native.ncc_many(win, inside, ref.templates(rgb, mask))
    want, wcount = ref.ncc_many(win, inside, ref.templates(rgb, mask))
    same(got, want, 1e-9)
    assert np.array_equal(count, wcount)
    for a in range(3):
        for o in range(6):
            m = (mask[a] * inside[o]) > 0
            assert abs(got[a, o] - ref._ncc(win[o][m].ravel(), rgb[a][m].ravel())) < 1e-9


def test_flat_is_zero():
    bank = ref.templates(np.random.RandomState(1).rand(1, 20, 3) * 255, np.ones((1, 20)))
    got, _ = scc_native.ncc_many(np.full((1, 20, 3), 7.0), np.ones((1, 20)), bank)
    assert got[0, 0] == 0.0


def test_templates_and_windows_tuples_match():
    rgb, mask = ref._agent_icon("Sage", 40)
    rgb = np.stack([rgb.reshape(-1, 3)])
    mask = np.stack([mask.reshape(-1)])
    for a, b in zip(scc_native.templates(rgb, mask), ref.templates(rgb, mask)):
        same(a, b, 0)
    v, inside, _ = icon_windows(crops()[0][1], 40)
    for a, b in zip(scc_native.windows(v, inside), ref.windows(v, inside)):
        same(a, b, 1e-9)


@pytest.mark.parametrize("i", range(13))
def test_icon_windows_on_real_crops(i):
    kind, crop = crops()[i]
    sizes = (40, 42) if kind == "top" else (32, 34, 36)
    for s in sizes:
        bank = ref._icon_bank(ref.AGENTS, s)
        v, inside, origins = icon_windows(crop, s)
        want, wcount = ref.ncc_many(v, inside, bank)
        got, count = scc_native.ncc_many(v, inside, bank)
        same(got, want)
        assert np.array_equal(count, wcount)
        # the same windows cut natively from the crop (no numpy windows at all)
        got2, count2 = scc_native.ncc_patches(np.asarray(crop), origins, (s, s), bank)
        same(got2, want)
        assert np.array_equal(count2, wcount)


def test_real_portrait_refs_full_slide():
    # the reader_refs path: every window position, all inside
    tab = frame("tab_scoreboard.png")
    slide = np.lib.stride_tricks.sliding_window_view
    for kind, crop in (("top", ref.top_portrait(tab, "left", 2)), ("row", ref.row_cell(tab, "right", 0, "portrait"))):
        c = np.asarray(crop, dtype=np.float64)
        H, W = c.shape[:2]
        for (h, w), (bank, _owner) in ref._refs_banks(["Chamber", "Neon"], kind).items():
            if H < h or W < w:
                continue
            v = slide(c, (h, w, 3))[:, :, 0].reshape(-1, h * w, 3)
            want, _ = ref.ncc_many(v, np.ones(v.shape[:2]), bank)
            got, _ = scc_native.ncc_many(v, np.ones(v.shape[:2]), bank)
            same(got, want)
            origins = [(y, x) for y in range(H - h + 1) for x in range(W - w + 1)]
            got2, _ = scc_native.ncc_patches(np.asarray(crop), origins, (h, w), bank)
            same(got2, want)


def test_prepared_float32_like_killfeed_and_observer_card():
    # killfeed: windows() once, then ncc_many(None, None, bank, prepared);
    # spectated_agent: float32 windows.
    card = np.asarray(Image.open(os.path.join(FIX, "card_gora46_cypher.webp")).convert("RGB"), dtype=np.float32)
    area = card[800:880, 100:200]
    s = 40
    wins = np.stack([area[oy:oy + s, ox:ox + s].reshape(-1, 3) for ox in (0, 2, 4, 6) for oy in (0, 3, 9)])
    bank = ref._icon_bank(ref.AGENTS, s)
    prepared = ref.windows(wins, np.ones(wins.shape[:2]))
    want, _ = ref.ncc_many(None, None, bank, prepared)
    got, _ = scc_native.ncc_many(None, None, bank, prepared)
    same(got, want)
    got, _ = scc_native.ncc_many(None, None, bank, scc_native.windows(wins, np.ones(wins.shape[:2])))
    same(got, want)
    got, _ = scc_native.ncc_many(wins, np.ones(wins.shape[:2]), bank)
    same(got, want)


def test_identify_agent_same_rankings():
    for kind, crop in crops():
        sizes = (40, 42) if kind == "top" else (32, 34, 36)
        want = ref._identify_agent(np.asarray(crop), sizes, 3, ref.AGENTS, kind)
        got = ref._identify_agent(np.asarray(crop), sizes, 3, ref.AGENTS, kind, ncc=scc_native.ncc_many)
        assert got == want


def test_identify_agent_reads_the_fixture():
    tab = frame("tab_scoreboard.png")
    import json
    truth = json.load(open(os.path.join(FIX, "tab_scoreboard.json")))
    for p in truth["players"]:
        crop = ref.top_portrait(tab, p["team"], p["slot"])
        best = ref._identify_agent(np.asarray(crop), (40, 42), 3, ref.AGENTS, "top", ncc=scc_native.ncc_many)
        assert best[0][1] == p["agent"], (p, best[:3])


def test_bgrx_to_rgb_is_pil():
    rng = np.random.RandomState(3)
    w, h = 37, 11
    data = rng.randint(0, 256, (h, w, 4)).astype(np.uint8).tobytes()
    want = np.asarray(Image.frombuffer("RGBX", (w, h), data, "raw", "BGRX", 0, 1).convert("RGB"))
    assert np.array_equal(scc_native.bgrx_to_rgb(data, w, h), want)
    assert np.array_equal(scc_native.bgrx_to_rgb(data, w, h, box=(5, 2, 10, 4)), want[2:6, 5:15])
    off = scc_native.bgrx_to_rgb(data, w, h, box=(30, 8, 10, 6))
    assert off.shape == (6, 10, 3) and np.array_equal(off[:3, :7], want[8:, 30:]) and not off[3:].any()


def test_bad_shapes_raise_value_error():
    bank = ref.templates(np.ones((1, 20, 3)), np.ones((1, 20)))
    with pytest.raises(ValueError):
        scc_native.ncc_many(np.ones((2, 21, 3)), np.ones((2, 21)), bank)
    with pytest.raises(ValueError):
        scc_native.ncc_patches(np.ones((10, 10, 3), np.uint8), [(0, 0)], (4, 4), bank)


@pytest.mark.skipif(sys.platform == "win32", reason="checks the non-Windows stubs")
def test_windows_only_functions_say_so():
    for call in (lambda: scc_native.grab_box(0, 0, 10, 10), lambda: scc_native.grab_window(1, [(0, 0, 1, 1)]),
                 lambda: scc_native.grab_window_full(1), lambda: scc_native.print_window(1),
                 lambda: scc_native.ocr_words(np.zeros((10, 10, 3), np.uint8))):
        with pytest.raises(RuntimeError, match="Windows only"):
            call()
    assert scc_native.ocr_available() is False
    caps = scc_native.capabilities()
    assert caps["matching"] is True and caps["wgc"] is False
