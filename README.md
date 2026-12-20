# SCC Broadcast Engine, rewritten (in Rust)

This repository is where the SCC Broadcast Engine (SCCBE) moves to Rust, one
piece at a time. It is a Cargo workspace (`crates/...`) laid out so the pure
logic, the Windows-specific code and the Python bindings live apart, and new
crates (the readers, the GFX engine, the HTTP servers) can be added beside
them as the port goes on.

## The plan

1. **This phase: a Python extension used by the current Python app.**
   `scc_native` (built from `crates/scc-native-py`) takes over the
   screen readers' hot paths (template matching, screen/window capture,
   Windows OCR). Every heavy call releases Python's GIL and copies only the
   pixels it needs, so the GFX Engine's HTTP servers, which run in the same
   process, no longer stall while a frame is read. The Python app changes
   minimally: `python/scc_native_shim.py` is copied in as
   `scc_shared/native.py` and each hot function calls it with its own
   Python version as the fallback (see `python/INTEGRATION.md`).
2. Next: move whole readers (VALORANT, then CoD and R6) into Rust crates
   that use `scc-vision` / `scc-capture` / `scc-ocr` directly, still exposed
   to Python through `scc-native-py`.
3. Later: the engine itself (outputs, HTTP/WebSocket servers, UI host) as a
   Rust binary, with the readers as libraries, and the Python app retired.

### Why phase 1

Measured in the Python app: the VALORANT reader (capture + matching + OCR
glue) held the GIL for up to ~80 ms a read and copied whole 1080p frames 10+
times a second (about 6 ms per copy + convert in Python, plus the Windows
screen copy). The GFX Engine's HTTP servers share that process and stalled.
Doing the work in native code with the GIL released, copying only the
regions that are read, fixes that without rewriting the app.

## Rules every phase keeps

These are features the current app (owenbparker/SCCBroadcastEngine) has, so
the Rust app must have them too. New features are added to both repos.

- **Update channels (Stable / Nightly).** Settings > Updates picks the
  channel. Stable installs normal releases only (GitHub `releases/latest`,
  published from main). Nightly installs the newest build, pre-releases
  (test builds from other branches) included. The choice is the file
  `test-channel.txt` next to the app (present = Nightly), so it survives
  updates and both apps read the same setting. Releases and test builds count
  up together (v2.0.N), so a PC switched back to Stable while on a test build
  is offered the latest release even though its number is lower (the app
  checks `releases/tags/<its version>` for `prerelease`). Updates keep the
  replaced version for "Go back", and wait while a match is being read.
- **User data is never lost or hidden.** Same data folder layout, unknown
  fields kept on save, a dated backup before migrations and updates.
- **Same ports, URLs and APIs**, so OBS/vMix browser sources, Companion
  buttons and cam links keep working.
- **Saved match stats ("Save stats and export data").** One JSON file a save
  in `<data>/gfxengine/match-stats/` (same layout as SCCBE's
  `matchstats.py`), deleted saves moved to `.deleted/`, exported as a zip of
  `matches.csv`, `players.csv`, `matches.json`. Head to Head and Recent
  Results each have "Fill in data manually" / "Recent match data"; Head to
  Head counts the last N matches. The logic is `crates/scc-matchstats`.
- **Rocket League stats to CSV, as the game sends them.** On by default,
  folder picked on the RL HUD's Live Game page (default
  `Documents\SCC Rocket League stats`): `Live - players.csv`, one file a
  match in `Matches\` (Live, then Final), and `All players.csv`,
  `All matches.csv`, `All goals.csv` that are only ever added to. Same files,
  columns and `csv-export.json` as SCCBE's `apps/rlhud/rlhud/csvexport.py`.
  The logic is `crates/scc-rlcsv`.

## Layout

```
Cargo.toml                 workspace (shared versions, release profile)
pyproject.toml             maturin build of the scc_native wheel (abi3, CPython >= 3.12)
crates/
  scc-vision/              pure Rust, every OS: ncc_many (the reader's matcher), windows cut
                           straight from a picture, BGRX->RGB, BGRA for OCR, is_black
  scc-capture/             Windows: GDI BitBlt of a screen box, PrintWindow, Windows Graphics
                           Capture sessions per window (regions copied off the GPU); stubs elsewhere
  scc-ocr/                 Windows: Windows.Media.Ocr (en-US, else the user's languages); stubs elsewhere
  scc-native-py/           PyO3 + rust-numpy bindings: the `scc_native` Python module
python/
  scc_native_shim.py       drop-in for the app (scc_shared/native.py): native with Python fallback
  INTEGRATION.md           exactly where each function plugs into reader.py (and CoD/R6 capture)
tests/
  reference.py             the reader's numpy matching code, copied verbatim (for parity)
  test_parity.py           native == numpy to 1e-6 on real crops from 1080p fixture frames
  test_shim.py             the shim's native/fallback switching
  test_windows.py          Windows smoke tests: OCR, grab_box, PrintWindow, WGC of a real window
  fixtures/                1080p frames + agent icons copied from SCCBroadcastEngine
benches/bench_ncc.py       numpy vs native matching, with "how long did another thread stall"
.github/workflows/build.yml  Linux + windows-latest: cargo test, wheel, pytest, benchmark, wheel artifact
```

## The `scc_native` API

All heavy functions release the GIL. Pictures are numpy `uint8` arrays
`(h, w, 3)` RGB (or `(h, w)` grey / `(h, w, 4)` RGBA for OCR).

| Function | What |
|---|---|
| `version()`, `capabilities()` | version; dict of what works here: `matching`, `grab_box`, `print_window`, `wgc`, `wgc_borderless`, `ocr`, `ocr_language`, `ocr_max_dimension`, `dxgi` (False: not implemented) |
| `ncc_many(win, inside, bank, prepared=None)` | exactly `reader.ncc_many`: `((A, O) scores, (A, O) pixels compared)`; `bank` is the tuple `reader.templates()` returns, `prepared` the tuple `reader.windows()` returns (then `win`/`inside` may be `None`); float32/float64/non-contiguous inputs accepted |
| `templates(rgb, mask)`, `windows(win, inside)` | the same tuples as `reader.templates` / `reader.windows`, worked out natively |
| `ncc_patches(image, origins, size, bank)` | `ncc_many` of windows of `size=(h, w)` cut straight out of `image` at `origins=[(y, x), ...]` (may hang off the picture: those pixels don't count, like the padded windows in `reader._identify_agent`); no numpy window building at all |
| `bgrx_to_rgb(data, width, height, stride=None, box=None)` | a BGRX/BGRA buffer to RGB, optionally just `box=(x, y, w, h)` of it |
| `grab_box(left, top, right, bottom)` | GDI BitBlt of just that desktop area (real pixels), RGB; = `reader._gdi_grab` |
| `print_window(hwnd)` | client area via `PrintWindow(PW_CLIENTONLY \| PW_RENDERFULLCONTENT)`, or `None` if black; = `reader._print_window` |
| `grab_window(hwnd, regions, timeout_ms=1000)` | Windows Graphics Capture: `([RGB arrays], (client_w, client_h))` for `regions=[(x, y, w, h), ...]` in client pixels. One capture session is kept per window; the newest frame is held on the GPU and only the regions are copied to CPU. Handles resizes (frame pool recreated), closed/minimised windows (`WindowUnavailable`), cursor off, yellow border off where Windows allows (`IsBorderRequired=false`, Windows 11). Raises `WgcUnavailable` when WGC can't be used (fall back to `grab_box`/`print_window`). |
| `grab_window_full(hwnd, timeout_ms=1000)` | the whole client area via WGC |
| `release_window(hwnd)`, `release_all()` | stop WGC sessions |
| `ocr_words(image)` | Windows.Media.Ocr: `[(text, x_centre, y_centre), ...]`, the same as `reader.WindowsOcr._words`; one engine per thread |
| `ocr_available()` | can Windows OCR be used here |
| `WgcUnavailable`, `WindowUnavailable` | exception classes (both subclass `RuntimeError`) |

Off Windows, the capture and OCR functions exist and raise
`RuntimeError("Windows only")`. `SCC_NATIVE_THREADS=n` lets one big
`ncc_many` call use `n` threads (default 1: at the reader's sizes extra
threads gain little and would take CPU from the engine).

Not done (yet): DXGI desktop duplication (the app keeps using `dxcam` for
that rare fallback); the health-bar / tint pixel tests (they work on a few
hundred pixels, microseconds each, not worth a native call).

## Building

Rust (stable) and Python 3.12+:

```sh
pip install maturin numpy pillow pytest
maturin build --release --out dist        # dist/scc_native-<v>-cp312-abi3-<platform>.whl
pip install dist/scc_native-*.whl
python -m pytest tests                    # parity (+ Windows smoke tests on Windows)
python benches/bench_ncc.py               # numpy vs native
cargo test --workspace --exclude scc-native-py
```

On Linux, `cargo check --workspace --exclude scc-native-py --target
x86_64-pc-windows-msvc` type-checks the Windows code.

### Building it in the SCCBE Windows CI

`windows-latest` has Rust installed, so the app's workflow can build the
wheel from this public repo at a pinned commit:

```yaml
      - uses: actions/checkout@v4
        with:
          repository: owenbparker/SCCBroadcast-ReWritten
          ref: <pinned commit SHA>
          path: scc-native
      - name: Build scc_native
        shell: bash
        run: |
          pip install "maturin>=1.7,<2"
          cd scc-native && maturin build --release --out dist
          pip install dist/scc_native-*.whl
```

(or `pip install ./scc-native`, which runs the same maturin build through
`pyproject.toml`). The wheel is abi3, so one build serves every CPython
>= 3.12 on win_amd64; PyInstaller picks up `scc_native.pyd` like any other
installed extension. Every push here also uploads the wheel as the
`scc_native-wheel-win_amd64` artifact of the `build` workflow.

## The Rust app's Windows release (SCC Broadcast Engine RS)

`.github/workflows/release-windows.yml` builds `SCCBroadcastEngine.exe`
(crate `sccbe`) on `windows-latest` and publishes release **v3.0.N** with
`SCCBroadcastEngine-windows.zip` (what the app's updater downloads) and
`SCC-Broadcast-Engine-RS-Setup.exe`:

* a push to this repository's default branch makes a normal release
  (**Stable**, what installed apps update to); any other branch (`claude/**`,
  `main`, `master` trigger it) a pre-release (**Nightly**: only apps set to
  Nightly in Settings > Updates, i.e. with `test-channel.txt` beside the exe,
  update to it). `[no release]` in the commit message builds and tests only.
* The pages, pictures and other runtime resources come from the Python app's
  repository at the commit in `SCCBE_REF` (bump it to ship newer pages):
  `tools/collect_resources.py --sccbe <checkout> --out dist/SCCBroadcastEngine`
  copies `web/` and each part's `apps/<part>/{web,starter,bin}` into
  `_internal/` (never `.py`), lays `overrides/` over them, and puts FFmpeg
  beside the exe (MediaMTX and FFmpeg also in `apps/multistream/bin`).
* The installer (`installer/SCC-Broadcast-Engine-RS.iss`) carries the app,
  installs to `C:\SCC Broadcast Engine RS` by default (the folder can be
  changed and is remembered), needs no admin rights there, keeps `data\` when
  run over an install, and closes only the app in its own folder (the Python
  app's exe has the same name). It sits beside the Python app: on its first
  start the Rust app copies the Python app's data in (`C:\SCC Broadcast
  Engine\data` or wherever Windows says it's installed), after a dated backup
  of its own data folder; the Python app's folder is only read.
* The `build` workflow's tests get the same resources (`SCCBE_RESOURCES`).
