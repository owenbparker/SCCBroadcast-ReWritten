#!/usr/bin/env python3
"""CPU of the GFX Engine, Python vs Rust, under a show-like load: 8 output
pages streaming (/api/stream, as output.html does) while a HUD sends new
data 10 times a second (/api/ingest), on the realistic data of
tools/gfx_golden.py.

    python3 tools/gfx_perf.py [--port 8792] [--seconds 30] [--pages 8] [--rate 10]

CPU is read from /proc (utime+stime of the engine and every process under
it, ffmpeg loop bakes left out and listed apart) over the same window for
both engines. Linux only.
"""

import argparse
import json
import os
import shutil
import socket
import sys
import tempfile
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gfx_golden as G  # noqa: E402

TICK = os.sysconf("SC_CLK_TCK")
SHOW_THREADS = False


def children():
    kids = {}
    for p in os.listdir("/proc"):
        if not p.isdigit():
            continue
        try:
            with open(f"/proc/{p}/stat") as f:
                st = f.read()
        except OSError:
            continue
        ppid = int(st[st.rindex(")") + 2:].split()[1])
        kids.setdefault(ppid, []).append(int(p))
    return kids


def cmdline(pid):
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as f:
            return f.read().replace(b"\0", b" ").decode("utf-8", "replace")
    except OSError:
        return ""


def cpu(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            st = f.read()
    except OSError:
        return 0
    rest = st[st.rindex(")") + 2:].split()
    return int(rest[11]) + int(rest[12])  # utime + stime (ticks)


def rss_kb(pid):
    try:
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except OSError:
        pass
    return 0


def threads(pid):
    out = {}
    try:
        tids = os.listdir(f"/proc/{pid}/task")
    except OSError:
        return out
    for t in tids:
        try:
            with open(f"/proc/{pid}/task/{t}/stat") as f:
                st = f.read()
        except OSError:
            continue
        name = st[st.index("(") + 1:st.rindex(")")]
        rest = st[st.rindex(")") + 2:].split()
        out[(t, name)] = int(rest[11]) + int(rest[12])
    return out


def tree(root):
    kids = children()
    out, todo = [], [root]
    while todo:
        p = todo.pop()
        out.append(p)
        todo.extend(kids.get(p, []))
    return out


def sample(root):
    engine, bakes = 0, 0
    rss = 0
    for p in tree(root):
        if "ffmpeg" in cmdline(p):
            bakes += cpu(p)
        else:
            engine += cpu(p)
            rss += rss_kb(p)
    return engine, bakes, rss


class Page(threading.Thread):
    """One output page: GET /api/stream, counts the events."""

    def __init__(self, port):
        super().__init__(daemon=True)
        self.port = port
        self.events = 0
        self.bytes = 0
        self.stop = False

    def run(self):
        s = socket.create_connection(("127.0.0.1", self.port))
        s.sendall(f"GET /api/stream HTTP/1.1\r\nHost: 127.0.0.1:{self.port}\r\nAccept: text/event-stream\r\n\r\n".encode())
        s.settimeout(1.0)
        buf = b""
        while not self.stop:
            try:
                b = s.recv(65536)
            except socket.timeout:
                continue
            if not b:
                break
            self.bytes += len(b)
            buf += b
            while b"\n\n" in buf:
                ev, buf = buf.split(b"\n\n", 1)
                if b"data: " in ev:
                    self.events += 1
        s.close()


def ingest_body(i):
    m, sec = divmod(i, 60)
    return {"source": "EA FC HUD", "game": "EA SPORTS FC", "hud_id": "h1", "run": "r1", "protocol": 1,
            "fields": {"home_team": "Alpha", "away_team": "Bravo", "home_score": i // 300, "away_score": i // 450,
                       "clock": f"{m:02d}:{sec:02d}", "look_rev": 3, "possession_home": 40 + i % 20,
                       "shots_home": i // 50, "shots_away": i // 70},
            "series": {"left": {"score": 1}, "right": {"score": 0}, "best_of": 3},
            "hud": {"port": 8789, "network": True,
                    "graphics": [{"id": "board", "name": "Stats board", "path": "/board", "kind": "board", "backdrop": True}]}}


def run(kind, port, seconds, pages, rate, keep):
    data = tempfile.mkdtemp(prefix=f"gfxperf-{kind}-")
    app = G.App(kind, data, port)
    try:
        G.populate(app)
        # a graphic on air on the program bus, so the pages have something live
        comps = (app.get("/api/state").get("project") or {}).get("compositions") or []
        if comps:
            cid = comps[0]["id"] if isinstance(comps[0], dict) else comps[0]
            print(kind, "on air:", app.call("POST", "/api/cue", {"id": cid, "on": True})[0],
                  app.call("POST", "/api/take", {})[0], file=sys.stderr)
        app.post("/api/ingest", ingest_body(0))
        # let the background-loop bakes (ffmpeg, both engines start them) finish first
        t = time.monotonic()
        while any("ffmpeg" in cmdline(p) for p in tree(app.proc.pid)) and time.monotonic() - t < 600:
            time.sleep(2)
        ps = [Page(port) for _ in range(pages)]
        for p in ps:
            p.start()
        time.sleep(3)  # warm up
        stop = threading.Event()
        sent = [0, 0]

        def hud():
            i = 1
            nxt = time.monotonic()
            while not stop.is_set():
                st, _ = app.call("POST", "/api/ingest", ingest_body(i))
                sent[0] += 1
                sent[1] += st != 200
                i += 1
                nxt += 1.0 / rate
                d = nxt - time.monotonic()
                if d > 0:
                    time.sleep(d)

        e0 = [p.events for p in ps]
        b0_bytes = sum(p.bytes for p in ps)
        c0, b0, _ = sample(app.proc.pid)
        th0 = threads(app.proc.pid)
        t0 = time.monotonic()
        th = threading.Thread(target=hud if rate > 0 else stop.wait, daemon=True)
        th.start()
        rss_max = 0
        while time.monotonic() - t0 < seconds:
            time.sleep(1)
            rss_max = max(rss_max, sample(app.proc.pid)[2])
        c1, b1, _ = sample(app.proc.pid)
        th1 = threads(app.proc.pid)
        t1 = time.monotonic()
        stop.set()
        th.join()
        wall = t1 - t0
        events = sum(p.events for p in ps) - sum(e0)
        for p in ps:
            p.stop = True
        res = {"engine": kind, "seconds": round(wall, 1), "cpu_percent": round(100 * (c1 - c0) / TICK / wall, 1),
               "cpu_seconds": round((c1 - c0) / TICK, 2), "ffmpeg_bake_cpu_seconds": round((b1 - b0) / TICK, 2),
               "ingests": sent[0], "ingest_errors": sent[1], "stream_events": events, "stream_kb_per_event": round((sum(p.bytes for p in ps) - b0_bytes) / max(events, 1) / 1024, 1),
               "events_per_page_per_s": round(events / pages / wall, 1), "rss_mb_max": round(rss_max / 1024, 1)}
        if SHOW_THREADS:
            by = {}
            for k, v in th1.items():
                by[k[1]] = by.get(k[1], 0) + v - th0.get(k, 0)
            top = sorted(by.items(), key=lambda kv: -kv[1])[:12]
            print(kind, "threads (CPU s):", ", ".join(f"{n}={v / TICK:.2f}" for n, v in top if v), file=sys.stderr)
        return res
    finally:
        app.stop()
        # loop bakes this engine started outlive it (both engines): stop them
        for p in os.listdir("/proc"):
            if p.isdigit() and "ffmpeg" in cmdline(int(p)) and data in cmdline(int(p)):
                try:
                    os.kill(int(p), 15)
                except OSError:
                    pass
        if not keep:
            shutil.rmtree(data, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8792)
    ap.add_argument("--seconds", type=float, default=30)
    ap.add_argument("--pages", type=int, default=8)
    ap.add_argument("--rate", type=float, default=10)
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--threads", action="store_true", help="CPU per thread name too (stderr)")
    ap.add_argument("--only", choices=["python", "rust"])
    ap.add_argument("--rust-bin", default=os.path.join(G.HERE, "target", "release", "SCCBroadcastEngine"))
    a = ap.parse_args()
    G.RUST = a.rust_bin
    global SHOW_THREADS
    SHOW_THREADS = a.threads
    if not G.free(a.port):
        sys.exit(f"port {a.port} is busy")
    out = []
    for kind in ("python", "rust"):
        if a.only and kind != a.only:
            continue
        r = run(kind, a.port, a.seconds, a.pages, a.rate, a.keep)
        print(json.dumps(r), flush=True)
        out.append(r)
        time.sleep(2)
    if len(out) == 2 and out[1]["cpu_percent"]:
        print(f"Python/Rust CPU: {out[0]['cpu_percent'] / out[1]['cpu_percent']:.1f}x")


if __name__ == "__main__":
    main()
