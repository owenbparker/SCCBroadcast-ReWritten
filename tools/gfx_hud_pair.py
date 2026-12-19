#!/usr/bin/env python3
"""The EA FC HUD paired with a GFX Engine, live: each HUD (Rust, Python)
with each engine (Rust, Python). The HUD connects, sends its typed names and
HALF TIME, takes Global's teams in and follows them; the engine shows its
table and the Spotlight rows.

    python3 tools/gfx_hud_pair.py [--engine-port 8792] [--hud-port 8794]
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
import urllib.request

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PY_APP = "/home/user/sccbroadcastengine"
PYTHON = "/home/user/pyenv/bin/python"
RUST = os.path.join(HERE, "target", "debug", "SCCBroadcastEngine")
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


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


def call(port, path, body=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data=data,
                                 headers={"Content-Type": "application/json"} if data else {})
    try:
        with OPENER.open(req, timeout=20) as r:
            return json.loads(r.read())
    except urllib.error.HTTPError as e:
        return {"status": e.code, **json.loads(e.read() or b"{}")}


def start(kind, part, data, port):
    cmd = [PYTHON, os.path.join(PY_APP, "SCCBroadcastEngine.py"), "--part", part] if kind == "python" else [RUST, "--part", part]
    env = dict(os.environ, SCCBE_DATA=data, PYTHONUNBUFFERED="1", SCC_NO_UPDATE_CHECK="1", SCCBE_RESOURCES=PY_APP)
    log = open(os.path.join(data, f"_{kind}-{part}.log"), "a")
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=log, stderr=log, cwd=PY_APP if kind == "python" else HERE, env=env)
    for _ in range(200):
        time.sleep(0.25)
        try:
            call(port, "/api/state")
            return p
        except Exception:
            if p.poll() is not None:
                raise RuntimeError(f"{kind} {part} didn't start")
    raise RuntimeError(f"{kind} {part} didn't answer")


def stop(p):
    try:
        p.stdin.close()
        p.wait(15)
    except Exception:
        p.kill()


def wait(test, secs=20):
    end = time.time() + secs
    while time.time() < end:
        try:
            if test():
                return True
        except Exception:
            pass
        time.sleep(0.25)
    return False


def pair(engine_kind, hud_kind, ep, hp):
    problems = []
    data = tempfile.mkdtemp(prefix=f"gfxpair-{engine_kind}-{hud_kind}-")
    os.makedirs(os.path.join(data, "gfxengine"))
    os.makedirs(os.path.join(data, "eafchud"))
    with open(os.path.join(data, "gfxengine", "settings.json"), "w") as f:
        json.dump({"http_port": ep, "require_key": False}, f)
    with open(os.path.join(data, "eafchud", "config.json"), "w") as f:
        json.dump({"http_port": hp, "left": {"name": "Old Left", "short": "OL", "color": "#ff0000"},
                   "right": {"name": "Old Right", "short": "OR", "color": "#0000ff"}}, f)
    e = start(engine_kind, "engine", data, ep)
    h = None
    try:
        call(ep, "/api/global", {"global": {"left": {"name": "St. Clair Saints", "short": "SCC", "color": "#00aa00"},
                                            "right": {"name": "Fuel", "short": "FUEL", "color": "#ff8800"}}})
        h = start(hud_kind, "eafc", data, hp)
        r = call(hp, "/api/engine/connect", {"url": f"http://127.0.0.1:{ep}"})
        if r.get("status"):
            problems.append(f"connect: {r}")
        if not wait(lambda: call(hp, "/api/engine")["ok"]):
            problems.append(f"HUD not ok: {call(hp, '/api/engine')}")
        hud_teams = lambda: (call(hp, "/api/state")["config"]["left"]["name"], call(hp, "/api/state")["config"]["right"]["name"])
        if not wait(lambda: hud_teams() == ("St. Clair Saints", "Fuel")):
            problems.append(f"HUD didn't take Global's teams: {hud_teams()}")
        time.sleep(1.5)
        call(hp, "/api/name", {"side": "right", "name": "Max"})
        call(hp, "/api/half", {"on": True})
        feed = lambda: call(ep, "/api/state")["data"]["tables"].get("EA FC HUD") or []
        if not wait(lambda: ["right_typed", "Max"] in feed() and ["half", "1"] in feed()):
            problems.append(f"engine never got the HUD's fields: {feed()}")
        g = call(ep, "/api/global")["global"]
        if (g["left"]["name"], g["right"]["name"]) != ("St. Clair Saints", "Fuel"):
            problems.append(f"the HUD's old teams went to Global: {g['left']['name']}, {g['right']['name']}")
        sp = dict(r[:2] for r in call(ep, "/api/state")["data"]["tables"].get("Spotlight") or [])
        if (sp.get("Right solo"), sp.get("Pitch left name")) != ("Max", "Max"):
            problems.append(f"Spotlight rows: Right solo {sp.get('Right solo')!r}, Pitch left name {sp.get('Pitch left name')!r}")
        # Global changed in the engine: followed.
        call(ep, "/api/global", {"global": {"right": {"name": "Humber Hawks", "short": "HUM"}}})
        if not wait(lambda: hud_teams()[1] == "Humber Hawks"):
            problems.append(f"HUD didn't follow Global: {hud_teams()}")
        # HALF TIME from the engine's Control.
        r = call(ep, "/api/companion")
        st = call(hp, "/api/engine")
        if st.get("engine_id") != call(ep, "/api/hello").get("id"):
            problems.append(f"not paired by ID: {st.get('engine_id')}")
    finally:
        if h:
            stop(h)
        stop(e)
    print(f"== EA FC HUD ({hud_kind}) with GFX Engine ({engine_kind}): {'OK' if not problems else 'FAILED'}")
    for p in problems:
        print("   " + p)
    if not problems:
        shutil.rmtree(data, ignore_errors=True)
    else:
        print(f"   (data kept in {data})")
    return not problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--engine-port", type=int, default=8792)
    ap.add_argument("--hud-port", type=int, default=8794)
    a = ap.parse_args()
    for port in (a.engine_port, a.hud_port):
        if not free(port):
            sys.exit(f"port {port} is in use")
    ok = True
    for ek, hk in (("rust", "rust"), ("rust", "python"), ("python", "rust")):
        ok &= pair(ek, hk, a.engine_port, a.hud_port)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
