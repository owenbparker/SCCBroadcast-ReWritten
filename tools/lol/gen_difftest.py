#!/usr/bin/env python3
"""Writes difftest/lol-*.json (the League HUD's difference tests). Run from
the repo: python3 tools/lol/gen_difftest.py"""

import base64
import json
import os

HERE = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
MOCK = {"cmd": ["{python}", "{here}/difftest/fixtures/lol/mock_liveclient.py", "18799"], "port": 18799}
CACHE = {"$copy": "difftest/fixtures/lol/ddragon_cache.json"}
IGNORE = ["updated_at", "game_time_age", "app.match_time.local.at", "app.match_time.local.age", "app.data_dir",
          "app.draft.age", "app.screen_gold.age", "app.update", "hud_id", "output_dir", "age", "preview.id"]
WHY = ("variables.game_time (companion): the game clock runs on between reads; engine_id: the GFX Engine's random ID; LOGO LEFT/RIGHT (settings): an uploaded logo's path is in the data folder; updated_at / game_time_age / *.age / match_time.local.at: times; app.data_dir, output_dir: each app's own "
       "temporary data folder; hud_id: a random ID made at the first start; app.update: the app's updater "
       "(scc_shared's, not the lolhud package's own)")


def b64(path):
    with open(os.path.join(HERE, path), "rb") as f:
        return base64.b64encode(f.read()).decode()


def cfg(**extra):
    c = {"api_url": "http://127.0.0.1:18799/frame/f2"}
    c.update(extra)
    return c


def scenario(name, steps, files=None, helper=MOCK, ignore=(), files_after=(), settle=None):
    sc = {"part": "lol", "port": 8777, "why_ignored": WHY, "ignore": IGNORE + list(ignore)}
    if helper:
        sc["helper"] = helper
    sc["files"] = {"lolhud/config.json": cfg(), "lolhud/output/ddragon_cache.json": CACHE}
    sc["files"].update(files or {})
    if settle:
        sc["settle"] = settle
    sc["steps"] = steps
    if files_after:
        sc["files_after"] = list(files_after)
    with open(os.path.join(HERE, "difftest", f"lol-{name}.json"), "w") as f:
        json.dump(sc, f, indent=2)
        f.write("\n")


def get(path, **k):
    return {"method": "GET", "path": path, **k}


def post(path, body=None, **k):
    s = {"method": "POST", "path": path, **k}
    if body is not None:
        s["body"] = body
    return s


# --- the pages, files and reading routes -----------------------------------------
scenario("pages", [
    {"sleep": 1.2},
    get("/", redirect=False, compare_headers=["Location"]),
    get("/control", compare="bytes"), get("/overlay", compare="bytes"), get("/start", compare="bytes"),
    get("/observer", compare="bytes"), get("/cam", compare="bytes"),
    get("/draft", compare="bytes"), get("/draft/", compare="bytes"), get("/draft?layout=lec", compare="bytes"),
    get("/draft?layout=scc27", compare="bytes"), get("/draft?layout=nope", compare="bytes"),
    get("/shell.css", compare="bytes"), get("/assets/hud_base.png", compare="bytes", compare_headers=["Content-Type"]),
    get("/draft/saira-condensed.woff2", compare="bytes", compare_headers=["Content-Type"]),
    get("/draft/amarurgt.ttf", compare="status", compare_headers=["Content-Type", "Content-Length"]),
    get("/profiles/scc-2026/bg_loop.mp4", compare="status", compare_headers=["Content-Type", "Content-Length", "Accept-Ranges"],
        max_bytes=1000),
    get("/profiles/scc-2026/bg_loop.mp4", headers={"Range": "bytes=100-199"}, compare="bytes",
        compare_headers=["Content-Range", "Content-Length"]),
    get("/profiles/scc-2026/bg_loop.mp4", headers={"Range": "bytes=-50"}, compare="bytes",
        compare_headers=["Content-Range", "Content-Length"]),
    get("/assets/hud_base.png", headers={"Range": "bytes=10-20"}, compare="bytes", compare_headers=["Content-Range"]),
    get("/assets/hud_base.png", headers={"Range": "bytes=999999999-"}, compare="bytes"),
    get("/nope.html"), get("/../config.json"), get("/%2e%2e/lolhud/config.json"),
    get("/api/state"), get("/api/engine"), get("/api/log?after=999999"),
    get("/hud.json"), get("/hud.csv", compare="text"), get("/hud.xml", compare="text"),
    get("/api/logos"), get("/api/profiles"), get("/api/profile"), get("/api/profile?id=scc-2026-static"),
    get("/api/profile?id=nope"), get("/api/sync", ignore=["now"]), get("/api/draft"),
    get("/api/companion", ignore=["variables.game_time"]), get("/api/companion/describe"),
    get("/api/observer/check?url="), get("/api/observer/check?url=127.0.0.1:1"),
    get("/api/observer/check?url=http://127.0.0.1:8777"),
    get("/api/observer/check?url=x", client="lan"), get("/api/observer/find", client="lan"),
    get("/api/state", client="lan"),
    {"method": "OPTIONS", "path": "/api/cam/poll", "compare": "status",
     "compare_headers": ["Access-Control-Allow-Origin", "Access-Control-Allow-Methods", "Access-Control-Allow-Headers",
                         "Access-Control-Allow-Private-Network"]},
    get("/api/appearance"), get("/api/start-pick"),
], files={"lolhud/config.json": cfg(allow_network=True)})

# --- settings ------------------------------------------------------------------------
LOGO = b64("difftest/fixtures/builder/logo.png")
scenario("settings", [
    {"sleep": 1.2},
    post("/api/config", {"left": {"name": "Saints", "tricode": "SCS", "wins": 1}, "gold_decimals": 2, "decimal_separator": ","}),
    post("/api/config", {"unknown_key": {"kept": True}, "poll_interval": 0.5}),
    post("/api/config", "not json", headers={"Content-Type": "application/json"}),
    post("/api/sponsor", {"filename": "a b.png", "data": LOGO}),
    post("/api/sponsor", {"filename": "a b.png", "data": LOGO}),
    post("/api/sponsor", {"filename": "x.exe", "data": LOGO}), post("/api/sponsor", {"filename": "x.png"}),
    post("/api/sponsor", {"filename": "y.png", "data": "!!!"}),
    post("/api/sponsors", {"sponsors": ["sponsors/a_b.png", "sponsors/nope.png", "sponsors/a_b-2.png"], "seconds": 90}),
    post("/api/sponsors", {"sponsors": [], "seconds": "x"}), post("/api/sponsors", {"sponsors": []}),
    post("/api/logo", {"side": "left", "filename": "../evil logo.png", "data": LOGO}),
    post("/api/logo", {"side": "right", "filename": "x.gif", "data": LOGO}), post("/api/logo", {"filename": "x.png", "data": LOGO}),
    get("/api/logos"), get("/assets/logos/evil_logo.png", compare="bytes"),
    post("/api/mode", {"mode": "nope"}), post("/api/mode", {}), post("/api/mode", {"mode": "live", "speed": "x"}),
    post("/api/mode", {"mode": "live"}),
    post("/api/open", {"folder": "nope"}), post("/api/open", {}),
    post("/api/animation/preview", {"name": "first_blood", "side": "left"}, ignore=["preview.id"]),
    post("/api/animation/preview", {"name": "nope", "side": "left"}),
    post("/api/role", {"role": "gfx"}), post("/api/role", {"role": "nope"}), post("/api/role", {"role": None}),
    post("/api/role", {"role": "gfx"}),
    post("/api/teams/swap", {}), post("/api/update/check", {}),
    post("/api/overlay-window", {"open": True}),
    post("/api/screen-gold/test", {}), post("/api/cams/test", {}),
    post("/api/nope", {}), post("/api/config", {"x": 1}, client="lan"),
    post("/api/media?filename=loop.mp4", "0123456789"), post("/api/media?filename=loop.mp4&for=draft", "abcdef"),
    post("/api/media?filename=loop.exe", "0123456789"), post("/api/media?filename=empty.mp4", ""),
    get("/media/loop.mp4", compare="bytes"),
    post("/api/profiles/delete", {"id": "scc-2026"}), post("/api/profiles/delete", {"id": "nope"}),
    post("/api/profiles/delete", {}),
    post("/api/profiles/font", {"id": "nope", "filename": "x.ttf", "data": LOGO}),
    post("/api/profiles/import", {"name": "Red", "filename": "red.psd", "data": b64("difftest/fixtures/builder/red.psd")},
         ignore=["report.id", "config.profile", "profiles_version"]),
    post("/api/profiles/import", {"name": "Bad", "filename": "bad.psd", "data": LOGO}),
    post("/api/profiles/import", {"name": "Bad", "filename": "bad.txt", "data": LOGO}),
    get("/api/profiles", ignore=["*.id"]),
    post("/api/network", {"enabled": True}), get("/api/state", client="lan"),
    post("/api/network", {"enabled": False}),
], files_after=["lolhud/config.json", "lolhud/sponsors/a_b.png", "lolhud/sponsors/a_b-2.png", "lolhud/logos/evil_logo.png",
                "lolhud/media/loop.mp4", "lolhud/output/hud.json"], ignore=["LOGO LEFT", "LOGO RIGHT"])

# --- the draft and fearless ---------------------------------------------------------
def pick(cell, champ, s1=4, s2=14, name=""):
    return {"cell": cell, "champion": champ, "name": name or f"P{cell}", "spell1": s1, "spell2": s2,
            "position": "", "active": False, "locked": True}


def draft(picks_blue, picks_red, bans=(0, 0)):
    return {"active": True, "phase": "FINALIZATION", "timer_left": 10, "timer_infinite": False, "turn": "",
            "blue": {"picks": [pick(i, c) for i, c in enumerate(picks_blue)], "bans": [{"champion": bans[0], "active": False}]},
            "red": {"picks": [pick(5 + i, c) for i, c in enumerate(picks_red)], "bans": [{"champion": bans[1], "active": False}]}}


BLUE, RED = [62, 103, 145, 254, 111], [516, 150, 268, 222, 497]
scenario("draft", [
    {"sleep": 1.2},
    get("/api/draft"),
    post("/api/fearless/record", {}),
    post("/api/draft/ingest", {"draft": draft([62, 0, 0, 0, 0], [0] * 5, (157, 238))}),
    get("/api/draft"), get("/api/draft/", compare="status"),
    post("/api/draft/ingest", {"draft": draft(BLUE, RED, (157, 238))}),
    get("/api/draft"),
    post("/api/draft/ingest", {"draft": None}),
    get("/api/state", ignore=["app.draft.reader"]),
    post("/api/draft/ingest", {"draft": draft(BLUE, RED, (157, 238))}),
    post("/api/fearless/record", {}),
    post("/api/draft/ingest", {"draft": "nope"}),
    post("/api/draft/ingest", {"draft": draft([0] * 5, [0] * 5)}),
    post("/api/config", {"draft": {"delay_on": True, "delay": 30, "layout": "lec", "coach_left": "Coach"},
                         "fearless": {"show": False}, "swap_sides": True}),
    get("/api/draft"),
    post("/api/config", {"draft": {"delay_on": False, "layout": "zzz"}}),
    get("/api/draft"), get("/draft", compare="bytes"),
    post("/api/draft/ingest", {"draft": draft(RED, BLUE)}), post("/api/draft/ingest", {"draft": None}),
    get("/api/state", ignore=["app.draft.reader"]),
    post("/api/fearless/remove", {"index": "x"}), post("/api/fearless/remove", {"index": -1}),
    post("/api/config", {"left": {"wins": 1}}), post("/api/config", {"left": {"wins": 0}, "right": {"wins": 0}}),
    post("/api/fearless/clear", {}),
    post("/api/draft/logo", {"filename": "cup.png", "data": LOGO}), post("/api/draft/logo", {"filename": "cup.bmp", "data": LOGO}),
    post("/api/draft/logo", {"filename": "cup.png"}),
    post("/api/draft/demo", {"on": False}),
    get("/api/draft"),
], files_after=["lolhud/config.json", "lolhud/logos/cup.png"], ignore=["app.draft.reader"])

# --- player cams -------------------------------------------------------------------
scenario("cams", [
    {"sleep": 1.5},
    post("/api/cam/poll", {"id": "camA", "seat": "left-1", "claim": True, "label": "Cam A", "wait": 0}),
    post("/api/cam/poll", {"id": "camB", "riot_id": "DSG Aelune#NA1", "label": "Cam B", "wait": 0}),
    post("/api/cam/poll", {"id": "camC", "seat": "left-9", "wait": 0}),
    post("/api/cam/poll", {"id": "", "wait": 0}),
    post("/api/cam/poll", {"id": "ov1", "wait": "x"}),
    post("/api/cam/poll", {"id": "ov1", "wait": 0}, client="lan"),
    post("/api/cam/send", {"to": "camA", "from": "ov1", "data": {"sdp": "x"}}),
    post("/api/cam/poll", {"id": "camA", "seat": "left-1", "wait": 0}, ignore=["messages.*.ip"]),
    post("/api/cam/list", {}),
    post("/api/cams/focus", {"focus": {"left": 2, "right": 9}, "seen": [{"side": "left", "slot": 2}]}),
    get("/api/state", ignore=["cams.director.age"]),
    post("/api/teams/swap", {}),
    post("/api/cam/list", {}),
    post("/api/cam/poll", [1]), post("/api/cam/send", "x", headers={"Content-Type": "application/json"}),
    post("/api/config", {"cams": {"pin": {"left": 3}, "auto": False}}),
    get("/api/state", ignore=["cams.director.age"]),
], files={"lolhud/config.json": cfg(allow_network=True)})

# --- Companion ------------------------------------------------------------------------
scenario("companion", [
    {"sleep": 1.5},
    get("/api/companion"), get("/api/companion/describe"),
    post("/api/companion", {"action": "toggle", "id": "cams_on"}),
    post("/api/companion", {"action": "off", "id": "timers_auto"}),
    post("/api/companion", {"action": "on", "id": "draft_delay"}),
    post("/api/companion", {"action": "toggle", "id": "nope"}),
    post("/api/companion", {"action": "toggle", "id": "hud_on_game"}),
    post("/api/companion", {"action": "set", "id": "bg_speed", "value": 5}),
    post("/api/companion", {"action": "adjust", "id": "bg_brightness", "value": -0.25}),
    post("/api/companion", {"action": "adjust", "id": "timers_auto_count", "value": 0.6}),
    post("/api/companion", {"action": "set", "id": "bg_speed", "value": "x"}),
    post("/api/companion", {"action": "set", "id": "nope"}),
    post("/api/companion", {"action": "run", "id": "preview_fb_right"}, ignore=["*.id"]),
    post("/api/companion", {"action": "run", "id": "sync_gfx"}),
    post("/api/companion", {"action": "run", "id": "nope"}),
    post("/api/companion", {"action": "nope"}),
    post("/api/companion", {"action": "toggle", "id": "cams_on"}, client="lan"),
    post("/api/companion/network", {"enabled": True}),
    post("/api/companion", {"action": "toggle", "id": "cams_on"}, client="lan"),
    post("/api/companion/network", {"enabled": False}),
], files_after=["lolhud/config.json"], ignore=["variables.game_time"])

# --- match time -----------------------------------------------------------------------
scenario("sync", [
    {"sleep": 1.5},
    get("/api/sync", ignore=["now"]),
    post("/api/sync", {"time": 120, "scope": "gfx"}),
    get("/api/sync", ignore=["now", "command.issued"]),
    post("/api/sync", {"time": "x"}),
    {"sleep": 1.3},
    get("/api/state"),
    post("/api/match/sync-all", {}),
    {"sleep": 1.3},
    post("/api/match/sync-gfx", {}),
    post("/api/role", {"role": "observer"}),
    post("/api/match/sync-gfx", {}),
    post("/api/match/sync-all", {}),
    post("/api/role", {"role": "gfx"}),
    {"sleep": 1.2},
    get("/api/state"),
    get("/api/sync", ignore=["now", "command.issued"]),
])

# --- the GFX Engine -------------------------------------------------------------------
ENGINE = {"cmd": ["{python}", "{py_app}/SCCBroadcastEngine.py", "--part", "engine"], "port": 18796,
          "files": {"gfxengine/settings.json": {"http_port": 18796, "allow_network": False, "require_key": False}}}
scenario("engine", [
    {"sleep": 1.0},
    get("/api/engine"),
    post("/api/engine/use-global", {}),
    post("/api/engine/connect", {"url": "http://127.0.0.1:1"}),
    post("/api/engine/connect", {"url": "http://127.0.0.1:18796"}, ignore=["engine_id", "*.engine_id", "name", "*.name"]),
    {"sleep": 2.5},
    get("/api/engine", ignore=["engine_id", "*.engine_id", "name", "last_sent", "*.last_sent"]),
    post("/api/engine/use-global", {}, ignore=["engine_id", "*.engine_id"]),
    get("/api/state", ignore=["config.gfx_engine"]),
    post("/api/teams/swap", {}, ignore=["config.gfx_engine"]),
    {"sleep": 1.0},
    post("/api/engine/disconnect", {}, ignore=["engine_id", "*.engine_id", "name"]),
    post("/api/engine/nope", {}),
    get("/api/engine", ignore=["engine_id"]),
], helper=ENGINE, files={"lolhud/config.json": {"api_url": "http://127.0.0.1:1/liveclientdata/allgamedata",
                                               "left": {"name": "Saints", "tricode": "SCS"}}},
   ignore=["LOGO LEFT", "LOGO RIGHT", "engine_id"], files_after=["lolhud/config.json"])
print("written")

# --- the rest: the draft reader and demo, time control, the demo game, fonts --------
scenario("more", [
    {"sleep": 1.2},
    post("/api/draft/read", {"enabled": True}, ignore=["app.draft.reader"]),
    {"sleep": 0.5},
    post("/api/draft/read", {"enabled": False}),
    post("/api/draft/demo", {"on": True}, compare="status"),
    {"sleep": 1.5},
    get("/api/draft", compare="status"),
    get("/api/companion", ignore=["variables.game_time"]),
    post("/api/companion", {"action": "run", "id": "draft_demo"}, ignore=["variables.game_time"]),
    post("/api/draft/demo", {"on": False}),
    get("/api/draft"),
    post("/api/match/enable", {}),
    post("/api/companion", {"action": "run", "id": "enable_time_control"}, ignore=["variables.game_time"]),
    post("/api/companion", {"action": "run", "id": "sync_all"}, ignore=["variables.game_time"]),
    post("/api/companion", {"action": "run", "id": "draft_read"}, ignore=["variables.game_time"]),
    post("/api/companion", {"action": "run", "id": "draft_read"}, ignore=["variables.game_time"]),
    get("/api/observer/find"),
    post("/api/profiles/import", {"filename": "red.psd", "data": b64("difftest/fixtures/builder/red.psd")},
         ignore=["profiles_version"]),
    post("/api/profiles/font", {"id": "red", "filename": "Saira Condensed.woff2",
                                "data": b64("difftest/fixtures/lol/font.woff2")}, ignore=["profiles_version"]),
    post("/api/profiles/font", {"id": "red", "filename": "x.txt", "data": LOGO}),
    get("/api/profile?id=red"), get("/api/profiles"),
    post("/api/profiles/delete", {"id": "red"}, ignore=["profiles_version"]),
    get("/api/profiles"),
    post("/api/mode", {"mode": "demo", "speed": 4}, compare="status"),
    get("/api/state", ignore=["fields", "detail", "cams"]),
    post("/api/mode", {"mode": "live"}),
], files_after=["lolhud/config.json"])
print("written more")
