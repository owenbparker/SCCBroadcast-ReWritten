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
    """A plain Win32 window (ctypes; no tkinter): client 320x200, left half
    red, right half blue, painted on WM_PAINT."""

    W, H = 320, 200
    CLASS = "SccNativeCaptureTest"

    def __enter__(self):
        from ctypes import wintypes as wt
        self.user32 = user32 = ctypes.windll.user32
        gdi32, kernel32 = ctypes.windll.gdi32, ctypes.windll.kernel32
        LRESULT = ctypes.c_ssize_t
        WNDPROC = ctypes.WINFUNCTYPE(LRESULT, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)

        class WNDCLASSW(ctypes.Structure):
            _fields_ = [("style", wt.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                        ("cbWndExtra", ctypes.c_int), ("hInstance", wt.HINSTANCE), ("hIcon", wt.HICON),
                        ("hCursor", wt.HANDLE), ("hbrBackground", wt.HBRUSH), ("lpszMenuName", wt.LPCWSTR),
                        ("lpszClassName", wt.LPCWSTR)]

        class PAINTSTRUCT(ctypes.Structure):
            _fields_ = [("hdc", wt.HDC), ("fErase", wt.BOOL), ("rcPaint", wt.RECT), ("fRestore", wt.BOOL),
                        ("fIncUpdate", wt.BOOL), ("rgbReserved", ctypes.c_byte * 32)]

        user32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
        user32.DefWindowProcW.restype = LRESULT
        user32.BeginPaint.argtypes = [wt.HWND, ctypes.POINTER(PAINTSTRUCT)]
        user32.BeginPaint.restype = wt.HDC
        user32.EndPaint.argtypes = [wt.HWND, ctypes.POINTER(PAINTSTRUCT)]
        user32.GetClientRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
        user32.FillRect.argtypes = [wt.HDC, ctypes.POINTER(wt.RECT), wt.HBRUSH]
        user32.CreateWindowExW.argtypes = [wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, ctypes.c_int, ctypes.c_int,
                                           ctypes.c_int, ctypes.c_int, wt.HWND, wt.HMENU, wt.HINSTANCE, wt.LPVOID]
        user32.CreateWindowExW.restype = wt.HWND
        user32.RegisterClassW.argtypes = [ctypes.POINTER(WNDCLASSW)]
        user32.AdjustWindowRectEx.argtypes = [ctypes.POINTER(wt.RECT), wt.DWORD, wt.BOOL, wt.DWORD]
        user32.SetWindowPos.argtypes = [wt.HWND, wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                                        wt.UINT]
        user32.InvalidateRect.argtypes = [wt.HWND, ctypes.c_void_p, wt.BOOL]
        user32.DestroyWindow.argtypes = [wt.HWND]
        user32.ShowWindow.argtypes = [wt.HWND, ctypes.c_int]
        user32.UpdateWindow.argtypes = [wt.HWND]
        user32.PeekMessageW.argtypes = [ctypes.POINTER(wt.MSG), wt.HWND, wt.UINT, wt.UINT, wt.UINT]
        user32.TranslateMessage.argtypes = [ctypes.POINTER(wt.MSG)]
        user32.DispatchMessageW.argtypes = [ctypes.POINTER(wt.MSG)]
        gdi32.CreateSolidBrush.argtypes = [wt.COLORREF]
        gdi32.CreateSolidBrush.restype = wt.HBRUSH
        gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
        kernel32.GetModuleHandleW.restype = wt.HMODULE

        def proc(hwnd, msg, wp, lp):
            if msg == 0x000F:   # WM_PAINT
                ps = PAINTSTRUCT()
                hdc = user32.BeginPaint(hwnd, ctypes.byref(ps))
                r = wt.RECT()
                user32.GetClientRect(hwnd, ctypes.byref(r))
                half = r.right // 2
                for colour, box in ((0x0000FF, wt.RECT(0, 0, half, r.bottom)),        # COLORREF is 0x00BBGGRR
                                    (0xFF0000, wt.RECT(half, 0, r.right, r.bottom))):
                    brush = gdi32.CreateSolidBrush(colour)
                    user32.FillRect(hdc, ctypes.byref(box), brush)
                    gdi32.DeleteObject(brush)
                user32.EndPaint(hwnd, ctypes.byref(ps))
                return 0
            if msg == 0x0014:   # WM_ERASEBKGND (all painted in WM_PAINT)
                return 1
            return user32.DefWindowProcW(hwnd, msg, wp, lp)

        self._proc = WNDPROC(proc)   # (kept alive while the window is)
        hinst = kernel32.GetModuleHandleW(None)
        wc = WNDCLASSW(style=3, lpfnWndProc=self._proc, hInstance=hinst, lpszClassName=self.CLASS)
        user32.RegisterClassW(ctypes.byref(wc))   # (fails harmlessly when already registered)
        self.style, self.exstyle = 0x10CF0000, 0x8    # WS_OVERLAPPEDWINDOW | WS_VISIBLE, WS_EX_TOPMOST
        w, h = self._outer(self.W, self.H)
        self.hwnd = user32.CreateWindowExW(self.exstyle, self.CLASS, "scc_native capture test", self.style,
                                           60, 60, w, h, None, None, hinst, None)
        if not self.hwnd:
            pytest.skip(f"can't open a window here (error {ctypes.GetLastError()})")
        user32.ShowWindow(self.hwnd, 5)
        user32.UpdateWindow(self.hwnd)
        self.pump(0.5)
        return self

    def _outer(self, cw, ch):
        from ctypes import wintypes as wt
        r = wt.RECT(0, 0, cw, ch)
        self.user32.AdjustWindowRectEx(ctypes.byref(r), self.style, False, self.exstyle)
        return r.right - r.left, r.bottom - r.top

    def resize(self, cw, ch):
        w, h = self._outer(cw, ch)
        self.user32.SetWindowPos(self.hwnd, None, 0, 0, w, h, 0x0002 | 0x0004)   # SWP_NOMOVE | SWP_NOZORDER
        self.user32.InvalidateRect(self.hwnd, None, True)
        self.pump(0.5)

    def pump(self, seconds):
        from ctypes import wintypes as wt
        end = time.time() + seconds
        msg = wt.MSG()
        while True:
            while self.user32.PeekMessageW(ctypes.byref(msg), None, 0, 0, 1):   # PM_REMOVE
                self.user32.TranslateMessage(ctypes.byref(msg))
                self.user32.DispatchMessageW(ctypes.byref(msg))
            if time.time() >= end:
                break
            time.sleep(0.005)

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
            self.pump(0.005)
        t.join()
        if "err" in box:
            raise box["err"]
        return box["out"]

    def __exit__(self, *exc):
        self.user32.DestroyWindow(self.hwnd)
        self.pump(0.1)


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
        w.resize(w.W + 80, w.H + 40)
        full = w.run(lambda: scc_native.grab_window_full(w.hwnd))
        assert full.shape == (w.H + 40, w.W + 80, 3)
        assert scc_native.release_window(w.hwnd) is True
        hwnd = w.hwnd
    with pytest.raises(scc_native.WindowUnavailable):
        scc_native.grab_window(hwnd, [(0, 0, 10, 10)])


def test_wgc_bad_window_is_window_unavailable():
    with pytest.raises(scc_native.WindowUnavailable):
        scc_native.grab_window(0x7FFFFFF0, [(0, 0, 10, 10)])


def test_native_calls_leave_the_thread_free_for_single_threaded_com():
    """After OCR and a screen copy on a thread, Python code there can still
    make it single-threaded (comtypes, which dxcam imports, does on import:
    it failed with "Cannot change thread mode" when the OCR had put the
    thread in the multithreaded apartment)."""
    out = {}

    def run():
        scc_native.ocr_words(np.asarray(text_image("kills 12")))
        try:
            scc_native.grab_box(0, 0, 64, 64)
        except RuntimeError:
            pass
        ole32 = ctypes.windll.ole32
        ole32.CoInitializeEx.restype = ctypes.c_long
        out["hr"] = ole32.CoInitializeEx(None, 0x2)   # COINIT_APARTMENTTHREADED
        if out["hr"] in (0, 1):
            ole32.CoUninitialize()

    t = threading.Thread(target=run)
    t.start()
    t.join()
    assert out["hr"] in (0, 1), hex(out["hr"] & 0xFFFFFFFF)   # not RPC_E_CHANGED_MODE (0x80010106)


def test_process_exits_cleanly_after_ocr_and_capture():
    """A program that read text (on its main thread and another) and copied
    the screen ends with exit code 0, every time (a WinRT engine released
    while the process was ending crashed it with 0xC0000409)."""
    import subprocess
    code = ("import threading, numpy as np, scc_native\n"
            "img = np.full((40, 200), 255, np.uint8); img[10:30, 20:60] = 0\n"
            "scc_native.ocr_words(img); scc_native.capabilities()\n"
            "t = threading.Thread(target=lambda: scc_native.ocr_words(img)); t.start(); t.join()\n"
            "try:\n    scc_native.grab_box(0, 0, 32, 32)\nexcept RuntimeError:\n    pass\n")
    for _ in range(15):
        r = subprocess.run([sys.executable, "-c", code], capture_output=True, timeout=60)
        assert r.returncode == 0, (hex(r.returncode & 0xFFFFFFFF), r.stderr.decode(errors="replace")[-500:])
