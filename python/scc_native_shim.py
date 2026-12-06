"""The native (Rust) fast paths, with the Python ones behind them.

Copy this file into the app as scc_shared/native.py. Each function takes the
caller's own Python implementation as `fallback` and uses it whenever the
native module can't do the job:

  - scc_native isn't installed (ImportError), or SCC_NATIVE=0 is set;
  - the native call raises RuntimeError (not on Windows, Windows Graphics
    Capture or text recognition unavailable, a Windows call failed...).

Which path each function takes is logged once (and again if it changes), so
the log says whether the native module is in use. Results have the same
types as the Python functions they stand in for (PIL images for captures,
numpy arrays for matching, [(text, x, y)] for OCR).

    from scc_shared import native
    score, count = native.ncc_many(win, inside, bank, prepared, fallback=_ncc_many_numpy)
"""

import logging
import os
import threading

__all__ = ["native", "available", "capabilities", "set_logger", "ncc_many", "ncc_patches", "windows",
           "grab_box", "print_window", "grab_window", "grab_window_full", "release_window", "ocr_words",
           "ocr_available", "paths"]

_OFF = ("0", "false", "no", "off")


def _load():
    if os.environ.get("SCC_NATIVE", "1").strip().lower() in _OFF:
        return None, "turned off (SCC_NATIVE=0)"
    try:
        import scc_native
        return scc_native, ""
    except ImportError as e:
        return None, f"not installed ({e})"


native, _why_not = _load()

_lock = threading.Lock()
_paths = {}          # function -> "native" / "python: why" (as last logged)
_gone = {}           # function -> why native won't work for it in this process
_log = None


def set_logger(fn):
    """Send the "which path" messages to fn(message) (default: logging)."""
    global _log
    _log = fn


def _say(message):
    if _log is not None:
        try:
            _log(message)
            return
        except Exception:
            pass
    logging.getLogger("scc_native").info(message)


def _note(name, path):
    with _lock:
        if _paths.get(name) == path:
            return
        _paths[name] = path
    _say(f"{name}: " + ("native (scc_native " + native.version() + ")" if path == "native" else path))


def paths():
    """{function: "native" / "python: why"} for each function used so far."""
    with _lock:
        return dict(_paths)


def available():
    return native is not None


def capabilities():
    """scc_native.capabilities(), or {} without it."""
    if native is None:
        return {}
    try:
        return native.capabilities()
    except Exception:
        return {}


def _permanent(e):
    """A failure that will happen every time (so stop trying natively)."""
    text = str(e)
    return ("Windows only" in text or type(e).__name__ == "WgcUnavailable"
            or "isn't installed for any of your languages" in text)


def _run(name, call, fallback, *args):
    if native is None:
        _note(name, f"python: scc_native {_why_not}")
        return fallback(*args)
    gone = _gone.get(name)
    if gone:
        return fallback(*args)
    try:
        out = call()
    except (RuntimeError, ValueError, TypeError) as e:
        if _permanent(e):
            _gone[name] = repr(e)
            _note(name, f"python: native unavailable here ({e})")
        else:
            _note(name, f"python: native call failed ({e!r}), using Python for this call")
        return fallback(*args)
    _note(name, "native")
    return out


# --- matching ------------------------------------------------------------------

def ncc_many(win, inside, bank, prepared=None, fallback=None):
    """reader.ncc_many: ((A, O) scores, (A, O) pixels compared)."""
    return _run("ncc_many", lambda: native.ncc_many(win, inside, bank, prepared), fallback,
                win, inside, bank, prepared)


def windows(win, inside, fallback=None):
    """reader.windows (the `prepared` tuple for ncc_many)."""
    return _run("windows", lambda: native.windows(win, inside), fallback, win, inside)


def ncc_patches(image, origins, size, bank, fallback=None):
    """ncc_many of windows of `size` (h, w) cut from image at origins
    [(y, x), ...] (may hang off it: those pixels don't count). fallback is
    called with the same arguments."""
    return _run("ncc_patches", lambda: native.ncc_patches(image, origins, size, bank), fallback,
                image, origins, size, bank)


# --- capture ---------------------------------------------------------------------

def _image(array):
    from PIL import Image
    return Image.fromarray(array, "RGB")


def grab_box(box, fallback=None):
    """The screen area box = (left, top, right, bottom) in real pixels, as a
    PIL RGB image (reader._gdi_grab)."""
    left, top, right, bottom = (int(v) for v in box)
    return _run("grab_box", lambda: _image(native.grab_box(left, top, right, bottom)), fallback, box)


def print_window(hwnd, fallback=None, fallback_args=()):
    """The window's client area via PrintWindow (PIL image), or None when it
    came back black. fallback(hwnd, *fallback_args) (reader._print_window
    takes the width and height too)."""
    def call():
        a = native.print_window(int(hwnd))
        return None if a is None else _image(a)
    return _run("print_window", call, fallback, hwnd, *fallback_args)


def grab_window(hwnd, regions, fallback=None, timeout_ms=1000):
    """Regions [(x, y, w, h), ...] (client-area real pixels) of the window's
    newest frame via Windows Graphics Capture: ([PIL images], (width,
    height)). fallback(hwnd, regions) must return the same."""
    def call():
        arrays, size = native.grab_window(int(hwnd), [tuple(int(v) for v in r) for r in regions], timeout_ms)
        return [_image(a) for a in arrays], size
    return _run("grab_window", call, fallback, hwnd, regions)


def grab_window_full(hwnd, fallback=None, timeout_ms=1000):
    """The window's whole client area via Windows Graphics Capture (PIL)."""
    return _run("grab_window", lambda: _image(native.grab_window_full(int(hwnd), timeout_ms)), fallback, hwnd)


def release_window(hwnd):
    """Stop the native capture of a window (when it's no longer read)."""
    if native is not None:
        try:
            native.release_window(int(hwnd))
        except Exception:
            pass


# --- text ----------------------------------------------------------------------------

def _pixels(image):
    import numpy as np
    if getattr(image, "mode", None) is not None:
        if image.mode not in ("L", "RGB", "RGBA", "LA"):
            image = image.convert("RGB")
        return np.asarray(image)
    return np.asarray(image)


def ocr_words(image, fallback=None):
    """[(text, x_centre, y_centre), ...] for a PIL image or numpy array
    (reader.WindowsOcr._words)."""
    return _run("ocr_words", lambda: [tuple(w) for w in native.ocr_words(_pixels(image))], fallback, image)


def ocr_available():
    if native is None:
        return False
    try:
        return bool(native.ocr_available())
    except Exception:
        return False
