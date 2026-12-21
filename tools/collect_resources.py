#!/usr/bin/env python3
"""Copies the runtime resources the Rust app serves and reads (web pages,
pictures, fonts, the GFX Engine's starter workspace, Multistream's MediaMTX
and FFmpeg) from an SCC Broadcast Engine checkout into a release folder.

    python3 tools/collect_resources.py --sccbe ../sccbroadcastengine \\
        --out dist/SCCBroadcastEngine [--check]

It lays them out as the Python app's PyInstaller build does
(SCCBroadcastEngine.spec), which is where scc_core::paths looks in a release:

    <out>/SCCBroadcastEngine.exe          (built by cargo, not copied here)
    <out>/ffmpeg.exe                      FFmpeg beside the exe (the GFX Engine's
                                          loop bakes, smoke test), when the checkout has it
    <out>/_internal/web/...               the shell's pages (top bar, Home, Settings)
    <out>/_internal/apps/<part>/web/...   each part's pages
    <out>/_internal/apps/gfxengine/starter/...
    <out>/_internal/apps/<part>/bin/...   Multistream's mediamtx.exe/ffmpeg.exe
                                          (fetched into the checkout first:
                                          apps/multistream/tools/fetch_binaries.py)
    <out>/_internal/resources.json        which SCCBE commit they came from

Only resource files: never Python code (.py, .pyc, __pycache__), tests or the
checkout's tools. The parts are the ones in crates/sccbe/src/registry.rs.
Then overrides/ of this repository goes over them (PORTING.md: a page that
truly needs a change for Rust): overrides/web/... over web/,
overrides/<part folder>/... over apps/<part folder>/.... A part that's only
in the Rust app (the CS2 HUD) has all its files there.

The checkout is only read. --check: also fail when a part's web folder is
missing (as the spec does), and list what was copied.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# What each part reads at run time (SCCBroadcastEngine.spec PARTS); "bin" may be missing.
RESOURCES = {"gfxengine": ["web", "starter"], "r6hud": ["web", "bin"], "multistream": ["web", "bin"]}
OPTIONAL = {"bin"}
SKIP_DIRS = {"__pycache__", ".git", "tests", "node_modules"}
SKIP_FILE = re.compile(r"(?i)\.(py|pyc|pyo)$|^\.DS_Store$|^Thumbs\.db$")


def part_folders(registry=os.path.join(HERE, "crates", "sccbe", "src", "registry.rs")):
    """Each part's data/resource folder, from the app's own list of parts."""
    with open(registry, encoding="utf-8") as f:
        text = f.read()
    folders = re.findall(r'part!\(\s*"[^"]+",\s*"[^"]*",\s*"[^"]+",\s*"([^"]+)"', text)
    if not folders:
        raise SystemExit(f"No parts found in {registry}")
    return folders


def copy_tree(src, dest, counts):
    for root, dirs, files in os.walk(src):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        rel = os.path.relpath(root, src)
        for name in sorted(files):
            if SKIP_FILE.search(name):
                continue
            d = os.path.join(dest, rel, name) if rel != "." else os.path.join(dest, name)
            os.makedirs(os.path.dirname(d), exist_ok=True)
            shutil.copy2(os.path.join(root, name), d)
            counts["files"] += 1
            counts["bytes"] += os.path.getsize(d)


def sccbe_commit(sccbe):
    try:
        return subprocess.run(["git", "-C", sccbe, "rev-parse", "HEAD"], capture_output=True, text=True,
                              check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


def collect(sccbe, out, check=False, overrides=os.path.join(HERE, "overrides")):
    sccbe = os.path.abspath(sccbe)
    internal = os.path.join(out, "_internal")
    if not os.path.isdir(os.path.join(sccbe, "web")) or not os.path.isdir(os.path.join(sccbe, "apps")):
        raise SystemExit(f"{sccbe} isn't an SCC Broadcast Engine checkout (no web/ and apps/)")
    # (a fresh copy each time: nothing left over from an older checkout)
    for name in ("web", "apps"):
        shutil.rmtree(os.path.join(internal, name), ignore_errors=True)
    counts = {"files": 0, "bytes": 0}
    copied = []
    copy_tree(os.path.join(sccbe, "web"), os.path.join(internal, "web"), counts)
    copied.append("web")
    for folder in part_folders():
        for res in RESOURCES.get(folder, ["web"]):
            src = os.path.join(sccbe, "apps", folder, res)
            if not os.path.isdir(src):
                # (a part that's only in the Rust app: its files are in overrides/<folder>/)
                if res in OPTIONAL or os.path.isdir(os.path.join(overrides, folder, res)):
                    continue
                if check:
                    raise SystemExit(f"Missing {src}")
                print(f"warning: no {src}", file=sys.stderr)
                continue
            copy_tree(src, os.path.join(internal, "apps", folder, res), counts)
            copied.append(f"apps/{folder}/{res}")
    if os.path.isdir(overrides):
        for name in sorted(os.listdir(overrides)):
            src = os.path.join(overrides, name)
            if not os.path.isdir(src):
                continue
            dest = os.path.join(internal, "web") if name == "web" else os.path.join(internal, "apps", name)
            copy_tree(src, dest, counts)
            copied.append(f"overrides/{name}")
    ffmpeg = os.path.join(sccbe, "apps", "multistream", "bin", "ffmpeg.exe")
    if os.path.isfile(ffmpeg):
        shutil.copy2(ffmpeg, os.path.join(out, "ffmpeg.exe"))
        copied.append("ffmpeg.exe")
    manifest = {"sccbe": sccbe_commit(sccbe), "copied": copied, "files": counts["files"], "bytes": counts["bytes"]}
    os.makedirs(internal, exist_ok=True)
    with open(os.path.join(internal, "resources.json"), "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=1)
    return manifest


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--sccbe", required=True, help="the SCC Broadcast Engine checkout (read only)")
    ap.add_argument("--out", required=True, help="the release folder (SCCBroadcastEngine.exe's)")
    ap.add_argument("--check", action="store_true", help="fail on a missing part folder")
    a = ap.parse_args()
    m = collect(a.sccbe, a.out, a.check)
    print(f"Copied {m['files']} files ({m['bytes'] / 1048576:.1f} MB) from SCCBE {m['sccbe'] or '(not a git checkout)'}:")
    for c in m["copied"]:
        print(f"  {c}")


if __name__ == "__main__":
    main()
