#!/usr/bin/env python3
"""A stand-in for Rocket League's Stats API, for difftest/rl-match*.json:
plays one made-up 3v3 match to whoever connects, in three parts with
pauses between them (so a scenario's steps can look at the HUD mid-match),
then stays connected, quiet.

    mock_statsapi.py PORT tcp|ws [APP_PORT] [DELAY]

tcp: the game's plain TCP feed (talks at once); ws: its WebSocket (waits
for the handshake). With APP_PORT, the HUD's CSV files (in its data
folder, from its /api/state) are copied every half second into
<data>/csv-normalised/ with the dates and times taken out, so the two apps'
files can be compared (their clocks differ by the seconds between runs).
DELAY: seconds before the match starts (a TCP feed says a blank line at
once, so the HUD knows it's the TCP feed).
"""

import base64
import glob
import hashlib
import json
import os
import re
import socket
import sys
import threading
import time
import urllib.request

PORT = int(sys.argv[1])
MODE = sys.argv[2] if len(sys.argv) > 2 else "tcp"
APP_PORT = int(sys.argv[3]) if len(sys.argv) > 3 else 0
DELAY = float(sys.argv[4]) if len(sys.argv) > 4 else 0.0
GAP = 4.0      # seconds between the match's parts
STEP = 0.04    # seconds between messages

ROSTER = [  # name, id, shortcut, team
    ("DRALII", "Epic|1|0", 1, 0), ("ZEN", "Steam|3|0", 2, 0), ("VATIRA", "Epic|5|0", 3, 0),
    ("ATOMIC", "Steam|2|0", 4, 1), ("M0NKEY M00N", "Epic|4|0", 5, 1), ("RISE.", "PS4|6|0", 6, 1),
]


def player(name, pid, shortcut, team, stats, boost=50, gone=()):
    s = stats.get(name, {})
    p = {"Name": name, "PrimaryId": pid, "Shortcut": shortcut, "TeamNum": team,
         "Score": s.get("Score", 0), "Goals": s.get("Goals", 0), "Shots": s.get("Shots", 0),
         "Assists": s.get("Assists", 0), "Saves": s.get("Saves", 0), "Touches": s.get("Touches", 0),
         "CarTouches": s.get("Touches", 0), "Demos": s.get("Demos", 0), "Boost": boost,
         "Speed": 1200 + shortcut * 10, "bBoosting": shortcut % 2 == 0, "bOnGround": True, "bDemolished": False}
    if name == "ZEN":
        p.pop("Boost")   # (a feed without boost for someone: shown as 0)
    return p


def update(stats, clock, blue, orange, target="DRALII", gone=(), overtime=False, replay=False, as_text=False, guid="MOCK-GUID-1"):
    tgt = next(r for r in ROSTER if r[0] == target) if target else None
    data = {"MatchGuid": guid,
            "Players": [player(n, i, sc, t, stats, boost=(sc * 17) % 101) for n, i, sc, t in ROSTER if n not in gone],
            "Game": {"Teams": [{"Name": "SAINTS", "TeamNum": 0, "Score": blue, "ColorPrimary": "1873FF", "ColorSecondary": "E5E5E5"},
                               {"Name": "FUEL", "TeamNum": 1, "Score": orange, "ColorPrimary": "C26418", "ColorSecondary": "E5E5E5"}],
                     "TimeSeconds": clock, "bOvertime": overtime, "Ball": {"Speed": 1500, "TeamNum": 0},
                     "bReplay": replay, "bHasWinner": False, "Winner": "", "Arena": "Stadium_P",
                     "bHasTarget": bool(tgt), "Target": {"Name": tgt[0], "Shortcut": tgt[2], "TeamNum": tgt[3]} if tgt else {}}}
    return {"Event": "UpdateState", "Data": json.dumps(data) if as_text else data}


def ref(name):
    n, _, sc, t = next(r for r in ROSTER if r[0] == name)
    return {"Name": n, "Shortcut": sc, "TeamNum": t}


def match():
    """The match: three lists of messages."""
    st = {}

    def add(name, **k):
        s = st.setdefault(name, {})
        for key, v in k.items():
            s[key] = s.get(key, 0) + v

    a = [{"Event": "MatchCreated", "Data": {"MatchGuid": "MOCK-GUID-1"}},
         {"Event": "MatchInitialized", "Data": {"MatchGuid": "MOCK-GUID-1"}},
         update(st, 300, 0, 0, target=None, as_text=True),
         {"Event": "CountdownBegin", "Data": {"MatchGuid": "MOCK-GUID-1"}},
         {"Event": "RoundStarted", "Data": {"MatchGuid": "MOCK-GUID-1"}}]
    clock = 300
    for i in range(6):
        clock -= 5
        who = ROSTER[i % 6][0]
        add(who, Touches=2, Score=10)
        a.append({"Event": "BallHit", "Data": {"Players": [ref(who)], "Ball": {"PreHitSpeed": 800 + i * 100, "PostHitSpeed": 1600 + i * 150,
                                                                                "Location": {"X": 0, "Y": 0, "Z": 93}}}})
        a.append({"Event": "ClockUpdatedSeconds", "Data": {"TimeSeconds": clock, "bOvertime": False}})
        a.append(update(st, clock, 0, 0, target=who))
    add("ATOMIC", Shots=1, Score=20)
    a.append({"Event": "StatfeedEvent", "Data": {"EventName": "Shot", "Type": "Shot on Goal", "MainTarget": ref("ATOMIC")}})
    add("DRALII", Saves=1, Score=50)
    a.append({"Event": "StatfeedEvent", "Data": {"EventName": "Save", "Type": "Save", "MainTarget": ref("DRALII")}})
    add("ZEN", Demos=1, Score=15)
    a.append({"Event": "StatfeedEvent", "Data": {"EventName": "Demolish", "Type": "Demolition", "MainTarget": ref("ZEN"),
                                                 "SecondaryTarget": ref("RISE.")}})
    a.append({"Event": "StatfeedEvent", "Data": {"EventName": "NotAThing", "MainTarget": ref("ZEN")}})
    a.append(update(st, clock, 0, 0, target="ATOMIC"))
    # part two: a goal, its replay (left in the replay)
    b = []
    add("VATIRA", Shots=1, Goals=1, Score=120)
    add("DRALII", Assists=1, Score=50)
    b.append({"Event": "StatfeedEvent", "Data": {"EventName": "Goal", "Type": "Goal", "MainTarget": ref("VATIRA")}})
    b.append({"Event": "StatfeedEvent", "Data": {"EventName": "Assist", "Type": "Assist", "MainTarget": ref("DRALII")}})
    b.append({"Event": "GoalScored", "Data": {"GoalSpeed": 112.37, "GoalTime": 270, "ImpactLocation": {"X": 0, "Y": 5120, "Z": 300},
                                              "Scorer": ref("VATIRA"), "Assister": ref("DRALII"),
                                              "BallLastTouch": {"Player": ref("VATIRA"), "Speed": 98.2}}})
    b.append(update(st, clock, 1, 0, target="VATIRA"))
    b.append({"Event": "GoalReplayStart", "Data": {}})
    b.append(update(st, clock, 1, 0, target="VATIRA", replay=True))
    # part three: a player leaves, two more goals (one with no speed), overtime-free end, podium
    c = [{"Event": "GoalReplayWillEnd", "Data": {}}, {"Event": "GoalReplayEnd", "Data": {}},
         {"Event": "CountdownBegin", "Data": {}}, {"Event": "RoundStarted", "Data": {}}]
    for i in range(4):
        clock -= 20
        who = ROSTER[(i + 3) % 6][0]
        add(who, Touches=3, Score=12)
        c.append({"Event": "ClockUpdatedSeconds", "Data": {"TimeSeconds": clock, "bOvertime": False}})
        c.append(update(st, clock, 1, 0, target=who, gone=("RISE.",) if i >= 2 else ()))
    add("ATOMIC", Shots=1, Goals=1, Score=110)
    c.append({"Event": "GoalScored", "Data": {"GoalSpeed": 0, "Scorer": ref("ATOMIC"), "BallLastTouch": {"Player": ref("ATOMIC"), "Speed": 87.5}}})
    c.append(update(st, clock, 1, 1, target="ATOMIC", gone=("RISE.",)))
    c.append({"Event": "GoalReplayStart", "Data": {}})
    c.append({"Event": "GoalReplayEnd", "Data": {}})
    c.append({"Event": "MatchPaused", "Data": {}})
    c.append({"Event": "MatchUnpaused", "Data": {}})
    clock = 7
    add("ZEN", Shots=1, Goals=1, Score=100)
    c.append({"Event": "ClockUpdatedSeconds", "Data": {"TimeSeconds": clock, "bOvertime": False}})
    c.append({"Event": "GoalScored", "Data": {"GoalSpeed": 140.04, "Scorer": ref("ZEN")}})
    c.append(update(st, clock, 2, 1, target="ZEN", gone=("RISE.",)))
    c.append({"Event": "ClockUpdatedSeconds", "Data": {"TimeSeconds": 0, "bOvertime": False}})
    c.append(update(st, 0, 2, 1, target="ZEN", gone=("RISE.",)))
    c.append({"Event": "MatchEnded", "Data": {"WinnerTeamNum": 0}})
    c.append(update(st, 0, 2, 1, target=None, gone=("RISE.",)))
    c.append({"Event": "PodiumStart", "Data": {}})
    c.append("not json at all ")   # (a stray bit between messages: skipped)
    c.append(update(st, 0, 2, 1, target=None, gone=("RISE.",)))
    return [a, b, c]


def ws_frame(text):
    data = text.encode()
    n = len(data)
    head = bytes([0x81])
    if n < 126:
        head += bytes([n])
    elif n < 65536:
        head += bytes([126]) + n.to_bytes(2, "big")
    else:
        head += bytes([127]) + n.to_bytes(8, "big")
    return head + data


def serve(conn):
    try:
        if MODE == "ws":
            conn.settimeout(10)
            head = b""
            while b"\r\n\r\n" not in head:
                chunk = conn.recv(4096)
                if not chunk:
                    return
                head += chunk
            key = re.search(rb"Sec-WebSocket-Key: *(\S+)", head, re.I).group(1)
            accept = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest()).decode()
            conn.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                          f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode())
            conn.sendall(bytes([0x89, 0]))   # (a ping: answered with a pong)
        if DELAY:
            if MODE != "ws":
                conn.sendall(b"\n")
            time.sleep(DELAY)
        parts = match()
        for n, part in enumerate(parts):
            if n:
                time.sleep(GAP)
            for i, msg in enumerate(part):
                text = msg if isinstance(msg, str) else json.dumps(msg)
                if MODE == "ws":
                    conn.sendall(ws_frame(text))
                elif i % 3 == 0:
                    conn.sendall((text + "\n").encode())   # (one per line, and back to back)
                else:
                    half = len(text) // 2   # (a message split over two sends)
                    conn.sendall(text[:half].encode())
                    time.sleep(0.005)
                    conn.sendall(text[half:].encode())
                time.sleep(STEP)
        conn.settimeout(None)
        while conn.recv(4096):
            pass
    except OSError:
        pass
    finally:
        conn.close()


DATE = re.compile(r"\d{4}-\d{2}-\d{2}")
TIME = re.compile(r"\d{2}:\d{2}:\d{2}")
STAMP = re.compile(r"\d{8}-\d{6}")


def normalise_csvs():
    """The HUD's CSV files, dates and times out, into <data>/csv-normalised/."""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    data_dir = None
    while True:
        time.sleep(0.5)
        try:
            if not data_dir:
                with opener.open(f"http://127.0.0.1:{APP_PORT}/api/state", timeout=2) as r:
                    data_dir = json.loads(r.read())["app"]["data_dir"]
            src = os.path.join(data_dir, "stats-csv")
            out = os.path.join(data_dir, "csv-normalised")
            os.makedirs(out, exist_ok=True)
            files = sorted(glob.glob(os.path.join(src, "*.csv")))
            matches = sorted(glob.glob(os.path.join(src, "Matches", "*.csv")))
            names = [os.path.basename(f) for f in files] + [f"match-{i + 1}.csv" for i in range(len(matches))]
            with open(os.path.join(out, "names.txt"), "w", encoding="utf-8") as f:
                f.write("\n".join(DATE.sub("DATE", re.sub(r" \d{4} ", " HHMM ", os.path.basename(m))) for m in matches) + "\n")
            for path, name in zip(files + matches, names):
                with open(path, encoding="utf-8-sig") as f:
                    text = STAMP.sub("STAMP", TIME.sub("TIME", DATE.sub("DATE", f.read())))
                with open(os.path.join(out, name), "w", encoding="utf-8", newline="") as f:
                    f.write(text)
        except (OSError, ValueError, KeyError):
            continue


def main():
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", PORT))
    srv.listen(5)
    if APP_PORT:
        threading.Thread(target=normalise_csvs, daemon=True).start()
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=serve, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    main()
