# Fake MediaMTX and FFmpeg (Multistream's tests)

The test PC has no MediaMTX (and FFmpeg can't push to a real platform), so
the `stream-*` difference tests and the Rust crate's process tests put this
folder first on PATH: both apps find these the way the Python allows
(`config.tool()`: bundled `bin/`, else `shutil.which`), so the command lines
they start, and what the relay does with them, can be compared.

* `mediamtx CONF`: reads `apiAddress`/`rtmpAddress` from the config it is
  given, holds the RTMP port, answers `/v3/paths/list`, prints MediaMTX-like
  log lines (a `WAR` line, "is publishing to path ..."). The paths it lists
  are those fake FFmpegs push to (files in `/tmp/fake-mediamtx-<port>/`),
  plus OBS: `fake-obs.json` in its working folder (the part's data folder),
  `{"paths": {"live/main": {"from": 0, "until": 8}}}` (seconds after start).
  It records how it was started in `fake-mediamtx-args.json`.
* `ffmpeg ARGS`: the encoder test (`-f null -`) works for `h264_amf` only;
  an output records its command line in
  `data/multistream/fake-ffmpeg-<output url>.json`, fails when its input isn't
  published, when the server's host contains `refused` (connection refused)
  or the key contains `badkey` (I/O error, the key in the message), else
  prints `-progress` lines (total_size growing) and publishes to a fake
  MediaMTX when it pushes to 127.0.0.1. The self-test's test pattern
  (`lavfi` input) publishes `live/main`.

Both end when the app that started them is gone, or on SIGTERM.
