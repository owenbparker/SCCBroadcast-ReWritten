#!/usr/bin/env python3
"""Golden round trip for the GFX Engine's data: a data folder made by the
Python engine through its HTTP API is opened and saved by the Rust engine,
then opened again by the Python engine. Every JSON file is compared field for
field (Python's files vs the files after Rust saved them), and the state the
three runs show (/api/state, /api/workspaces, /api/tournaments, /api/global,
/api/matches) must match.

Also: a workspace exported by one engine (.sccws) imported by the other, and
graphics shared by one (.sccgfx) imported by the other.

    python3 tools/gfx_golden.py [--keep] [--port 8792]
Exit code 0 when everything matched.
"""

import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PY_APP = "/home/user/sccbroadcastengine"
PYTHON = "/home/user/pyenv/bin/python"
RUST = os.path.join(HERE, "target", "debug", "SCCBroadcastEngine")
SVG = b'<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="red"/></svg>'


def _png(w=8, h=8):
    import struct
    import zlib
    raw = b"".join(b"\x00" + b"\xff\x00\x00" * w for _ in range(h))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


PNG = _png()
# (always different from one run to the next)
VOLATILE = {"now", "updated", "at", "age", "saved_at", "mtime", "modified", "opened", "created", "time",
            "sponsor_epoch", "version", "jobs", "update", "rev", "assets_rev", "started", "deleted"}
_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def free(port):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        s.bind(("127.0.0.1", port))
        return True
    except OSError:
        return False
    finally:
        s.close()


class App:
    def __init__(self, kind, data, port):
        self.port = port
        self.data = data
        settings = os.path.join(data, "gfxengine", "settings.json")
        os.makedirs(os.path.dirname(settings), exist_ok=True)
        s = {}
        if os.path.exists(settings):
            with open(settings, encoding="utf-8") as f:
                s = json.load(f)
        s["http_port"] = port
        with open(settings, "w", encoding="utf-8") as f:
            json.dump(s, f, indent=2)
        cmd = ([PYTHON, os.path.join(PY_APP, "SCCBroadcastEngine.py"), "--part", "engine"] if kind == "python"
               else [RUST, "--part", "engine"])
        env = dict(os.environ, SCCBE_DATA=data, PYTHONUNBUFFERED="1", SCC_NO_UPDATE_CHECK="1", SCCBE_RESOURCES=PY_APP)
        self.log = open(os.path.join(data, f"_{kind}.log"), "a")
        self.proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=self.log, stderr=self.log,
                                     cwd=PY_APP if kind == "python" else HERE, env=env)
        for _ in range(200):
            time.sleep(0.25)
            try:
                self.get("/api/hello")
                time.sleep(1.0)
                return
            except Exception:
                if self.proc.poll() is not None:
                    raise RuntimeError(f"{kind} didn't start")
        raise RuntimeError(f"{kind} didn't answer")

    def call(self, method, path, body=None, headers=None):
        data = None
        h = dict(headers or {})
        if isinstance(body, (dict, list)):
            data = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
        elif body is not None:
            data = body
        elif method == "POST":
            data = b""
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", data=data, method=method, headers=h)
        try:
            with _OPENER.open(req, timeout=60) as r:
                blob = r.read()
                status = r.status
        except urllib.error.HTTPError as e:
            blob, status = e.read(), e.code
        try:
            return status, json.loads(blob)
        except ValueError:
            return status, blob

    def get(self, path):
        return self.call("GET", path)[1]

    def post(self, path, body=None, headers=None, ok=(200,)):
        status, got = self.call("POST", path, body, headers)
        if status not in ok:
            raise RuntimeError(f"POST {path}: {status} {got}")
        return got

    def stop(self):
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(15)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(5)
        self.log.close()


def populate(app):
    """Everything a show's data has, made with the Python engine."""
    p = app.post
    p("/api/global", {"global": {
        "event": "Spring Finals", "stage": "Week 3", "best_of": 5, "footer_white": False,
        "left": {"name": "Alpha", "short": "ALP", "score": 2, "color": "#ff0000",
                 "players": [{"name": "Ann", "ign": "ann1", "role": "Captain"}, {"name": "Bob", "ign": "bob"}]},
        "right": {"name": "Bravo", "short": "BRV", "score": 1, "color": "#0000ff"},
        "caster": {"count": 2, "names": ["Cas One", "Cas Two"]},
        "sponsors": [{"name": "Acme", "logo": "https://x.test/acme.png", "white": False}],
        "custom_unknown_field": {"kept": [1, 2, {"x": None}]}}})
    p("/api/global/logo?side=left", SVG, {"X-Filename": "left.svg"})
    p("/api/global/logo?side=sponsor", SVG, {"X-Filename": "sponsor.svg"})
    p("/api/global/logo?side=tournament", SVG, {"X-Filename": "t.svg"})
    p("/api/timer", {"action": "set", "secs": "4:30", "down": True})
    p("/api/teams", {"teams": [
        {"name": "Alpha", "short": "ALP", "game": "Rocket League", "color": "#ff0000",
         "players": [{"name": "Ann", "ign": "ann1", "role": "Captain", "extra": "kept"}, {"name": "Bob"}], "notes": "x"},
        {"name": "Bravo", "short": "BRV", "game": "Rocket League"},
        {"name": "Charlie", "short": "CHA", "game": "VALORANT", "players": [{"name": "Cy", "ign": "cy#1"}]}]})
    p("/api/teams/logo?team=Alpha&game=Rocket%20League", SVG, {"X-Filename": "alpha.svg"})
    p("/api/teams/photo?player=Ann", SVG, {"X-Filename": "ann.svg"})
    p("/api/teams/import", b"name,short,game,color\nDelta,DEL,Overwatch,#00ff00\n")
    p("/api/tournaments/new", {"name": "Summer Cup", "copy": True})
    p("/api/tournaments/logo?id=summer-cup", SVG, {"X-Filename": "cup.svg"})
    p("/api/tournaments/logo?id=summer-cup&kind=wide", SVG, {"X-Filename": "cupwide.svg"})
    p("/api/results/import?mode=add", b"Date,Label,Team 1,Score 1,Score 2,Team 2\n2026-01-02,Week 1,Alpha,3,1,Bravo\n"
      b"2026-01-09,Week 2,Charlie,0,2,Alpha\n", {"X-Filename": "results.csv"})
    p("/api/tournaments/new", {"name": "Winter Cup"})
    p("/api/tournaments/rename", {"id": "winter-cup", "name": "Winter Cup 2"})
    p("/api/tournaments/open", {"id": "summer-cup"})
    p("/api/comp/new", {"comp": {"id": "cgolden01", "name": "Golden", "width": 1920, "height": 1080,
                                 "layers": [{"id": "l1", "type": "text", "text": "{{Global.event}}",
                                             "anim": {"in": {"type": "fade", "duration": 400}}, "zz": [1, 2]}],
                                 "unknown": {"deep": {"a": 1.5, "b": "é ✓"}}}})
    p("/api/comp/duplicate", {"id": "c586fbc50"})
    p("/api/comp/casters", {"id": "c586fbc50", "counts": [2, 4]})
    p("/api/comp/tlogo", {"id": "c2412b52d", "kind": "wide"})
    p("/api/comp/copyanims", {"id": "cgolden01", "from": "c586fbc50"})
    p("/api/comp/delete", {"id": "c360686a8"})
    p("/api/project", {"name": "Golden show", "stinger_anim_delay": 300})
    tr = app.get("/api/transitions")["transitions"]
    tr.append({"id": "tgold1", "name": "Mine", "type": "wipe", "duration": 450, "extra": "kept"})
    p("/api/transitions", {"transitions": tr, "default": "tgold1"})
    csv = os.path.join(app.data, "golden-sheet.csv")
    with open(csv, "w", encoding="utf-8") as f:
        f.write("Team,Score\nAlpha,3\nBravo,1\n")
    p("/api/sources", {"sources": [{"id": "sgold1", "name": "Sheet", "type": "file", "path": csv, "refresh": 2,
                                    "extra": 1}]})
    p("/api/upload?name=logo.svg", SVG)
    p("/api/upload?name=data.csv", b"a,b\n1,2\n")
    p("/api/cue", {"id": "c586fbc50"})
    p("/api/values", {"id": "c586fbc50", "values": {"name1": "Owen", "title1": "Caster ✓"}})
    p("/api/take", {})
    p("/api/program", {"id": "cbdbdc133", "on": True})
    p("/api/camera-looks", {"looks": [{"name": "Wide", "cams": {"1": "a", "2": "b"}}]})
    p("/api/settings", {"name": "Golden PC", "require_key": False})
    p("/api/hud-look", {"comp": "c2412b52d", "game": "rl"})
    p("/api/ingest", {"source": "EA FC HUD", "game": "EA SPORTS FC", "hud_id": "h1", "run": "r1", "protocol": 1,
                      "fields": {"home_team": "Alpha", "away_team": "Bravo", "home_score": 2, "away_score": 1}})
    p("/api/matches/save", {})
    # Brackets (double elimination, byes), groups, standings, the schedule.
    p("/api/global", {"global": {
        "tournament": {"top": {"size": 16, "format": "double", "short": True,
                               "teams": ["Alpha", "", "Bravo", "Charlie", "Delta", "", "Echo", "Foxtrot",
                                         "Golf", "", "Hotel", "India", "Juliet", "", "Kilo", "Lima"],
                               "scores": {"R1 M2": ["2", "0"], "R1 M4": [2, 1], "L1 M1": ["1", "2"], "R2 M1": ["3", "3"]}},
                       "group_count": 6,
                       "groups": [{"name": "GROUP A", "teams": ["Alpha", "Bravo", "Charlie", "Delta"],
                                   "scores": {"Opening 1": ["2", "1"], "Opening 2": ["0", "2"], "Winners": ["1", "2"]}},
                                  {"name": "POOL B", "teams": ["Echo", "Foxtrot", "", "Hotel"], "scores": {}}]},
        "standings": {"count": 16, "stat": "record", "stat2": "winpct", "subtitle": "STANDINGS",
                      "teams": [{"name": "Alpha", "w": "6", "l": "1", "diff": "12"}, {"name": "Bravo", "w": 2, "l": "5"}]},
        "schedule": {"count": 3, "matches": [
            {"tournament": "Spring Finals", "game": "ROCKET LEAGUE", "type": "PLAYOFFS", "team1": "Alpha", "team2": "Bravo",
             "date": "2026-03-11", "time": "19:30"},
            {"tournament": "Spring Finals", "game": "VALORANT", "team1": "Charlie", "team2": "Delta", "date": "2026-03-12", "time": "09:05"},
            {"tournament": "CRL"}]},
        "h2h": {"mode": "recent", "count": 3, "left": "1", "right": "auto"},
        "spotlight": "left 1", "roster": "left", "results_src": "recent"}})
    # A VALORANT HUD with live stats and map bans, a CoD HUD's game flow: saved as match stats.
    vf = {"SCORE LEFT": 13, "SCORE RIGHT": 7, "MAP": "Ascent"}
    for side, names in (("LEFT", ["ann1", "bob"]), ("RIGHT", ["cy#1", "dee"])):
        for n, nm in enumerate(names, 1):
            vf.update({f"{side} P{n} NAME": nm, f"{side} P{n} AGENT": "Jett", f"{side} P{n} K": 10 * (3 - n),
                       f"{side} P{n} D": 5, f"{side} P{n} A": 2, f"{side} P{n} ACS": 200 + n, f"{side} P{n} FK": n})
    p("/api/ingest", {"source": "VALORANT HUD", "game": "valorant", "hud_id": "hv", "run": "rv", "protocol": 1, "fields": vf,
                      "hud": {"port": 8778, "graphics": [{"id": "map-bans-bo3", "name": "Map bans Bo3", "path": "/map-bans?bo=3",
                                                          "kind": "board", "backdrop": True}]},
                      "map_bans": {"team_a": "left", "bo3": [
                          {"action": "ban", "team": "left", "map": "Summit"}, {"action": "ban", "team": "right", "map": "Lotus"},
                          {"action": "pick", "team": "left", "map": "Corrode", "side": "attack", "side_team": "right"},
                          {"action": "decider", "team": None, "map": "Bind", "side": "attack", "side_team": "left"}]}})
    p("/api/ingest", {"source": "Call of Duty HUD", "game": "cod", "hud_id": "hc", "run": "rc", "protocol": 1, "fields": {"x": 1},
                      "gameflow": {"mode": "hardpoint", "map": "Reactor U92", "map_no": 1, "state": "final", "score": [153, 250],
                                   "hills": 5, "marks": [[0, 0], [29, 8], [153, 250]], "labels": ["P1", "P2"],
                                   "per_hill": [[40, 43], [27, 45], [49, 39], [31, 60], [6, 63]]}})
    p("/api/matches/save", {})
    gone = p("/api/matches/save", {})["saved"]["id"]
    p("/api/matches/delete", {"id": gone})
    p("/api/runofshow", {"rows": [["Now text", "Group stage"], ["Next map at", "19:45"], ["Empty", None]]})
    p("/api/roster/link", {"side": "left", "player": 1, "ign": "bob", "game": "Rocket League", "fields": {}})
    p("/api/workspaces/create", {"name": "Second show", "template": "blank", "open": False})
    p("/api/workspaces/picture?id=second-show", PNG, {"X-Filename": "cover.png"})
    p("/api/workspaces/rename", {"id": "second-show", "name": "Second show renamed"})
    p("/api/workspaces/open", {"id": "second-show"})
    app.get("/api/state")
    p("/api/workspaces/open", {"id": "scc-broadcast"})
    p("/api/workspaces/create", {"name": "To delete", "open": False})
    p("/api/workspaces/delete", {"id": "to-delete"})


def touch_everything(app):
    """Makes the Rust engine write every file back (each with what it read)."""
    state = app.get("/api/state")
    proj = state["project"]
    app.post("/api/project", {"name": proj["name"], "stinger_anim_delay": proj.get("stinger_anim_delay", 0)})
    app.post("/api/teams", {"teams": state["teams"]})
    app.post("/api/transitions", {"transitions": proj["transitions"], "default": proj.get("default_transition")})
    app.post("/api/sources", {"sources": proj.get("sources") or []})
    app.post("/api/global", {"global": {"event": state["global"]["event"]}})
    for c in proj["compositions"]:
        app.post("/api/comp/save", {"comp": c})
    app.post("/api/workspaces/open", {"id": "second-show"})
    app.post("/api/project", {"name": app.get("/api/state")["project"]["name"]})
    app.post("/api/workspaces/open", {"id": "scc-broadcast"})
    app.post("/api/settings", {"name": "Golden PC"})


def in_memory(path, v):
    """Leaves out what an engine keeps only while it runs (the HUDs' feeds, the last take)."""
    if path == "/api/state":
        v["live"].pop("take", None)
        feeds = v["data"].pop("feeds", None) or {}
        tables = v["data"]["tables"]
        for name in list(feeds) + ["EA FC HUD", "VALORANT HUD", "Call of Duty HUD", "VALORANT map bans", "Run of show", "HUDs"]:
            tables.pop(name, None)
        for t in ("Global", "Desk"):
            tables[t] = [r for r in tables.get(t) or [] if r[0] != "Game logo"]
    if path in ("/api/workspaces", "/api/companion"):
        # (in the order last saved: every engine saves the open one as it starts)
        v["workspaces"] = sorted(v.get("workspaces") or [], key=lambda w: w["id"])
    if path == "/api/assets":
        v["assets"] = [a for a in v["assets"] if a["path"] not in ("library/system-fonts.json", "library/teams.csv.bak")]
    return v


def views(app):
    out = {}
    for path in ("/api/state", "/api/workspaces", "/api/tournaments", "/api/global", "/api/matches", "/api/assets",
                 "/api/hud-looks", "/api/roster/links", "/api/companion", "/api/pack", "/api/transitions"):
        out[path] = in_memory(path, app.get(path))
    return out


def strip(v):
    if isinstance(v, dict):
        return {k: strip(x) for k, x in v.items() if k not in VOLATILE}
    if isinstance(v, list):
        return [strip(x) for x in v]
    return v


def diff(a, b, path="", out=None, limit=40):
    out = [] if out is None else out
    if len(out) >= limit:
        return out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in list(a) + [k for k in b if k not in a]:
            p = f"{path}.{k}" if path else str(k)
            if k not in b:
                out.append(f"{p}: lost ({json.dumps(a[k])[:100]})")
            elif k not in a:
                out.append(f"{p}: added ({json.dumps(b[k])[:100]})")
            else:
                diff(a[k], b[k], p, out, limit)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append(f"{path}: {len(a)} items before, {len(b)} after")
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, f"{path}.{i}", out, limit)
    elif a != b or (type(a) is not type(b) and not (isinstance(a, (int, float)) and isinstance(b, (int, float)))):
        out.append(f"{path or '(whole)'}: {json.dumps(a)[:120]} -> {json.dumps(b)[:120]}")
    return out


def json_files(root):
    found = {}
    for dirpath, _, files in os.walk(root):
        for f in files:
            if f.endswith(".json") and not f.startswith("_"):
                full = os.path.join(dirpath, f)
                rel = os.path.relpath(full, root).replace(os.sep, "/")
                if "/cache/" in "/" + rel or "/node_modules/" in rel:
                    continue
                try:
                    with open(full, encoding="utf-8") as fh:
                        found[rel] = json.load(fh)
                except ValueError:
                    found[rel] = None
    return found


def all_files(root):
    return {os.path.relpath(os.path.join(d, f), root).replace(os.sep, "/")
            for d, _, fs in os.walk(root) for f in fs if not f.startswith("_") and not f.endswith(".bak")
            and "/cache/" not in "/" + os.path.relpath(os.path.join(d, f), root).replace(os.sep, "/")}


def report(title, problems):
    print(f"== {title}: {'OK' if not problems else f'{len(problems)} differences'}")
    for p in problems[:60]:
        print(f"   {p}")
    return bool(problems)


def round_trip(port, keep):
    bad = False
    data = tempfile.mkdtemp(prefix="gfxgolden-")
    print(f"(data folder {data})")
    py = App("python", data, port)
    try:
        populate(py)
        time.sleep(1.5)
        before_views = views(py)
    finally:
        py.stop()
    snap = data + "-python"
    shutil.copytree(data, snap)

    rs = App("rust", data, port)
    try:
        rust_views = views(rs)
        touch_everything(rs)
        time.sleep(1.5)
    finally:
        rs.stop()
    for path, v in before_views.items():
        bad |= report(f"Python's {path} vs Rust's on the same data", diff(strip(v), strip(rust_views[path])))

    a, b = json_files(snap), json_files(data)
    problems = []
    ignore_files = {"gfxengine/settings.json"}
    for gone in ("gfxengine/library/system-fonts.json",):   # (a cache: written by whichever engine got to it)
        a.pop(gone, None)
        b.pop(gone, None)   # (http_port written by this script; checked below without it)
    for rel in sorted(set(a) | set(b)):
        if rel not in b:
            problems.append(f"{rel}: gone after Rust saved")
        elif rel not in a:
            problems.append(f"{rel}: new after Rust saved")
        else:
            x, y = strip(a[rel]), strip(b[rel])
            if rel.endswith(".meta.json"):
                # (keyed by the files' size and time: the files Rust wrote are newer)
                x = {k: v for k, v in x.items() if not k.endswith(".bak")}
                y = {k: v for k, v in y.items() if k in x}
                x = {k: {kk: vv for kk, vv in v.items() if kk != "key"} if isinstance(v, dict) else v for k, v in x.items()}
                y = {k: {kk: vv for kk, vv in v.items() if kk != "key"} if isinstance(v, dict) else v for k, v in y.items()}
            if rel in ignore_files:
                x, y = dict(x, http_port=0), dict(y, http_port=0)
            problems += [f"{rel}: {d}" for d in diff(x, y)]
    files_a, files_b = all_files(snap), all_files(data)
    problems += [f"{f}: file gone after Rust" for f in sorted(files_a - files_b)]
    bad |= report("every JSON file, Python's vs after Rust saved", problems)

    py2 = App("python", data, port)
    try:
        after_views = views(py2)
    finally:
        py2.stop()
    for path, v in before_views.items():
        bad |= report(f"Python's {path}: first run vs reopened after Rust", diff(strip(v), strip(after_views[path])))
    if not keep:
        shutil.rmtree(data, ignore_errors=True)
        shutil.rmtree(snap, ignore_errors=True)
    return bad


def packages(port, keep):
    """.sccws and .sccgfx made by one engine, imported by the other."""
    bad = False
    for maker, taker in (("python", "rust"), ("rust", "python")):
        d1, d2 = tempfile.mkdtemp(prefix=f"gfxpkg-{maker}-"), tempfile.mkdtemp(prefix=f"gfxpkg-{taker}-")
        a = App(maker, d1, port)
        try:
            populate(a)
            ws_blob = a.call("GET", "/api/workspaces/export?id=scc-broadcast")[1]
            gfx_blob = a.call("GET", "/api/share?comps=cgolden01,c586fbc50,cbdbdc133")[1]
            made = strip(a.get("/api/state")["project"])
        finally:
            a.stop()
        b = App(taker, d2, port)
        try:
            got = b.post("/api/workspaces/import", ws_blob, {"X-Filename": "Golden.sccws"})
            wid = got.get("id")
            b.post("/api/workspaces/open", {"id": wid})
            imported = strip(b.get("/api/state")["project"])
            problems = diff(dict(made, name=None), dict(imported, name=None))
            bad |= report(f".sccws from {maker} into {taker} (project)", problems)
            b.post("/api/workspaces/create", {"name": "Fresh", "template": "blank", "open": True})
            got = b.post("/api/upload?name=Shared.sccgfx", gfx_blob)
            names = sorted(c.get("name") for c in got.get("comps") or [])
            want = sorted(["Golden", "Caster lower third", "Footer"])
            bad |= report(f".sccgfx from {maker} into {taker}", [] if names == want else [f"graphics {names} != {want}"])
        finally:
            b.stop()
        if not keep:
            shutil.rmtree(d1, ignore_errors=True)
            shutil.rmtree(d2, ignore_errors=True)
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8792)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--only", choices=("roundtrip", "packages"))
    a = ap.parse_args()
    if not free(a.port):
        sys.exit(f"port {a.port} is in use")
    bad = False
    if a.only in (None, "roundtrip"):
        bad |= round_trip(a.port, a.keep)
    if a.only in (None, "packages"):
        bad |= packages(a.port, a.keep)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
