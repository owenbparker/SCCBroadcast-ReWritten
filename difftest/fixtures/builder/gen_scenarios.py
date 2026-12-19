import json, os
OUT = "/home/user/wt/import/difftest/"
FX = "difftest/fixtures/builder/"
seed = json.load(open(OUT + "fixtures/builder/seed-hud.json"))
H = "hseed00001"
CFG = {"http_port": 8800, "engine_url": "http://127.0.0.1:9"}
def files(extra=None, cfg=None):
    f = {"hudbuilder/config.json": dict(CFG, **(cfg or {})),
         f"hudbuilder/huds/{H}/hud.json": seed,
         f"hudbuilder/huds/{H}/assets/logo.png": {"$copy": FX + "logo.png"}}
    f.update(extra or {})
    return f
COMMON_IGNORE = ["app.data_dir", "data_dir", "updated", "*.updated", "time", "lines.*.time", "lines.*.id"]
def G(path, **k): return dict(method="GET", path=path, **k)
def P(path, body=None, **k):
    d = dict(method="POST", path=path, **k)
    if body is not None: d["body"] = body
    return d
def write(name, why, steps, extra_files=None, cfg=None, ignore=(), files_after=(), **kw):
    sc = {"part": "builder", "port": 8800, "why_ignored": why, "files": files(extra_files, cfg),
          "ignore": COMMON_IGNORE + list(ignore), "steps": steps}
    if files_after: sc["files_after"] = list(files_after)
    sc.update(kw)
    json.dump(sc, open(OUT + f"builder-{name}.json", "w"), indent=1)

WHY = ("data_dir: each app's own temp data folder; updated: save times; lines.*.time/id: log times and counts "
       "(the Python logs more lines at start)")

write("pages", WHY, [
    G("/", compare="bytes"), G("/app", compare="bytes"), G("/editor", compare="bytes"),
    G("/runtime.js", compare="bytes"), G("/editor.js", compare="status"), G("/app.css", compare="status"),
    G("/fonts/Inter.ttf", compare="status"), G("/assets/app_icon.png", compare="bytes"),
    G("/hudedit-presets/sakura-val/roundwin-sakura.png", compare="status"),
    G("/nothing.html"), G("/../config.py"), G("/%2e%2e/hudbuilder/app.py"),
    G(f"/hud/{H}", compare="bytes"), G(f"/control/{H}", compare="bytes"),
    G("/hud/hnothere1"), G("/control/hnothere1"), G("/hud/ab"),
    G(f"/huds/{H}/assets/logo.png", compare="bytes", compare_headers=["Content-Type", "Cache-Control", "Access-Control-Allow-Origin"]),
    G(f"/huds/{H}/fonts/BebasNeue.ttf", compare="status", compare_headers=["Content-Type"]),
    G(f"/huds/{H}/runtime.js", compare="bytes"),
    G(f"/huds/{H}/assets/nothing.png"), G(f"/huds/{H}/assets/../hud.json"), G(f"/huds/{H}/assets/%2e%2e/hud.json"),
    G(f"/huds/{H}/nothing.js"), G("/huds/hnothere1/assets/logo.png"), G(f"/huds/{H}/sysfonts/nothing.ttf"),
    G("/api/appearance"), P("/api/appearance", {"look": "glass", "accent": "#FF9F0A"}), G("/api/appearance"),
    P("/api/appearance", {"look": "nope", "accent": "red"}), P("/api/appearance", "not json"),
    P("/api/appearance", {"look": "daylight"}, client="lan"),
    {"method": "OPTIONS", "path": "/api/huds", "compare": "status",
     "compare_headers": ["Access-Control-Allow-Origin", "Access-Control-Allow-Methods", "Access-Control-Allow-Headers"]},
    G("/api/state", compare_headers=["Cache-Control", "Access-Control-Allow-Origin"]),
], cfg={"allow_network": True}, files_after=["hudbuilder/appearance.json"])

gone = dict(seed, id="hgone00001", name="Old bug", game="cod")
TRASH = {"hudbuilder/huds-deleted/hgone00001-1797000000000/hud.json": gone,
         "hudbuilder/huds-deleted/hgone00001-1797000000000/deleted.json": {"id": "hgone00001", "name": "Old bug", "game": "cod", "deleted": 1797000000.5},
         "hudbuilder/huds-deleted/hbroke0001-1797000000001/deleted.json": "not json"}
NEW = ["id", "group", "tid", "src", "assets", "deleted"]
WHY2 = WHY + ("; id/group/tid/src/assets/deleted in steps that make a HUD: new random ids (and folders named after them, "
              "deletion times)")
H2 = f"/api/huds/{H}"
write("huds", WHY2, [
    G("/api/state"),
    G(H2), G("/api/huds/hnothere1"), G("/api/huds/AB"),
    P("/api/huds", {"name": "Live", "template": "scorebug"}, ignore=NEW),
    P("/api/huds", {}, ignore=NEW),
    P("/api/huds", {"name": "  Live  ", "game": "lol", "template": "nope"}, ignore=NEW),
    P("/api/huds", {"name": 12345, "game": "nope"}, ignore=NEW),
    P("/api/huds", "not json"),
    P("/api/huds", "", ignore=NEW),
    P(H2 + "/values", {"values": {"left score": "3", "Round label": "Round 2", "Left colour": "#ABCDEF"}}),
    P(H2 + "/values", {"values": {"Nope": "1"}}),
    P(H2 + "/values", {"values": {"Left score": "abc"}}),
    P(H2 + "/values", {}),
    P("/api/huds/hnothere1/values", {"values": {}}),
    P(H2 + "/shown", {"shown": False}), P(H2 + "/shown", {"shown": "yes"}), P(H2 + "/shown", {}),
    P(H2 + "/reset", {}),
    P(H2 + "/values", {"values": {"Right score": 2}}, client="lan"),
    P("/api/huds", {"name": "From LAN"}, client="lan"),
    P(H2 + "/save", {"name": "Renamed", "game": "rl", "layers": [{"id": "lnew1", "type": "text", "name": "T", "text": "{{HUD!Right score}}"}],
                     "vars": [{"name": "Right score", "kind": "number", "value": "0"}, {"name": "Extra", "kind": "choice", "value": "a", "options": ["a", "b"]}],
                     "extra_key": {"kept": True}}),
    P(H2 + "/save", {"vars": [{"name": "X"}, {"name": "x"}]}),
    P(H2 + "/save", {"vars": [{"name": "", "kind": "text"}]}),
    P(H2 + "/save", {"vars": [{"name": "Y", "kind": "weird"}]}),
    P(H2 + "/save", {"layers": "nope"}),
    P("/api/huds/hnothere1/save", {"layers": []}),
    G(H2),
    G(H2 + "/export", compare="status", compare_headers=["Content-Type", "Content-Disposition"]),
    G("/api/huds/hnothere1/export"),
    P(H2 + "/asset?name=logo.png", body_file=FX + "logo.png"),
    P(H2 + "/asset?name=logo.png", body_file=FX + "red.psd"),
    P(H2 + "/asset", body_file=FX + "logo.png"),
    P(H2 + "/asset?name=evil.exe", "MZ"),
    P(H2 + "/asset?name=../../x.png", body_file=FX + "logo.png"),
    P("/api/huds/hnothere1/asset?name=a.png", body_file=FX + "logo.png"),
    P(H2 + "/import-design?name=bug.fig", body_file=FX + "bug.fig", ignore=["id", "group"]),
    P(H2 + "/import-design?name=red.psd", body_file=FX + "red.psd", ignore=["id", "group"]),
    P(H2 + "/import-design?name=bug.sccgfx", body_file=FX + "bug.sccgfx", ignore=["id", "group"]),
    P(H2 + "/import-design?name=x.fig", "not a fig"),
    P(H2 + "/import-design?name=x.psd", "not a psd"),
    P(H2 + "/import-design?name=x.txt", "hello"),
    P(H2 + "/import-design", "not a zip"),
    P("/api/huds/hnothere1/import-design?name=bug.fig", body_file=FX + "bug.fig", ignore=["id", "group"]),
    P("/api/huds/hnothere1/import-design?name=red.psd", body_file=FX + "red.psd"),
    P("/api/import?name=share.scchud", body_file=FX + "share.scchud", ignore=NEW),
    P("/api/import", body_file=FX + "share.scchud", ignore=NEW),
    P("/api/import?name=bug.fig", body_file=FX + "bug.fig", ignore=NEW),
    P("/api/import?name=red.psd", body_file=FX + "red.psd", ignore=NEW),
    P("/api/import?name=broken.fig", "nope"),
    P("/api/import", "not a zip"),
    G("/api/state", ignore=NEW),
    P(H2 + "/duplicate", {"name": "Renamed copy"}, ignore=NEW),
    P(H2 + "/duplicate", {}, ignore=NEW),
    P("/api/huds/hnothere1/duplicate", {}),
    P(H2 + "/delete", {}),
    P(H2 + "/delete", {"confirm": "wrong"}),
    P("/api/huds/hnothere1/delete", {"confirm": "x"}),
    P(H2 + "/delete", {"confirm": "  RENAMED "}, ignore=NEW),
    G(H2),
    P("/api/huds/undelete", {"tid": "hgone00001-1797000000000"}, ignore=["updated", "*.id", "tid", "src", "assets", "deleted"]),
    P("/api/huds/undelete", {"tid": "../../etc-1234567890"}),
    P("/api/huds/undelete", {}),
    P("/api/huds/undelete", {"tid": "hbroke0001-1797000000001"}),
    G("/api/hudsgone00001"),
    G("/api/huds/hgone00001"),
    P("/api/nothing", {}), P("/api/nothing", "not json"),
    G("/api/state", ignore=NEW),
], extra_files=TRASH, cfg={"allow_network": True},
   files_after=["hudbuilder/huds/hgone00001/hud.json", "hudbuilder/huds-deleted/hbroke0001-1797000000001/deleted.json"])

write("settings", WHY + "; the update block's check/install state is the same stub in both", [
    G("/api/state"),
    P("/api/network", {"on": True}), {"sleep": 0.5},
    G("/api/state", client="lan"),
    P(H2 + "/values", {"values": {"Left score": "1"}}, client="lan"),
    P("/api/network", {"on": True}, client="lan"),
    P("/api/network", {"on": 0}), {"sleep": 0.5},
    G("/api/state"),
    P("/api/network", "not json"),
    P("/api/engine", {"url": "http://[bad"}),
    P("/api/engine", {"url": "localhost:9"}),
    P("/api/engine", {"url": "  http://127.0.0.1:9/  "}),
    P("/api/engine", {"url": "ftp://x"}),
    P("/api/engine", {"url": "LOCALHOST:9/"}),
    P("/api/update/check", {}),
    P("/api/update/install", {}),
    P("/api/update/rollback", {}),
    P("/api/update/nothing", {}),
    G("/api/log", ignore=["lines"]),
    G("/api/log?after=999999"),
], files_after=["hudbuilder/config.json"],
   not_compared=("POST /api/engine {url: 5} and GET /api/log?after=abc: the Python request handler fails (no reply at all); "
                 "the Rust answers 400 (engine, nothing saved) / the whole log"))

steps = [G(f"/api/gamedata/{g}") for g in ["lol", "valorant", "cod", "rl", "smash", "overwatch", "r6", "other", "nope"]]
steps += [G("/api/gamedata/"), G("/api/gamedata/a-b"),
          G("/api/game-huds"), G("/api/game-huds?game=lol"), G("/api/game-huds?game=valorant"), G("/api/game-huds?game=nope"),
          P("/api/game-huds/copies", {"part": "nope"}), P("/api/game-huds/copies", {}),
          P("/api/game-huds/copies", {"part": "r6", "action": "make", "base": "r6-x"}),
          P("/api/game-huds/copies", "not json"),
          G(H2 + "/stream", max_bytes=13, compare="text", compare_headers=["Content-Type", "Cache-Control", "Access-Control-Allow-Origin"]),
          G("/api/huds/hnothere1/stream"),
          ]
write("gamedata", WHY + "; the game HUDs aren't running (their copies are tested in the crate's hudedit tests)", steps)
