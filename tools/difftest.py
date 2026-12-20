#!/usr/bin/env python3
"""Differential test: the same HTTP requests to a part of the Python app
(owenbparker/SCCBroadcastEngine) and to its Rust port, replies and saved
files compared.

    python3 tools/difftest.py difftest/eafc.json            # one scenario
    python3 tools/difftest.py difftest/*.json               # every scenario
    options: --py-app PATH (SCCBE checkout, default ../sccbroadcastengine)
             --python PATH (a Python with the app's packages, default /home/user/pyenv/bin/python or python3)
             --rust-bin PATH (default target/debug/SCCBroadcastEngine)
             --keep (leave the data folders in /tmp)  -v (print every reply)

Each part runs as its own program (`--part KEY`, both apps have it) with a
fresh data folder made from the scenario's "files", one app after the other
(they use the same port). A scenario:

    {
      "part": "eafc",                       # the part's key (sccbe/parts.py)
      "port": 8789,                         # where it answers
      "files": {"eafchud/config.json": {...}, "shell/browser-control.json": {...}},
                                            # put in the data folder first (JSON values are
                                            # written as JSON, strings as text)
      "ignore": ["updated_at", "*.time"],   # keys never compared (dotted paths, * = any key/index)
      "steps": [
        {"method": "GET", "path": "/api/state"},
        {"method": "POST", "path": "/api/name", "body": {"side": "left", "name": "Bo"},
         "ignore": ["version"], "client": "lan"},     # client "lan": sent from this PC's LAN address
        {"method": "GET", "path": "/control", "compare": "status"},   # only the status (+ type)
        {"method": "GET", "path": "/", "redirect": false, "compare_headers": ["Location"]},
                                            # a redirect itself (not followed), and headers compared
        {"method": "POST", "path": "/api/upload", "body_file": "difftest/fixtures/x.png"},
                                            # raw bytes from a file (relative to this repo)
        {"sleep": 0.5},
        {"method": "POST", "path": "/api/global", "body": {...}, "port": 18792}
                                            # "port": sent elsewhere (e.g. to the helper)
      ],                                    # ("{lan}" in a header value: this PC's LAN address)
      "files_after": ["eafchud/config.json"]  # compared at the end (JSON-equal, ignore applies)
      "env": {"PATH": "{here}/difftest/fakes/multistream"},  # set for both apps ({path}: the PATH now)
      "stop_wait": 1.0                      # seconds after each app stops (for what it left running)
    }

The whole app (the shell: top bar, Home, Settings, parts manager on 8770)
is "part": "shell": both apps run with `--no-window --port <port>` (the
scenario's "port", default 18770), it's ready once /api/state answers, and
it's stopped with Ctrl+C (SIGINT) as a person would.

A scenario that needs another program (e.g. a GFX Engine for the shell's
/api/engine/... and Companion routes) names it in "helper": started fresh,
with its own data folder, before each app's run and stopped after it, so
both apps see it in the same state:

    "helper": {"cmd": ["{python}", "{py_app}/SCCBroadcastEngine.py", "--part", "engine"],
               "port": 18792,                      # ready once it answers here
               "files": {"gfxengine/settings.json": {"http_port": 18792, "allow_network": false}}}

A library a part serves (not a part of its own) is tested the same way with
"python_cmd" / "rust_cmd": the two commands to run instead of `--part`
(e.g. difftest/builder-hudedit.json: hudbuilder.hudedit behind a tiny server).

"compare" is "json" (default when the reply is JSON), "text", "bytes" or
"status". Exit code 0 when everything matched.
"""

import argparse
import copy
import fnmatch
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STATUS_TAG = "SCCBE-PART "
SHELL_PORT = 18770   # (the whole app in a scenario: not 8770, so an open app isn't in the way)


def lan_ip():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except OSError:
        return "127.0.0.1"


class Running:
    def __init__(self, cmd, data, cwd, env_extra=None, shell_port=None):
        env = dict(os.environ, SCCBE_DATA=data, PYTHONUNBUFFERED="1", SCC_NO_UPDATE_CHECK="1")
        env.update(env_extra or {})
        self.log = open(os.path.join(data, "_process.log"), "w")
        self.proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log,
                                     cwd=cwd, env=env)
        self.status = None
        self.ready = threading.Event()
        self.shell_port = shell_port
        if shell_port:   # (the whole app: ready once its pages answer)
            threading.Thread(target=self._poll, daemon=True).start()
            threading.Thread(target=self._drain, daemon=True).start()
        else:
            threading.Thread(target=self._read, daemon=True).start()

    def _drain(self):
        for _ in iter(self.proc.stdout.readline, b""):
            pass

    def _poll(self):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and self.proc.poll() is None:
            try:
                with _FOLLOW.open(f"http://127.0.0.1:{self.shell_port}/api/state", timeout=2) as r:
                    if r.status == 200:
                        self.status = {"ready": True, "port": self.shell_port}
                        break
            except Exception:
                time.sleep(0.2)
        if self.status is None:
            self.status = {"error": f"exited with {self.proc.poll()}" if self.proc.poll() is not None else "no answer"}
        self.ready.set()

    def _read(self):
        for raw in iter(self.proc.stdout.readline, b""):
            line = raw.decode("utf-8", "replace").strip()
            if line.startswith(STATUS_TAG):
                try:
                    self.status = json.loads(line[len(STATUS_TAG):])
                except ValueError:
                    continue
                if self.status.get("ready") or self.status.get("error"):
                    self.ready.set()
        self.ready.set()

    def stop(self):
        if self.shell_port and self.proc.poll() is None:
            import signal
            self.proc.send_signal(signal.SIGINT)   # (Ctrl+C: the app stops its parts and saves)
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(5)
        self.log.close()


def write_files(data, files):
    for rel, content in (files or {}).items():
        path = os.path.join(data, *rel.split("/"))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        if isinstance(content, str) and not rel.endswith(".json"):
            with open(path, "w", encoding="utf-8") as f:
                f.write(content)
        elif isinstance(content, dict) and set(content) == {"$copy"}:
            shutil.copyfile(os.path.join(HERE, content["$copy"]) if not os.path.isabs(content["$copy"]) else content["$copy"], path)
        else:
            with open(path, "w", encoding="utf-8") as f:
                json.dump(content, f, indent=2)


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


_NO_PROXY = urllib.request.ProxyHandler({})   # (this PC: never a proxy)
_FOLLOW = urllib.request.build_opener(_NO_PROXY)
_STAY = urllib.request.build_opener(_NO_PROXY, _NoRedirect())


def request(port, step, host):
    """(status, Content-Type, body, {header: value} of compare_headers)."""
    method = step.get("method", "GET")
    body = step.get("body")
    data = None
    # ("{lan}" in a header: this PC's LAN address, e.g. an Origin from this same PC)
    headers = {k: str(v).replace("{lan}", lan_ip()) for k, v in (step.get("headers") or {}).items()}
    if step.get("body_file"):     # (raw bytes from a file: pictures, .psd, .fig, .scchud)
        with open(os.path.join(HERE, step["body_file"]), "rb") as f:
            data = f.read()
    elif body is not None:
        if isinstance(body, (dict, list)):
            # ("{here}" in a string of the body: this repo's folder, e.g. a fixture folder to import)
            data = json.dumps(body).replace("{here}", json.dumps(HERE)[1:-1]).encode()
            headers.setdefault("Content-Type", "application/json")
        else:
            data = str(body).encode()
    elif method == "POST":
        data = b""
    req = urllib.request.Request(f"http://{host}:{port}{step['path']}", data=data, method=method, headers=headers)
    opener = _FOLLOW if step.get("redirect", True) else _STAY
    picked = lambda h: {k: h.get(k) for k in step.get("compare_headers", [])}
    try:
        with opener.open(req, timeout=step.get("timeout", 15)) as r:
            return (r.status, r.headers.get("Content-Type", ""),
                    r.read(step.get("max_bytes", -1) if step.get("max_bytes") else -1), picked(r.headers))
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get("Content-Type", ""), e.read(), picked(e.headers)
    except Exception as e:   # (refused, timed out)
        return -1, "", repr(e).encode(), {}


def start_helper(helper, fill, cwd):
    """The scenario's other program (fresh data folder): (Running, its folder)."""
    data = tempfile.mkdtemp(prefix="difftest-helper-")
    write_files(data, helper.get("files"))
    h = Running(fill(helper["cmd"]), data, cwd)
    deadline = time.monotonic() + helper.get("start_timeout", 60)
    while time.monotonic() < deadline and h.proc.poll() is None:
        try:
            with socket.create_connection(("127.0.0.1", helper["port"]), timeout=1):
                break
        except OSError:
            time.sleep(0.2)
    else:
        h.stop()
        raise RuntimeError("the helper didn't start:\n" + open(os.path.join(data, "_process.log")).read()[-3000:])
    time.sleep(helper.get("settle", 0.5))
    return h, data


def run_app(name, cmd, cwd, scenario, keep, env_extra=None, fill=None):
    helper = None
    if scenario.get("helper"):
        helper = start_helper(scenario["helper"], fill, cwd)
    try:
        return _run_app(name, cmd, cwd, scenario, keep, env_extra)
    finally:
        if helper:
            helper[0].stop()
            shutil.rmtree(helper[1], ignore_errors=True)


def _run_app(name, cmd, cwd, scenario, keep, env_extra=None):
    data = tempfile.mkdtemp(prefix=f"difftest-{name}-")
    write_files(data, scenario.get("files"))
    shell_port = scenario.get("port", SHELL_PORT) if scenario["part"] == "shell" else None
    app = Running(cmd, data, cwd, env_extra, shell_port)
    replies, files = [], {}
    try:
        if not app.ready.wait(scenario.get("start_timeout", 40)) or not app.status or app.status.get("error"):
            raise RuntimeError(f"{name} didn't start: {app.status}\n" + open(os.path.join(data, "_process.log")).read()[-3000:])
        port = scenario.get("port") or app.status.get("port")
        time.sleep(scenario.get("settle", 0.3))
        lan = lan_ip()
        for step in scenario["steps"]:
            if "sleep" in step:
                time.sleep(step["sleep"])
                replies.append(None)
                continue
            host = lan if step.get("client") == "lan" else "127.0.0.1"
            replies.append(request(step.get("port", port), step, host))   # ("port": e.g. the helper's)
        for rel in scenario.get("files_after", []):
            p = os.path.join(data, *rel.split("/"))
            try:
                with open(p, "rb") as f:
                    files[rel] = f.read()
            except OSError:
                files[rel] = None
    finally:
        app.stop()
        # ("stop_wait": seconds for programs it left behind to end, e.g. the
        # Python Multistream's MediaMTX when run as --part, before the next app)
        time.sleep(scenario.get("stop_wait", 0))
        if not keep:
            shutil.rmtree(data, ignore_errors=True)
        else:
            print(f"  ({name} data kept in {data})")
    return replies, files


def strip(v, patterns, path=""):
    """v without the keys whose dotted path matches a pattern."""
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            p = f"{path}.{k}" if path else str(k)
            if any(fnmatch.fnmatchcase(p, pat) or fnmatch.fnmatchcase(str(k), pat) for pat in patterns):
                continue
            out[k] = strip(x, patterns, p)
        return out
    if isinstance(v, list):
        return [strip(x, patterns, f"{path}.{i}" if path else str(i)) for i, x in enumerate(v)]
    return v


def diff(a, b, path="", out=None, limit=30):
    out = [] if out is None else out
    if len(out) >= limit:
        return out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in list(a) + [k for k in b if k not in a]:
            p = f"{path}.{k}" if path else str(k)
            if k not in b:
                out.append(f"{p}: only in Python ({json.dumps(a[k])[:120]})")
            elif k not in a:
                out.append(f"{p}: only in Rust ({json.dumps(b[k])[:120]})")
            else:
                diff(a[k], b[k], p, out, limit)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append(f"{path}: {len(a)} items in Python, {len(b)} in Rust")
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, f"{path}.{i}", out, limit)
    elif a != b or type(a) is not type(b) and not (isinstance(a, (int, float)) and isinstance(b, (int, float)) and a == b):
        out.append(f"{path or '(whole)'}: Python {json.dumps(a)[:200]} != Rust {json.dumps(b)[:200]}")
    return out


def as_json(body):
    try:
        return True, json.loads(body.decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        return False, None


def compare_reply(step, a, b, ignore):
    mode = step.get("compare")
    sa, ta, ba, ha = a
    sb, tb, bb, hb = b
    problems = []
    for k in step.get("compare_headers", []):
        if ha.get(k) != hb.get(k):
            problems.append(f"header {k}: Python {ha.get(k)!r} != Rust {hb.get(k)!r}")
    if sa != sb:
        problems.append(f"status: Python {sa} != Rust {sb}" + (f" (Rust said {bb[:200]!r})" if sb != 200 else ""))
    base = lambda t: (t or "").split(";")[0].strip().lower()
    if base(ta) != base(tb) and mode != "status_only":
        problems.append(f"Content-Type: Python {ta!r} != Rust {tb!r}")
    if mode in ("status", "status_only"):
        return problems
    ja, va = as_json(ba)
    jb, vb = as_json(bb)
    if mode == "bytes":
        if ba != bb:
            problems.append(f"bytes differ ({len(ba)} vs {len(bb)} bytes)")
    elif mode == "text":
        if ba.decode("utf-8", "replace") != bb.decode("utf-8", "replace"):
            problems.append(f"text differs: Python {ba[:200]!r} != Rust {bb[:200]!r}")
    elif ja and jb:
        pats = list(ignore) + list(step.get("ignore", []))
        problems += diff(strip(va, pats), strip(vb, pats))
    elif ja != jb:
        problems.append(f"Python {'JSON' if ja else 'not JSON'} {ba[:150]!r}, Rust {'JSON' if jb else 'not JSON'} {bb[:150]!r}")
    elif ba != bb:
        problems.append(f"body differs ({len(ba)} vs {len(bb)} bytes): Python {ba[:120]!r} Rust {bb[:120]!r}")
    return problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("scenarios", nargs="+")
    # (a worktree under another folder has no ../sccbroadcastengine: then the usual checkout)
    py_app = next((c for c in (os.path.join(os.path.dirname(HERE), "sccbroadcastengine"), "/home/user/sccbroadcastengine")
                   if os.path.exists(c)), os.path.join(os.path.dirname(HERE), "sccbroadcastengine"))
    ap.add_argument("--py-app", default=py_app)
    ap.add_argument("--python", default="/home/user/pyenv/bin/python" if os.path.exists("/home/user/pyenv/bin/python") else sys.executable)
    ap.add_argument("--rust-bin", default=os.path.join(HERE, "target", "debug", "SCCBroadcastEngine"))
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("-v", action="store_true")
    a = ap.parse_args()
    if not os.path.exists(a.py_app):
        sys.exit(f"No Python app at {a.py_app} (--py-app)")
    failed = 0
    for path in a.scenarios:
        with open(path, encoding="utf-8") as f:
            sc = json.load(f)
        print(f"== {path} ({sc['part']}, {len(sc['steps'])} steps)")
        py_cmd = [a.python, os.path.join(a.py_app, "SCCBroadcastEngine.py"), "--part", sc["part"]]
        rs_cmd = [a.rust_bin, "--part", sc["part"]]
        if sc["part"] == "shell":   # (the whole app, without a window)
            shell_args = ["--no-window", "--port", str(sc.get("port", SHELL_PORT))]
            py_cmd = py_cmd[:2] + shell_args
            rs_cmd = rs_cmd[:1] + shell_args
        # (a library a part serves, run on its own: "python_cmd"/"rust_cmd" replace the commands;
        # {python}, {py_app}, {here} = the Python, the SCCBE checkout, this repo)
        fill = lambda cmd: [c.format(python=a.python, py_app=a.py_app, here=HERE) for c in cmd]
        if sc.get("python_cmd"):
            py_cmd = fill(sc["python_cmd"])
        if sc.get("rust_cmd"):
            rs_cmd = fill(sc["rust_cmd"])
        # ("env": set for both apps, e.g. PATH with fake programs first; {path} = the PATH now)
        env = {k: str(v).format(python=a.python, py_app=a.py_app, here=HERE, path=os.environ.get("PATH", ""))
               for k, v in (sc.get("env") or {}).items()}
        try:
            py, py_files = run_app("python", py_cmd, a.py_app, sc, a.keep, env, fill=fill)
            rs, rs_files = run_app("rust", rs_cmd, HERE, sc, a.keep, {"SCCBE_RESOURCES": a.py_app, **env}, fill=fill)
        except RuntimeError as e:
            print(f"  ERROR {e}")
            failed += 1
            continue
        bad = 0
        ignore = sc.get("ignore", [])
        for i, (step, x, y) in enumerate(zip(sc["steps"], py, rs)):
            if x is None:
                continue
            problems = compare_reply(step, x, y, ignore)
            label = f"{step.get('method', 'GET')} {step['path']}"
            if problems:
                bad += 1
                print(f"  step {i} {label}: DIFFERENT")
                for p in problems:
                    print(f"      {p}")
            elif a.v:
                print(f"  step {i} {label}: same")
        for rel in sc.get("files_after", []):
            x, y = py_files.get(rel), rs_files.get(rel)
            if x is None or y is None:
                if (x is None) != (y is None):
                    bad += 1
                    print(f"  file {rel}: {'missing in Python' if x is None else 'missing in Rust'}")
                continue
            ja, va = as_json(x)
            jb, vb = as_json(y)
            problems = diff(strip(va, ignore), strip(vb, ignore)) if ja and jb else ([] if x == y else ["contents differ"])
            if problems:
                bad += 1
                print(f"  file {rel}: DIFFERENT")
                for p in problems:
                    print(f"      {p}")
        print(f"  {'OK' if not bad else f'{bad} differences'}")
        failed += bool(bad)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
