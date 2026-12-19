#!/usr/bin/env python3
"""HUD Builder's design import, Python vs Rust, on real files:

    python3 tools/builder_import_parity.py FILE...   (.psd/.psb/.fig/.sccgfx/.zip)

Runs hudbuilder.designimport.import_design (the Python, /home/user/pyenv/bin/python)
and the Rust one (cargo build -p scc-hudbuilder --example design_import first),
each into a new HUD, and compares the layers (ids aside), the variables, the
notes and the pictures saved (decoded pixels; SVG text as is).
"""
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PY_APP = "/home/user/sccbroadcastengine"
PYTHON = "/home/user/pyenv/bin/python"
RUST = os.environ.get("DESIGN_IMPORT_BIN") or os.path.join(HERE, "target", "debug", "examples", "design_import")

PY = r'''
import json, os, sys
sys.path.insert(0, os.path.join(sys.argv[1], "apps", "hudbuilder"))
from hudbuilder.store import Store
from hudbuilder import designimport
d, path = sys.argv[2], sys.argv[3]
s = Store(d)
h = s.create("Import", "other", {"layers": [], "vars": []})
try:
    r = designimport.import_design(s, h["id"], os.path.basename(path), open(path, "rb").read())
    out = {"hud": h["id"], "result": r, "assets": s.assets(h["id"])}
except Exception as e:
    out = {"hud": h["id"], "error": str(e)}
json.dump(out, open(os.path.join(d, "result.json"), "w"), indent=1)
'''

IDS = {"id", "group"}


def strip(v):
    if isinstance(v, dict):
        return {k: strip(x) for k, x in v.items() if k not in IDS}
    if isinstance(v, list):
        return [strip(x) for x in v]
    return v


def diff(a, b, path="", out=None):
    out = [] if out is None else out
    if len(out) > 25:
        return out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in list(a) + [k for k in b if k not in a]:
            if k not in b:
                out.append(f"{path}.{k}: only in Python")
            elif k not in a:
                out.append(f"{path}.{k}: only in Rust")
            else:
                diff(a[k], b[k], f"{path}.{k}", out)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append(f"{path}: {len(a)} vs {len(b)} items")
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, f"{path}.{i}", out)
    elif a != b and not (isinstance(a, (int, float)) and isinstance(b, (int, float)) and abs(a - b) < 1e-6):
        out.append(f"{path}: Python {json.dumps(a)[:150]} != Rust {json.dumps(b)[:150]}")
    return out


def pixels(path):
    from PIL import Image
    with Image.open(path) as im:
        return im.mode, im.size, im.tobytes()


def main():
    bad = 0
    for f in sys.argv[1:]:
        pd, rd = tempfile.mkdtemp(prefix="bip-py-"), tempfile.mkdtemp(prefix="bip-rs-")
        subprocess.run([PYTHON, "-c", PY, PY_APP, pd, f], check=True, capture_output=True)
        r = subprocess.run([RUST, rd, f], capture_output=True, text=True, env=dict(os.environ, SCCBE_RESOURCES=PY_APP))
        took = r.stderr.strip().splitlines()[-1:] if r.stderr else []
        a = json.load(open(os.path.join(pd, "result.json")))
        b = json.load(open(os.path.join(rd, "result.json")))
        problems = diff(strip({k: v for k, v in a.items() if k != "hud"}), strip({k: v for k, v in b.items() if k != "hud"}))
        for rel in a.get("assets") or []:
            if rel not in (b.get("assets") or []):
                continue
            pa = os.path.join(pd, a["hud"], rel)
            pb = os.path.join(rd, b["hud"], rel)
            if rel.lower().endswith((".png", ".jpg", ".jpeg", ".webp", ".gif")):
                try:
                    same = pixels(pa) == pixels(pb)
                except Exception:   # (not a picture Pillow reads: the bytes as they are)
                    same = open(pa, "rb").read() == open(pb, "rb").read()
                if not same:
                    problems.append(f"picture {rel}: differs")
            elif open(pa, "rb").read() != open(pb, "rb").read():
                problems.append(f"file {rel}: differs")
        print(f"{'OK  ' if not problems else 'DIFF'} {os.path.basename(f)} ({len((a.get('result') or {}).get('layers') or [])} layers, rust {' '.join(took)})")
        for p in problems:
            print("     " + p)
        bad += bool(problems)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
