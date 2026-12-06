# Plugging `scc_native` into the Python app

Line numbers refer to SCCBroadcastEngine at commit `059109d`
(`apps/valhud/valhud/reader.py` unless said otherwise). Each change keeps
the current Python code as the fallback, so the app behaves as before when
the wheel isn't installed, when `SCC_NATIVE=0` is set, or off Windows.

## 0. Add the shim

Copy `python/scc_native_shim.py` to `scc_shared/native.py`. Route its
one-line "which path" messages into the app log once at start-up (e.g. in
`valhud/app.py` after the log is set up):

```python
from scc_shared import native
native.set_logger(lambda msg: log(f"Native: {msg}"))
```

`native.paths()` gives `{function: "native" | "python: why"}` for the
status/diagnostics page; `native.capabilities()` the module's own report.

## 1. Matching (pure CPU, every OS)

### `ncc_many(win, inside, bank, prepared=None)` (line ~181)

Rename the numpy body to `_ncc_many_numpy` and make `ncc_many` call the
shim. Signature, arguments and results are identical (`bank` and
`prepared` are the same tuples `templates()` / `windows()` return; float32
windows, as `spectated_agent` passes, are fine):

```python
def ncc_many(win, inside, bank, prepared=None):
    from scc_shared import native
    return native.ncc_many(win, inside, bank, prepared, fallback=_ncc_many_numpy)


def _ncc_many_numpy(win, inside, bank, prepared=None):
    ...  # the current body, unchanged
```

This covers every caller with no further change: `_identify_agent`,
`spectated_agent` (line ~1414) and `killfeed._icon_agent`
(`killfeed.py` line ~125, which imports `ncc_many` and `windows` from
reader).

### `windows(win, inside)` (line ~169) (optional)

`killfeed._icon_agent` builds `prepared = windows(wins, ...)` once per icon
size; the native version gives the same tuple without the GIL:

```python
def windows(win, inside):
    from scc_shared import native
    return native.windows(win, inside, fallback=_windows_numpy)
```

`templates()` needn't change: banks are built once and cached.

### `_identify_agent(crop, sizes, slack, agents, kind)` (line ~277)

The biggest single cost of a read (portraits on the top bar and the
scoreboard, ~50 matches a read). Today each size pads the crop, builds the
windows with `sliding_window_view(...).reshape(...)` (a multi-MB copy with
the GIL held) and runs `ncc_many`. With `ncc_patches` the windows are cut
natively from the crop; the scores and counts are identical (see
`tests/test_parity.py::test_icon_windows_on_real_crops`):

```python
def _identify_agent(crop, sizes, slack, agents, kind):
    from scc_shared import native
    np = _np()
    c = np.asarray(crop)
    if c.ndim == 3:
        c = c[..., :3]
    H, W = c.shape[:2]
    best = np.full(len(agents), -1.0)
    for (h, w), (bank, owner) in _refs_banks(agents, kind).items():
        if H < h or W < w:
            continue
        origins = [(y, x) for y in range(H - h + 1) for x in range(W - w + 1)]
        score, _ = native.ncc_patches(c, origins, (h, w), bank, fallback=_patches_numpy)
        np.maximum.at(best, owner, score.max(axis=1))
    offsets = [(dy, dx) for dy in range(-slack, slack + 1) for dx in range(-slack, slack + 1)]
    for s in sizes:
        span = [min(H, d + s) - max(0, d) for d in range(-slack, slack + 1)]
        spanx = [min(W, d + s) - max(0, d) for d in range(-slack, slack + 1)]
        wide = np.array([[sy >= 10 and sx >= 10 for sx in spanx] for sy in span]).reshape(-1)
        score, count = native.ncc_patches(c, offsets, (s, s), _icon_bank(agents, s), fallback=_patches_numpy)
        score = np.where(wide[None, :] & (count >= 120), score, -np.inf)
        best = np.maximum(best, score.max(axis=1))
    out = [(round(float(b), 3), agent) for b, agent in zip(best, agents)]
    out.sort(reverse=True)
    return out


def _patches_numpy(image, origins, size, bank):
    """ncc_many of (h, w) windows of image at origins [(y, x)] (hanging off
    it allowed: those pixels don't count)."""
    np = _np()
    h, w = size
    c = np.asarray(image, dtype=np.float64)
    if c.ndim == 2:
        c = np.repeat(c[..., None], 3, axis=2)
    c = c[..., :3]
    H, W = c.shape[:2]
    pad = max([h, w] + [abs(v) for o in origins for v in o])
    padded = np.zeros((H + 2 * pad, W + 2 * pad, 3))
    padded[pad:pad + H, pad:pad + W] = c
    on = np.zeros(padded.shape[:2])
    on[pad:pad + H, pad:pad + W] = 1
    win = np.stack([padded[pad + y:pad + y + h, pad + x:pad + x + w].reshape(-1, 3) for y, x in origins])
    inside = np.stack([on[pad + y:pad + y + h, pad + x:pad + x + w].reshape(-1) for y, x in origins])
    return _ncc_many_numpy(win, inside, bank)
```

(`identify_agent`'s cache in front of it stays as it is.)

### Not worth moving

`health_bar`, `carries_spike`, `spike_planted`, `_tint`, `_bright`, the
clock / timeout / weapon silhouettes: each looks at a few hundred to a few
thousand pixels (microseconds); a native call wouldn't change a read's
time or GIL hold. Their cost is in `Frame.crop` (PIL crop + resize), which
goes away when the frame comes as regions (section 2).

## 2. Capture (Windows)

All capture runs inside `dpi.real_pixels()` today; the native calls also
set the calling thread per-monitor DPI aware for their duration, so
coordinates are real pixels either way.

### `_gdi_grab(box)` (line ~1842)

```python
def _gdi_grab(box):
    from scc_shared import native
    return native.grab_box(box, fallback=_gdi_grab_ctypes)   # PIL RGB image, or None from the fallback
```

Same pixels (BitBlt SRCCOPY of just the box, BGRX to RGB), with the GIL
released for the copy and the conversion (the ~6 ms per 1080p copy +
convert in Python).

### `_print_window(hwnd, width, height)` (line ~1992)

```python
def _print_window(hwnd, width, height):
    from scc_shared import native
    return native.print_window(hwnd, fallback=_print_window_ctypes, fallback_args=(width, height))
```

Returns `None` when the picture is black, like the Python one.

### `_capture(top)` (line ~1754): Windows Graphics Capture

WGC replaces the "is VALORANT uncovered? BitBlt : PrintWindow" dance: it
gets the window's own picture even while covered, from the GPU, and copies
only the requested regions. In the window branch, after the minimised /
too-small checks and `rows = ...`, try it first and keep the current code
as what happens when it gives nothing:

```python
    from scc_shared import native
    got = native.grab_window(hwnd, [(0, 0, width, rows)], fallback=lambda _h, _r: None)
    if got is not None:
        (image,), _size = got
        if not _is_black(image):
            CAPTURE["method"] = "window capture"
            image.info["full_height"] = height
            return image, None
    ... current code (uncovered -> _grab_box, else _print_window), unchanged ...
```

The shim stops trying WGC for good after a `WgcUnavailable` (old Windows,
no Direct3D) and logs it once; a one-off failure (`WindowUnavailable`: the
window closed or was minimised between the checks, or no first frame in
time) falls back for that read only.

The real gain comes when the reader asks for regions instead of a frame:
`grab_window(hwnd, [(x, y, w, h), ...])` with the top bar, the scoreboard
block, the kill feed, ... (scaled from 1080p with `Frame.x/Frame.y`) copies
only those off the GPU: a few hundred KB a read instead of 8 MB. Each
region comes back as its own RGB array, in order, plus the client size.

Notes:
- the first `grab_window` of a window starts its capture and waits up to
  `timeout_ms` (default 1000) for the first frame; later calls return the
  newest frame at once (WGC only sends frames when the picture changes, so
  a still game gives the last frame, which is its current picture);
- call `native.release_window(hwnd)` when the reader stops or the picked
  window changes (sessions are also dropped when the window closes);
- the yellow capture border is turned off where Windows allows it (Windows
  11); on Windows 10 it shows around the game while captured;
- `WindowUnavailable` = closed / minimised / no size (the same reasons
  `_capture` reports today); `WgcUnavailable` = this PC can't (fall back
  for good).

### `_grab_box(box, uncovered)` (line ~1802)

Unchanged apart from `_gdi_grab` above; `_dxgi_grab` (dxcam) stays the
black-screen fallback (native DXGI duplication isn't implemented).

### `scc_shared/screengrab.py` (Overwatch HUD)

`_print_window(hwnd)` -> `native.print_window(hwnd, fallback=_print_window_ctypes)`;
the screen/window `ImageGrab.grab(box, all_screens=True)` calls ->
`native.grab_box(box, fallback=lambda b: ImageGrab.grab(b, all_screens=True))`.

### `apps/codhud/codhud/capture.py`, `apps/r6hud/r6hud/capture.py`

Same two swaps: `print_window(hwnd)` (lines ~109 / ~94) and
`grab_window_on_screen(hwnd)` / the screen branch of `_grab` (the
`ImageGrab.grab(...)` calls, lines ~157, ~214 / ~142, ~198). Both readers
then scale to 1080p (`to_reference`); with WGC they can ask for just their
regions too.

## 3. OCR (Windows)

### `WindowsOcr` (line ~953)

Keep the class, its memo (`words()`) and the winrt path as the fallback.
In `__init__`, don't require the winrt packages when the native OCR works:

```python
class WindowsOcr:
    def __init__(self):
        from scc_shared import native
        self._memo, self._memo_lock = {}, threading.Lock()
        self._local = threading.local()
        self.engine = None
        if native.ocr_available():
            return                     # native: no winrt engine needed
        ...  # the current winrt engine set-up (raises if none)

    def _words(self, image):
        from scc_shared import native
        return native.ocr_words(image, fallback=self._words_winrt)

    def _words_winrt(self, image):
        if self.engine is None:
            raise RuntimeError("Windows text recognition isn't available")
        ...  # the current _words body
```

`native.ocr_words` accepts the PIL images the reader passes ("L" from
`ink()`, "RGB") and returns the same `[(text, x_centre, y_centre)]`
(word centres from the bounding rects, same floats). The recognition runs
with the GIL released and needs no asyncio event loop; each thread gets its
own engine.

## 4. Building and shipping

- CI (`windows-latest`): check out this repo at a pinned SHA and
  `maturin build --release` (see README "Building it in the SCCBE Windows
  CI"), `pip install` the wheel before running the app's tests and
  PyInstaller.
- PyInstaller collects `scc_native.pyd` from site-packages automatically
  (it's imported, lazily, by `scc_shared/native.py`; add
  `hiddenimports=["scc_native"]` to the spec since the import is inside a
  function's `try`).
- Turning it off on a PC: `SCC_NATIVE=0` in the environment.
