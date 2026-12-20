"""Renders the label words the reader puts round the screen's numbers for the
text recognition (reader._label: Inter.ttf through FreeType, by Pillow) into
assets/labels/<text>-<height>.png, so the Rust reader hands the recognition
exactly the Python reader's pictures without a font renderer of its own.
Run again if reader._label or the words / heights change:
    /home/user/pyenv/bin/python tools/make_labels.py"""
import os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = "/home/user/sccbroadcastengine"
sys.path[:0] = [os.path.join(REPO, "apps", "valhud"), REPO]
from valhud import reader  # noqa: E402
LABELS = {80: ["home", "away", "end"],
          68: ["kills", "deaths", "assists", "creds", "end", "ult", "of", "points", "needs", "charge", "slash", "done"],
          96: ["kills", "deaths", "assists", "first", "end"],
          34: ["time"]}
out = os.path.join(HERE, "..", "assets", "labels")
os.makedirs(out, exist_ok=True)
for h, words in LABELS.items():
    for w in words:
        reader._label(w, h).save(os.path.join(out, f"{w}-{h}.png"), optimize=True)
print("ok")
