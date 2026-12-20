#!/usr/bin/env python3
"""A stand-in for League's Live Client Data API and Replay API, for the
League HUD's difference tests (difftest/lol-*.json).

    python3 mock_liveclient.py PORT

Serves (plain http, so no certificate is involved):

    GET  /frame/<name>                a game, built from apps/lolhud/tests/fixtures/allgamedata.json:
                                      f0 (0:30, nothing happened yet), f1 (8:40), f2 (the sample as
                                      it is, 16:14), f3 (23:20: baron, inhibitor, more kills, a dead
                                      player), f4 (the game over), swapped (f2 with the teams the
                                      other way round)
    GET  /frame/loading               404 (the game still loading)
    GET  /frame/bad                   not JSON
    GET  /liveclientdata/allgamedata  = f2
    GET  /replay/playback             {"time", "paused", "speed"}
    POST /replay/playback             {"time": t} seeks (it stays paused)

Both apps see exactly the same games, whenever they ask.
"""

import copy
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
SAMPLE = None
for c in (os.environ.get("LOL_SAMPLE"),
          os.path.join(HERE, "allgamedata.json"),
          "/home/user/sccbroadcastengine/apps/lolhud/tests/fixtures/allgamedata.json"):
    if c and os.path.exists(c):
        SAMPLE = c
        break
with open(SAMPLE, encoding="utf-8") as f:
    BASE = json.load(f)


def upto(game, t):
    g = copy.deepcopy(game)
    g["gameData"]["gameTime"] = t
    g["events"]["Events"] = [e for e in g["events"]["Events"] if e.get("EventTime", 0) <= t]
    return g


def frames():
    out = {}
    f0 = upto(BASE, 30.0)
    for p in f0["allPlayers"]:
        p["level"] = 1
        p["items"] = []
        p["scores"] = {"kills": 0, "deaths": 0, "assists": 0, "creepScore": 0, "wardScore": 0}
    out["f0"] = f0
    f1 = upto(BASE, 520.0)
    for p in f1["allPlayers"]:
        p["level"] = max(1, p["level"] - 4)
        s = p["scores"]
        p["scores"] = {k: v // 2 for k, v in s.items()}
    out["f1"] = f1
    out["f2"] = copy.deepcopy(BASE)
    f3 = copy.deepcopy(BASE)
    f3["gameData"]["gameTime"] = 1400.25
    names = [p["riotIdGameName"] for p in f3["allPlayers"]]
    order = [p["riotIdGameName"] for p in f3["allPlayers"] if p["team"] == "ORDER"]
    chaos = [p["riotIdGameName"] for p in f3["allPlayers"] if p["team"] == "CHAOS"]
    eid = max(e.get("EventID", 0) for e in f3["events"]["Events"]) + 1
    more = [
        {"EventName": "ChampionKill", "EventTime": 1010.0, "KillerName": chaos[0], "VictimName": order[1], "Assisters": [chaos[1]]},
        {"EventName": "ChampionKill", "EventTime": 1100.0, "KillerName": order[2], "VictimName": chaos[3], "Assisters": []},
        {"EventName": "DragonKill", "EventTime": 1150.0, "DragonType": "Fire", "Stolen": "False", "KillerName": chaos[1], "Assisters": []},
        {"EventName": "TurretKilled", "EventTime": 1200.0, "TurretKilled": "Turret_T1_C_05_A", "KillerName": order[0], "Assisters": []},
        {"EventName": "BaronKill", "EventTime": 1250.0, "Stolen": "False", "KillerName": order[1], "Assisters": [order[0]]},
        {"EventName": "InhibKilled", "EventTime": 1320.0, "InhibKilled": "Barracks_T2_C1", "KillerName": order[2], "Assisters": []},
        {"EventName": "Multikill", "EventTime": 1330.0, "KillerName": order[2], "KillStreak": 2},
        {"EventName": "Ace", "EventTime": 1335.0, "Acer": order[2], "AcingTeam": "ORDER"},
    ]
    for e in more:
        e["EventID"] = eid
        eid += 1
    f3["events"]["Events"] += more
    for p in f3["allPlayers"]:
        p["level"] = min(18, p["level"] + 3)
        p["scores"]["creepScore"] += 60
    f3["allPlayers"][6]["isDead"] = True
    f3["allPlayers"][6]["respawnTimer"] = 31.5
    out["f3"] = f3
    f4 = copy.deepcopy(f3)
    f4["gameData"]["gameTime"] = 1500.0
    f4["events"]["Events"].append({"EventID": eid, "EventName": "GameEnd", "EventTime": 1500.0, "Result": "Win"})
    out["f4"] = f4
    sw = copy.deepcopy(BASE)
    for p in sw["allPlayers"]:
        p["team"] = "CHAOS" if p["team"] == "ORDER" else "ORDER"
    sw["allPlayers"] = sw["allPlayers"][5:] + sw["allPlayers"][:5]
    out["swapped"] = sw
    _ = names
    return out


FRAMES = {k: json.dumps(v).encode() for k, v in frames().items()}
REPLAY = {"time": 974.5, "paused": True, "speed": 1.0}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _send(self, body, status=200, ctype="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/liveclientdata/allgamedata":
            return self._send(FRAMES["f2"])
        if path.startswith("/frame/"):
            name = path[len("/frame/"):]
            if name == "loading":
                return self._send(b'{"errorCode":"RESOURCE_NOT_FOUND"}', 404)
            if name == "bad":
                return self._send(b"{not json", 200)
            if name in FRAMES:
                return self._send(FRAMES[name])
            return self._send(b"{}", 404)
        if path == "/replay/playback":
            return self._send(json.dumps(REPLAY).encode())
        self._send(b"{}", 404)

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(n) or b"{}")
        if self.path.split("?")[0] == "/replay/playback":
            if "time" in body:
                REPLAY["time"] = float(body["time"])
            return self._send(json.dumps(REPLAY).encode())
        self._send(b"{}", 404)


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18799
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
