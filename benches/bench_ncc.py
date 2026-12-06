"""Micro-benchmark: numpy reader.ncc_many vs scc_native on fixture crops.

    python benches/bench_ncc.py [--agents 30] [--repeat 200]

For each case it reports the median time per call and the longest another
Python thread had to wait to run while the calls went on (the "stall": how
long the GIL was held at a stretch, what stops the engine's HTTP servers).
The bank is the fixture agents' icons, tiled up to --agents templates (the
game has ~30 agents; the fixtures hold 12).
"""

import argparse
import os
import statistics
import sys
import threading
import time

import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "tests"))
import reference as ref  # noqa: E402

import scc_native  # noqa: E402


class StallProbe:
    """A thread that notes the longest gap between its own turns."""

    def __init__(self):
        self.worst = 0.0
        self._stop = False
        self._t = threading.Thread(target=self._run, daemon=True)

    def _run(self):
        last = time.perf_counter()
        while not self._stop:
            time.sleep(0.0005)
            now = time.perf_counter()
            self.worst = max(self.worst, now - last)
            last = now

    def __enter__(self):
        self._t.start()
        time.sleep(0.01)
        self.worst = 0.0
        return self

    def __exit__(self, *exc):
        self._stop = True
        self._t.join()


def timed(fn, repeat):
    fn()  # warm up (caches, thread pool)
    times = []
    with StallProbe() as probe:
        for _ in range(repeat):
            t = time.perf_counter()
            fn()
            times.append(time.perf_counter() - t)
    return statistics.median(times) * 1000, probe.worst * 1000


def tiled_bank(s, count):
    rgb, mask = zip(*(ref._agent_icon(a, s) for a in ref.AGENTS))
    reps = -(-count // len(rgb))
    rgb = np.stack([r.reshape(-1, 3) for r in rgb] * reps)[:count]
    mask = np.stack([m.reshape(-1) for m in mask] * reps)[:count]
    return ref.templates(rgb, mask)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--agents", type=int, default=30)
    ap.add_argument("--repeat", type=int, default=200)
    args = ap.parse_args()
    tab = ref.Frame(Image.open(os.path.join(ref.FIXTURES, "tab_scoreboard.png")).convert("RGB"))
    top = np.asarray(ref.top_portrait(tab, "left", 1))
    row = np.asarray(ref.row_cell(tab, "right", 2, "portrait"))
    slide = np.lib.stride_tricks.sliding_window_view

    def icon_case(crop, s, slack=3):
        c = crop.astype(np.float64)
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

    print(f"scc_native {scc_native.version()}, numpy {np.__version__}, {args.agents} templates, "
          f"{os.cpu_count()} CPUs, median of {args.repeat}")
    print(f"{'case':44} {'numpy ms':>9} {'stall':>7} {'native ms':>10} {'stall':>7} {'patches ms':>11} {'stall':>7}")
    for name, crop, s in (("top-bar portrait 46x46, icon 40 (49 windows)", top, 40),
                          ("top-bar portrait 46x46, icon 42 (49 windows)", top, 42),
                          ("scoreboard portrait 34x34, icon 36", row, 36)):
        bank = tiled_bank(s, args.agents)
        v, inside, origins = icon_case(crop, s)
        a = timed(lambda: ref.ncc_many(v, inside, bank), args.repeat)
        b = timed(lambda: scc_native.ncc_many(v, inside, bank), args.repeat)
        c = timed(lambda: scc_native.ncc_patches(crop, origins, (s, s), bank), args.repeat)
        print(f"{name:44} {a[0]:9.3f} {a[1]:7.2f} {b[0]:10.3f} {b[1]:7.2f} {c[0]:11.3f} {c[1]:7.2f}")

    # A whole read's worth of portraits, the way reader._identify_agent does
    # them (pad, slide, windows(), ncc_many, filter): 10 top-bar portraits at
    # 2 icon sizes and 10 scoreboard portraits at 3, against --agents agents.
    agents = (ref.AGENTS * -(-args.agents // len(ref.AGENTS)))[:args.agents]
    for s in (40, 42, 32, 34, 36):
        ref._icon_banks[(tuple(agents), s)] = tiled_bank(s, args.agents)
    work = [(top, (40, 42))] * 10 + [(row, (32, 34, 36))] * 10

    def identify_native(crop, sizes, slack=3):
        H, W = crop.shape[:2]
        best = np.full(len(agents), -1.0)
        origins = [(dy, dx) for dy in range(-slack, slack + 1) for dx in range(-slack, slack + 1)]
        for s in sizes:
            span = [min(H, d + s) - max(0, d) for d in range(-slack, slack + 1)]
            spanx = [min(W, d + s) - max(0, d) for d in range(-slack, slack + 1)]
            wide = np.array([[sy >= 10 and sx >= 10 for sx in spanx] for sy in span]).reshape(-1)
            score, count = scc_native.ncc_patches(crop, origins, (s, s), ref._icon_bank(agents, s))
            score = np.where(wide[None, :] & (count >= 120), score, -np.inf)
            best = np.maximum(best, score.max(axis=1))
        return best

    def read_numpy():
        for crop, sizes in work:
            ref._identify_agent(crop, sizes, 3, agents, None)

    def read_numpy_with_native_ncc():
        for crop, sizes in work:
            ref._identify_agent(crop, sizes, 3, agents, None, ncc=scc_native.ncc_many)

    def read_native():
        for crop, sizes in work:
            identify_native(crop, sizes)

    n = max(5, args.repeat // 10)
    print()
    print(f"one read's portraits (20 portraits, 50 matches) via _identify_agent, median of {n}:")
    for name, fn in (("numpy (reader today)", read_numpy),
                     ("reader + scc_native.ncc_many swapped in", read_numpy_with_native_ncc),
                     ("scc_native.ncc_patches (no numpy windows)", read_native)):
        ms, stall = timed(fn, n)
        print(f"  {name:44} {ms:8.2f} ms   longest stall of another thread {stall:6.2f} ms")


if __name__ == "__main__":
    main()
