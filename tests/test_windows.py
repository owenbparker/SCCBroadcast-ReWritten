"""Windows smoke tests: OCR, GDI screen copy, PrintWindow and Windows Graphics
Capture of a real window. (Skipped off Windows; capture tests skip, saying
why, when the machine has no desktop to capture.)"""

import ctypes
import os
import sys
import threading
import time

import numpy as np
import pytest
from PIL import Image, ImageDraw, ImageFont

import scc_native

pytestmark = pytest.mark.skipif(sys.platform != "win32", reason="Windows only")


def text_image(text, size=48, pad=30):
    try:
        font = ImageFont.truetype("arial.ttf", size)
    except OSError:
        font = ImageFont.load_default(size=size)
    probe = ImageDraw.Draw(Image.new("RGB", (10, 10)))
    x0, y0, x1, y1 = probe.textbbox((0, 0), text, font=font)
    img = Image.new("RGB", (x1 - x0 + 2 * pad, y1 - y0 + 2 * pad), "white")
    ImageDraw.Draw(img).text((pad - x0, pad - y0), text, fill="black", font=font)
    return img


# --- OCR --------------------------------------------------------------------------

def test_ocr_available():
    assert scc_native.ocr_available(), scc_native.capabilities()
    caps = scc_native.capabilities()
    assert caps["ocr"] is True and caps["ocr_language"]


def test_ocr_reads_numbers():
    img = text_image("kills 12 deaths 3")
    words = scc_native.ocr_words(np.asarray(img))
    texts = [w[0] for w in words]
    assert "12" in texts and "3" in texts, words
    # centres in the picture, left to right
    xs = {t: x for t, x, _ in words}
    assert xs["12"] < xs["3"]
    for _, x, y in words:
        assert 0 <= x <= img.width and 0 <= y <= img.height


@pytest.mark.parametrize("mode", ["L", "RGBA"])
def test_ocr_other_modes(mode):
    img = text_image("deaths 7").convert(mode)
    texts = [w[0] for w in scc_native.ocr_words(np.asarray(img))]
    assert "7" in texts, texts


def test_ocr_from_many_threads_at_once():
    img = np.asarray(text_image("kills 12 deaths 3"))
    out, errors = [], []

    def run():
        try:
            for _ in range(3):
                out.append([w[0] for w in scc_native.ocr_words(img)])
        except Exception as e:  # pragma: no cover
            errors.append(e)

    threads = [threading.Thread(target=run) for _ in range(4)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert not errors and len(out) == 12 and all("12" in o for o in out), (errors, out)


def test_ocr_matches_winrt_reader():
    """The same words and centres as reader.WindowsOcr._words (the winrt
    packages), when those are installed."""
    try:
        from winrt.windows.globalization import Language
        from winrt.windows.graphics.imaging import BitmapPixelFormat, SoftwareBitmap
        from winrt.windows.media.ocr import OcrEngine
        from winrt.windows.storage.streams import DataWriter
    except ImportError:
        pytest.skip("winrt packages not installed")
    import asyncio
    img = text_image("kills 12 deaths 3")
    engine = OcrEngine.try_create_from_language(Language("en-US")) or OcrEngine.try_create_from_user_profile_languages()
    rgba = img.convert("RGBA")
    writer = DataWriter()
    writer.write_bytes(rgba.tobytes("raw", "BGRA"))
    bitmap = SoftwareBitmap.create_copy_from_buffer(writer.detach_buffer(), BitmapPixelFormat.BGRA8,
                                                    rgba.width, rgba.height)

    async def run():
        return await engine.recognize_async(bitmap)

    result = asyncio.new_event_loop().run_until_complete(run())
    want = [(w.text, w.bounding_rect.x + w.bounding_rect.width / 2, w.bounding_rect.y + w.bounding_rect.height / 2)
            for line in result.lines for w in line.words]
    assert scc_native.ocr_words(np.asarray(img)) == want


# --- capture ----------------------------------------------------------------------

def desktop_or_skip():
    user32 = ctypes.windll.user32
    if not user32.GetDesktopWindow() or user32.GetSystemMetrics(0) <= 0:
        pytest.skip("no desktop session on this machine")


def test_grab_box_shape():
    desktop_or_skip()
    a = scc_native.grab_box(0, 0, 64, 32)
    assert a.shape == (32, 64, 3) and a.dtype == np.uint8


def test_grab_box_matches_pil():
    desktop_or_skip()
    from PIL import ImageGrab
    box = (0, 0, 200, 100)
    want = np.asarray(ImageGrab.grab(box, all_screens=True).convert("RGB"))
    got = scc_native.grab_box(*box)
    # (the screen may change between the two copies: most pixels must agree)
    assert got.shape == want.shape
    assert (np.abs(got.astype(int) - want.astype(int)).max(axis=2) <= 2).mean() > 0.9


class ColourWindow:
    """A tkinter window: client 320x200, left half red, right half blue."""

    W, H = 320, 200

    def __enter__(self):
        import tkinter
        try:
            self.root = tkinter.Tk()
        except tkinter.TclError as e:
            pytest.skip(f"can't open a window here: {e}")
        self.root.title("scc_native capture test")
        self.root.geometry(f"{self.W}x{self.H}+60+60")
        self.root.attributes("-topmost", True)
        c = tkinter.Canvas(self.root, width=self.W, height=self.H, highlightthickness=0, bd=0)
        c.pack()
        c.create_rectangle(0, 0, self.W // 2, self.H, fill="#ff0000", width=0)
        c.create_rectangle(self.W // 2, 0, self.W, self.H, fill="#0000ff", width=0)
        self.pump(0.5)
        user32 = ctypes.windll.user32
        user32.GetParent.restype = ctypes.c_void_p
        self.hwnd = user32.GetParent(self.root.winfo_id()) or self.root.winfo_id()
        return self

    def pump(self, seconds):
        end = time.time() + seconds
        while time.time() < end:
            self.root.update()
            time.sleep(0.01)

    def run(self, fn, seconds=8.0):
        """fn() on another thread (the GIL is free while it waits), with this
        window's messages handled meanwhile."""
        box = {}

        def go():
            try:
                box["out"] = fn()
            except BaseException as e:
                box["err"] = e

        t = threading.Thread(target=go)
        t.start()
        end = time.time() + seconds
        while t.is_alive() and time.time() < end:
            self.root.update()
            time.sleep(0.005)
        t.join()
        if "err" in box:
            raise box["err"]
        return box["out"]

    def __exit__(self, *exc):
        try:
            self.root.destroy()
        except Exception:
            pass


def is_colour(a, rgb, tol=40):
    return (np.abs(a.reshape(-1, 3).astype(int) - np.array(rgb)).max(axis=1) <= tol).mean() > 0.95


def test_print_window_of_a_window():
    desktop_or_skip()
    with ColourWindow() as w:
        a = w.run(lambda: scc_native.print_window(w.hwnd))
        if a is None:
            pytest.skip("PrintWindow gave a black picture (no desktop composition here)")
        assert a.shape[:2] == (w.H, w.W)
        assert is_colour(a[20:180, 10:150], (255, 0, 0)) and is_colour(a[20:180, 170:310], (0, 0, 255))


def test_wgc_regions_of_a_window():
    desktop_or_skip()
    caps = scc_native.capabilities()
    if not caps["wgc"]:
        pytest.skip(f"Windows Graphics Capture isn't supported here: {caps}")
    with ColourWindow() as w:
        try:
            images, size = w.run(lambda: scc_native.grab_window(
                w.hwnd, [(10, 20, 100, 50), (200, 100, 60, 40), (300, 180, 50, 50)], 5000))
        except scc_native.WgcUnavailable as e:
            pytest.skip(f"Windows Graphics Capture unavailable on this runner: {e}")
        except RuntimeError as e:
            if "no picture from the window" in str(e):
                pytest.skip(f"no frame from Windows Graphics Capture (no desktop composition?): {e}")
            raise
        assert size == (w.W, w.H)
        red, blue, edge = images
        assert red.shape == (50, 100, 3) and blue.shape == (40, 60, 3) and edge.shape == (50, 50, 3)
        assert is_colour(red, (255, 0, 0)), red.reshape(-1, 3)[:5]
        assert is_colour(blue, (0, 0, 255)), blue.reshape(-1, 3)[:5]
        # hanging off the client area's bottom-right: blue inside, black off it
        assert is_colour(edge[:20, :20], (0, 0, 255)) and not edge[25:, 25:].any()

        full = w.run(lambda: scc_native.grab_window_full(w.hwnd))
        assert full.shape == (w.H, w.W, 3)
        assert is_colour(full[:, :w.W // 2 - 2], (255, 0, 0)) and is_colour(full[:, w.W // 2 + 2:], (0, 0, 255))

        # the window changes size: the frame pool is recreated
        w.root.geometry(f"{w.W + 80}x{w.H + 40}")
        w.pump(0.5)
        full = w.run(lambda: scc_native.grab_window_full(w.hwnd))
        assert full.shape == (w.H + 40, w.W + 80, 3)
        assert scc_native.release_window(w.hwnd) is True
        hwnd = w.hwnd
    with pytest.raises(scc_native.WindowUnavailable):
        scc_native.grab_window(hwnd, [(0, 0, 10, 10)])


def test_wgc_bad_window_is_window_unavailable():
    with pytest.raises(scc_native.WindowUnavailable):
        scc_native.grab_window(0x7FFFFFF0, [(0, 0, 10, 10)])
