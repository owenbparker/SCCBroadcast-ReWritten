# Porting SCC Broadcast Engine to Rust: the rules

owen (2026-12-18): make this Rust app fully functional, everything in Rust,
feature for feature with the Python app (owenbparker/SCCBroadcastEngine,
"SCCBE"), to save CPU and GPU. The Python app stays in use: **never change,
commit to or push owenbparker/SCCBroadcastEngine**. It is only read: as the
reference for behaviour, and as the resource folder (web pages, pictures,
reader templates) the Rust app serves.

## What "ported" means

A part is ported when a browser, OBS/vMix source, Companion button, Player
Cam, another PC or the GFX Engine can't tell the Rust part from the Python
one:

* the same ports, URLs, methods, query parameters, JSON keys and values,
  status codes, headers that matter (Content-Type, CORS, cookies, redirects)
  and error texts the pages show;
* the same files in the same data folder (`data/<part>/...`), read and
  written in the same format; **unknown fields are always kept** (work on
  `serde_json::Value` or keep a catch-all map), so nothing the user saved is
  ever lost, and data saved by either app opens in the other;
* the same background behaviour (readers, links to the GFX Engine, timers,
  network discovery), with the same timings unless a timing only existed to
  work around Python (then say so in a comment);
* the web pages (`apps/<part>/web`, `web/`) are NOT ported: they are served
  unchanged from the resource folder. Never fork them into this repo unless a
  page truly needs a change for Rust (then put the changed copy in
  `overrides/<part>/web/...` and explain why in the commit).

Port module by module, function by function: same names in snake_case,
same order of checks, same edge cases. Put a `//! Port of
apps/<part>/<pkg>/<module>.py` header on each file. Read the Python tests
(`apps/<part>/tests/`) to know what matters.

## Where things are

* This repo: `/home/user/sccbroadcast-rewritten` (Cargo workspace,
  `crates/*`).
* The Python app (read only): `/home/user/sccbroadcastengine` (branch
  `main`). Python with the app's packages: `/home/user/pyenv/bin/python`.
* `crates/scc-core`: what every part shares (read its docs first):
  * `paths`: `part_web("eafchud")`, `part_data("eafchud")`,
    `part_resources(..)`, `safe_join` (= every part's `web_file`),
    `data_root()`, `resource_root()` (`SCCBE_RESOURCES`; in development it
    finds `/home/user/sccbroadcastengine` by itself).
  * `pyjson`: `dumps`/`dumps_indent`/`dumps_compact` byte-identical to
    Python's `json.dumps`; `loads`; `truthy` (Python `bool(x)`), `py_str`.
  * `safefile`: `write_json`, `read_json` (broken file set aside, good copy
    put back), `load_json`, `write_text`.
  * `store::JsonStore`: a part's `config.py` (`get`, `key`, `update`
    deep-merge, `modify`, `version`, `wait`), `merge` with flat keys.
  * `log::get("eafchud")`: the part's log (`info/warn/error/log_once/since`).
  * `http`: `serve(host, port, handler)` / `serve_tls(..)`; `Req` (method,
    path, query, `q()`, `qs()`, `json()`, `is_local()`, `client`, headers,
    cookies) and `Resp` (`json`, `json_status`, `error`, `send`, `file`,
    `file_ranged`, `file_or_404`, `redirect`, `options`, `stream`, `sse`).
    Handlers are plain blocking functions (like `do_GET`), run on a thread
    pool: lock, read files, call other PCs as the Python did.
  * `signal::Signal`: `version += 1; notify_all` / `app.wait(1.0)`.
  * `util`: `now()`, `monotonic()`, `strftime`, `quote/unquote`, `int`,
    `float`, `s` (`str(x or "")`), `is_local`, `lan_ip`.
  * `part::PartApp`: what a part gives the app (`port`, `version`, `busy`,
    `stop`, `perf`). `window`: ask the app's window loop for windows (the
    HUD over the game) through `window::host()` (None without a window).
* `crates/sccbe`: the app binary (`SCCBroadcastEngine`). `--part KEY` runs
  one part on its own (what the difference tester uses).
  `src/registry.rs` lists the parts: put your part's `start` there.
* Existing crates: `scc-vision` (template matching `ncc_many`, windows,
  pixel conversions), `scc-capture` (GDI/PrintWindow/Windows Graphics
  Capture), `scc-ocr` (Windows.Media.Ocr), `scc-matchstats`, `scc-rlcsv`,
  `scc-native-py` (the Python wheel; leave it working).

## A part crate

`crates/scc-<part>/` (package `scc-<part>`, e.g. `scc-eafchud`), exposing

```rust
pub fn start() -> anyhow::Result<std::sync::Arc<dyn scc_core::part::PartApp>>
```

which does what the Python part's `build_app(args)` + `app.start(app)` did:
load settings, start the HTTP server(s) on the configured port, start
background threads, return. `stop()` stops all of them (threads check a stop
flag; no thread may keep the process alive or keep a port after `stop`).

Background loops are `std::thread`s; shared state behind
`parking_lot::Mutex`/`RwLock`; HTTP calls to other PCs/the engine/game APIs
with `ureq` (blocking, always with timeouts). Do not use async in part code.
Windows-only code goes behind `#[cfg(windows)]` (the `windows` crate) with a
stub elsewhere, so everything builds and tests on Linux; check it with
`tools/wincheck.sh -p <crate>` (cargo check for x86_64-pc-windows-msvc with the clang-cl
workaround ring needs).

Add dependencies in **your crate's own Cargo.toml** with explicit versions
(not the workspace table: several people edit at once). Prefer crates the
workspace already uses: serde_json, parking_lot, ureq 3, regex, rand,
sha2/hmac, base64, zip 2, image 0.25, chrono, anyhow, thiserror.

## Testing (required)

1. Port the Python tests that test logic into Rust `#[test]`s.
2. Write difference-test scenarios `difftest/<part>-<topic>.json` (see the
   top of `tools/difftest.py`) covering every endpoint, both success and
   error paths, and the files written; run
   `python3 tools/difftest.py difftest/<part>-*.json` after
   `cargo build -p sccbe`. Ignore only keys that are truly volatile (times,
   random ids), and say why in the scenario (`"why_ignored"`).
3. `cargo test -p <crate>`, `cargo clippy -p <crate>` clean of errors, and
   the Windows check above (`tools/wincheck.sh -p <crate>`).

The reference port to copy for a game HUD is `crates/scc-eafchud` on
`crates/scc-shared` (engine link, browser control, Appearance, Player Cam
hub, perf, OCR table, screen grab): read scc-shared's crate docs first. Stop
processes you started by their PID only (never pkill patterns: other people
run the same programs).

Build settings for this shared 4-core machine (several people build at
once): `export PATH=$HOME/.cargo/bin:$PATH RUSTC_WRAPPER=sccache
CARGO_BUILD_JOBS=2`. Build/test only your crates (`-p`), not the workspace.

## Git

Commit early and often on your own branch, small commits with clear
messages. Don't rebase or force-push shared branches. When done, report:
what's ported, what isn't (a precise list of gaps, with the Python
functions), what was tested and how, and anything owen must check on a
real Windows PC.
