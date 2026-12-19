# Writes difftest/builder-*.json (python3 difftest/fixtures/builder/gen_scenarios.py). The fixtures beside it were made
# by the Python tests (test_hud_builder._fig_file, a psd-tools PSD, pack.export of the scorebug template).
import json, os
OUT = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "")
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

# --- hudedit: what every game HUD serves (hudbuilder.hudedit behind a tiny server on 8786) ----------
E = "game/hud-edits/"
HF = {
    E + "copies.json": {"copies": [
        {"id": "abcd1234", "base": "val-scc2027", "name": "Sakura Class", "path": "/overlay?design=scc2027", "created": 1797000000.0},
        {"id": "beef5678", "base": "val-scc2027", "name": "Spare", "path": "/overlay?design=scc2027", "created": 1797000001.0},
        {"id": "nothex!!", "base": "x", "name": "bad"}]},
    E + "val-scc2027.json": {"rev": 2, "saved": 1797000000.0, "rules": {"#top": {"x": 10, "color": "#fff", "bad": 1}},
                              "added": [{"id": "a1", "type": "box", "x": 5}], "fonts": [], "settings": {"look": "dark"}},
    E + "history/val-scc2027/000001.json": {"rev": 1, "saved": 1796000000.0, "rules": {"#old": {"hide": True}}, "added": [], "fonts": [], "settings": {}},
    E + "deleted/cafe0001-1797000000000/copy.json": {"id": "cafe0001", "base": "lol-overlay:scc-2026", "name": "Old", "path": "/overlay?profile=scc-2026",
                                                      "created": 1, "deleted": 1797000000.0},
    E + "deleted/cafe0001-1797000000000/edits.json": {"rev": 3, "saved": 1, "rules": {"#a": {"op": 0.5}}, "added": [], "fonts": [], "settings": {}},
    "game/hud-builder/config.json": {"http_port": 8810},
    "game/hud-builder/huds/hcustom001/hud.json": dict(seed, id="hcustom001", name="My val HUD"),
}
HOST = {"part": "hudedit", "port": 8786,
        "python_cmd": ["{python}", "{here}/difftest/hosts/hudedit_host.py", "{py_app}", "8786"],
        "rust_cmd": ["{here}/target/debug/examples/hudedit_host", "8786"],
        "needs": "cargo build -p scc-hudbuilder --example hudedit_host (the Rust side)"}
WHYE = ("saved/created/deleted: save times; tid: deletion time; id in a step that makes a copy: a new random id; "
        "error of a missing version: names the temp data folder")
VS = "val-scc2027"
steps = [
    G("/hudedit.js", compare="bytes", compare_headers=["Content-Type", "Cache-Control", "Access-Control-Allow-Origin"]),
    G("/hudedit/picker.js", compare="bytes", compare_headers=["Content-Type"]),
    G("/hudedit/ping", compare_headers=["Cache-Control"]),
    G(f"/hudedit/edits?design={VS}"), G(f"/hudedit/edits?design={VS}&rev=2"), G(f"/hudedit/edits?design={VS}&rev=x"),
    G(f"/hudedit/edits?design=VAL-SCC2027"), G("/hudedit/edits?design=bad%20key!"), G("/hudedit/edits"),
    G(f"/hudedit/edits?design={VS}&live=1"),
    G(f"/hudedit/edits?design={VS}.cabcd1234"),
    G("/hudedit/live"), G("/hudedit/live?game=valorant"), G("/hudedit/live?game=lol"),
    G("/hudedit/copies"), G(f"/hudedit/history?design={VS}"), G("/hudedit/history?design=nothing"), G("/hudedit/history"),
    G("/hudedit/asset/0123456789abcdef.png"), G("/hudedit/asset/../copies.json"), G("/hudedit/nothing"),
    G("/overlay"), {"method": "PUT", "path": "/hudedit/ping"},
    P("/hudedit/upload?name=logo.png", body_file=FX + "logo.png"),
    P("/hudedit/upload?name=LOGO.PNG", body_file=FX + "logo.png"),
    G("/hudedit/asset/" + __import__("hashlib").sha1(open(OUT + "fixtures/builder/logo.png", "rb").read()).hexdigest()[:16] + ".png",
      compare="bytes", compare_headers=["Content-Type", "Cache-Control"]),
    P("/hudedit/upload?name=evil.exe", "MZ"), P("/hudedit/upload?name=a.png", ""), P("/hudedit/upload", "x"),
    P("/hudedit/save", {"design": VS, "edits": {"rules": {"#top": {"x": 12.34567, "hide": True, "font": "Inter", "case": "upper"},
                                                      "bad{sel": {"x": 1}, "#ok": {"nothing": 1}},
                                            "added": [{"id": "t1", "type": "text", "text": "Hi", "x": 1e7, "y": 3}, {"id": "BAD", "type": "box"}],
                                            "fonts": [{"family": "Bebas", "file": "0123456789abcdef.ttf"}, {"family": "x;y", "file": "a.ttf"}],
                                            "settings": {"look": "light", "n": 3, "BAD KEY": 1, "s": "no;way"}}, "base_rev": 2},
      ignore=["saved"]),
    P("/hudedit/save", {"design": VS, "edits": {}, "base_rev": 0}),
    P("/hudedit/save", {"design": VS, "edits": {}, "base_rev": "x"}),
    P("/hudedit/save", {"design": "Bad Key!", "edits": {}}),
    P("/hudedit/save", {"design": "cod-new", "edits": "nope"}, ignore=["saved"]),
    P("/hudedit/save", [1, 2]), P("/hudedit/save", "not json"),
    G(f"/hudedit/history?design={VS}", ignore=["saved"]),
    P("/hudedit/restore", {"design": VS, "version": 1}, ignore=["saved"]),
    P("/hudedit/restore", {"design": VS, "version": 99}, ignore=["error"]),
    P("/hudedit/restore", {"design": VS, "version": "x"}),
    P("/hudedit/copies", {"action": "make", "base": VS, "path": "/overlay?design=scc2027", "name": "  New   one "},
      ignore=["id", "created"]),
    P("/hudedit/copies", {"action": "make", "base": VS, "path": "/overlay?hudcopy=1"}),
    P("/hudedit/copies", {"action": "make", "base": VS, "path": "javascript:x"}),
    P("/hudedit/copies", {"action": "rename", "id": "beef5678", "name": "Renamed spare"}),
    P("/hudedit/copies", {"action": "rename", "id": "00000000", "name": "x"}),
    P("/hudedit/copies", {"action": "delete", "id": "beef5678", "confirm": "nope"}),
    P("/hudedit/copies", {"action": "delete", "id": "beef5678", "confirm": " renamed SPARE"}),
    P("/hudedit/copies", {"action": "undelete", "tid": "cafe0001-1797000000000"}),
    P("/hudedit/copies", {"action": "undelete", "tid": "cafe0001-1797000000000"}),
    P("/hudedit/copies", {"action": "undelete", "tid": "../x"}),
    P("/hudedit/copies", {"action": "apply", "id": "abcd1234"}),
    P("/hudedit/copies", {"action": "live", "base": VS, "id": "abcd1234"}),
    G(f"/hudedit/edits?design={VS}&live=1", ignore=["saved"]),
    G(f"/hudedit/edits?design={VS}&live=1&served={VS}.cabcd1234&rev=2"),
    P("/hudedit/copies", {"action": "live", "base": VS, "id": "00000000"}),
    P("/hudedit/copies", {"action": "live", "custom": {"src": "embed", "id": "hcustom001", "name": "My val HUD", "port": 8810}}),
    G("/overlay", redirect=False, compare_headers=["Location", "Cache-Control"]),
    G("/overlay", redirect=False, compare_headers=["Location"], headers={"Host": "192.168.1.50:8786"}),
    G("/overlay?design=scc2027"),
    G("/hudedit/live?game=valorant", ignore=["copies.*.id"]),
    P("/hudedit/copies", {"action": "live", "custom": {"src": "web", "id": "hcustom001", "port": 8810}}),
    P("/hudedit/copies", {"action": "live", "custom": None}),
    P("/hudedit/copies", {"action": "nope"}), P("/hudedit/copies", {}),
    P("/hudedit/copies", {"action": "rename", "id": "abcd1234", "name": "x"}, client="lan"),
    G("/hudedit/copies", ignore=["deleted", "copies.*.id"]),
]
sc = dict(HOST, why_ignored=WHYE + "; copies.*.id after the copy made with a random id",
          files=HF, ignore=["saved", "created", "deleted", "tid", "copies.1.id"], steps=steps,
          files_after=[E + "copies.json", E + "live.json", E + "presets.json", E + f"{VS}.json", E + f"{VS}.cabcd1234.json",
                       E + "lol-overlay~scc-2026.ccafe0001.json", E + "cod-new.json", E + f"history/{VS}/000002.json"])
json.dump(sc, open(OUT + "builder-hudedit.json", "w"), indent=1)

# Needs a GFX Engine on 18782 (run one first: see "needs").
write("engine", WHY + "; feeds.*.age: seconds since the game HUD last sent", [
    {"sleep": 2.5},
    G("/api/state"),
    G(H2),
    G(H2.replace("/api/huds/", "/api/huds/") + "/stream", max_bytes=13, compare="text"),
    G("/api/state"),
], cfg={"engine_url": "http://127.0.0.1:18782"},
   not_compared=("POST /api/engine while connected: the Python hangs (closing the stream from another thread blocks "
                 "on the reading one) and the request times out; the Rust reconnects and answers"),
   ignore=["app.engine.feeds.*.age"],
   needs=("a League HUD feed posted to /api/ingest every second (or not) and a GFX Engine on port 18782: SCCBE_DATA=<tmp> python SCCBroadcastEngine.py --part engine with "
          "<tmp>/gfxengine/settings.json = {\"http_port\": 18782}"))
