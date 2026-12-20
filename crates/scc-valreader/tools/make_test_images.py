"""Makes the pictures the ported tests need that the Python tests draw with
Pillow's text rendering (no font renderer on the Rust side that draws
exactly as Pillow does): written to tests/data/, committed, and only made
again when a test needs a new one.

    /home/user/pyenv/bin/python tools/make_test_images.py

Each picture is drawn exactly as the Python test draws it (the helper's
code copied from the test named)."""
import os
import sys

from PIL import Image, ImageDraw, ImageFont

REPO = "/home/user/sccbroadcastengine"
WEB_DIR = os.path.join(REPO, "apps", "valhud", "web")
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "data")


def glyph_cell(text, size=34, w=60, h=44, shift=0):
    """test_glyphbank.py's cell(): white digits on the game's dark bar."""
    font = ImageFont.truetype(os.path.join(WEB_DIR, "fonts", "Inter.ttf"), size)
    img = Image.new("RGB", (w, h), (18, 22, 30))
    ImageDraw.Draw(img).text((w // 2 + shift, h // 2), text, fill=(240, 240, 240), font=font, anchor="mm")
    return img


def glyph_cells():
    want = [(str(n), 34, 0) for n in range(10)]
    want += [(str(n), 34, 2) for n in (0, 1, 7, 10, 12, 13, 21)]
    want += [("12", 34, 0), ("8", 30, 0), ("19", 34, 0), ("13", 34, 0)]
    for text, size, shift in want:
        yield f"glyph/cell-{text}-{size}-{shift}.png", glyph_cell(text, size=size, shift=shift)


MAKERS = [glyph_cells]


def main():
    n = 0
    for make in MAKERS:
        for name, img in make():
            path = os.path.join(OUT, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            img.save(path)
            n += 1
    print(f"{n} pictures in {os.path.normpath(OUT)}")


if __name__ == "__main__":
    main(*sys.argv[1:])
