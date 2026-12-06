"""python/scc_native_shim.py: native when it can, the caller's Python
otherwise, and says which once."""

import os
import subprocess
import sys

import numpy as np
import pytest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "python"))
sys.path.insert(0, HERE)
import reference as ref  # noqa: E402
import scc_native_shim as shim  # noqa: E402


@pytest.fixture
def said():
    lines = []
    shim.set_logger(lines.append)
    yield lines
    shim.set_logger(None)


def test_ncc_many_goes_native(said):
    rng = np.random.RandomState(2)
    win, inside = rng.rand(4, 30, 3) * 255, np.ones((4, 30))
    bank = ref.templates(rng.rand(2, 30, 3) * 255, np.ones((2, 30)))
    called = []

    def py(*a):
        called.append(1)
        return ref.ncc_many(*a)

    got, _ = shim.ncc_many(win, inside, bank, None, fallback=py)
    shim.ncc_many(win, inside, bank, None, fallback=py)
    want, _ = ref.ncc_many(win, inside, bank)
    assert np.allclose(got, want, atol=1e-9) and not called
    assert shim.paths()["ncc_many"] == "native"
    assert sum("ncc_many: native" in line for line in said) <= 1


@pytest.mark.skipif(sys.platform == "win32", reason="checks the fallback off Windows")
def test_capture_and_ocr_fall_back_off_windows(said):
    assert shim.grab_box((0, 0, 4, 4), fallback=lambda box: ("python", box)) == ("python", (0, 0, 4, 4))
    assert shim.grab_box((0, 0, 4, 4), fallback=lambda box: "again") == "again"
    assert "Windows only" in shim.paths()["grab_box"]
    assert [line for line in said if line.startswith("grab_box")] == [said[0]]
    assert shim.ocr_words(np.zeros((8, 8), np.uint8), fallback=lambda img: ["py"]) == ["py"]
    assert shim.print_window(1, fallback=lambda h, w, ht: (h, w, ht), fallback_args=(2, 3)) == (1, 2, 3)
    assert shim.grab_window(5, [(0, 0, 1, 1)], fallback=lambda h, r: ([], (0, 0))) == ([], (0, 0))


def test_env_turns_it_off():
    code = ("import sys; sys.path.insert(0, %r); import scc_native_shim as s; "
            "print(s.available(), s.ncc_many(1, 2, 3, None, fallback=lambda *a: 'py'), s.paths())"
            % os.path.join(HERE, "..", "python"))
    out = subprocess.run([sys.executable, "-c", code], env=dict(os.environ, SCC_NATIVE="0"),
                         capture_output=True, text=True, check=True).stdout
    assert out.startswith("False py") and "SCC_NATIVE=0" in out
