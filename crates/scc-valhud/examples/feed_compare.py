"""End-to-end check of the VALORANT HUD port: a recording's readings fed to
the Python app (valhud.app.HudApp.ingest) and to the Rust one
(examples/feed_recording.rs), the HUD compared after every reading (clock
values left out).

    cargo build -p scc-valhud --example feed_recording
    /home/user/pyenv/bin/python crates/scc-valhud/examples/feed_compare.py RECORDING [RECORDING ...]
"""
import json
import os
import re
import subprocess
import sys
import tempfile

PY_APP = os.environ.get("SCC_PY_APP", "/home/user/sccbroadcastengine")
HERE = os.path.dirname(os.path.abspath(__file__))
RUST = os.path.join(HERE, "..", "..", "..", "target", "debug", "examples", "feed_recording")
IGNORE = re.compile(r"(updated_at|timer|\.age$|_at$|\.time$)")
KEYS = ("left", "right", "maps", "current_map", "attack_first", "timeouts", "timeout_call", "tech_pause", "player_names")


def python_side(folder):
    sys.path[:0] = [os.path.join(PY_APP, "apps", "valhud"), PY_APP, os.path.join(PY_APP, "apps", "hudbuilder")]
    from valhud import replay
    from valhud.app import HudApp
    from valhud.config import Config
    tmp = tempfile.mkdtemp()
    cfg = Config(os.path.join(tmp, "config.json"))
    cfg.update({"output_dir": os.path.join(tmp, "out")})
    app = HudApp(cfg)
    app.riot.stop()
    out = []
    for _t, kind, data in replay.load_events(folder):
        if kind != "reading":
            continue
        try:
            reply = app.ingest(data)
        except Exception as e:   # (as the server would answer it)
            reply = {"error": str(e)}
        c = app.config.get()
        out.append({"reply": reply, "game": app.state, "fields": app.fields,
                    "config": {k: c.get(k) for k in KEYS}, "select": app.agent_select.view([])})
    app.stop()
    return [json.loads(json.dumps(x)) for x in out]


def flat(v, p=""):
    if isinstance(v, dict):
        for k, x in v.items():
            yield from flat(x, f"{p}.{k}" if p else k)
    elif isinstance(v, list):
        for i, x in enumerate(v):
            yield from flat(x, f"{p}.{i}")
    else:
        yield p, v


def same(a, b):
    return a == b and (type(a) is type(b) or isinstance(a, (int, float)) and isinstance(b, (int, float)))


def main():
    bad_total = 0
    for folder in sys.argv[1:]:
        py = python_side(folder)
        rs = [json.loads(line) for line in subprocess.run([RUST, folder], capture_output=True, text=True).stdout.splitlines()
              if line.startswith("{")]
        bad = 0
        for i, (x, y) in enumerate(zip(py, rs)):
            fx, fy = dict(flat(x)), dict(flat(y))
            diffs = [(k, fx.get(k, "<none>"), fy.get(k, "<none>")) for k in sorted(set(fx) | set(fy))
                     if not IGNORE.search(k) and not same(fx.get(k, "<none>"), fy.get(k, "<none>"))]
            if diffs:
                bad += 1
                if bad <= 3:
                    print(f"  reading {i}: {diffs[:10]}")
        if len(py) != len(rs):
            bad += 1
            print(f"  {len(py)} readings in Python, {len(rs)} in Rust")
        print(f"{folder}: {len(py)} readings, {'identical' if not bad else f'{bad} differ'}")
        bad_total += bad
    return 1 if bad_total else 0


if __name__ == "__main__":
    sys.exit(main())
