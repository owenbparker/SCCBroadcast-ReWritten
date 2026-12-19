"""Builds match recordings (as valhud/recorder.py's MatchRecorder saves them:
<folder>/frames/NNNNNN-SSSSSS.ss.jpg, JPEG quality 85) out of the test
fixtures in apps/valhud/tests/fixtures, for the parity harness to read in
sequence (tools/parity_dump.py, examples/parity.rs): the live reader's
state between frames (agents learned, steady score/names/ults/rounds, K/D/A,
agent select tracking, timeouts) exercised on real frames.

    /home/user/pyenv/bin/python tools/make_recordings.py OUT_DIR

Each recording is a plausible order of screens, every frame shown a few
times running (the steady readers need a reading twice), 0.5 s apart (the
full read's rate)."""
import os
import sys

from PIL import Image

FIX = "/home/user/sccbroadcastengine/apps/valhud/tests/fixtures"
QUALITY = 85   # recorder.MatchRecorder.QUALITY


def f(*names):
    return [os.path.join(FIX, n) for n in names]


SELECT = f("agent_select/empty_70_taskbar.webp", "agent_select/hover_80.webp", "agent_select/hover_62.webp",
           "agent_select/mixed_38.webp", "agent_select/attackers_higher_69.webp", "agent_select/locked_00.webp",
           "agent_select/loading.webp")
MATCH = f("top_bar_2v2.png", "tab_scoreboard.png", "tab_scoreboard_rifles.png", "kill_feed_bar.png",
          "round_history.png", "tab_scoreboard_regen.jpg", "tab_scoreboard_ult_ready.webp")
TIMEOUTS = f("timeout/no_timeout_tab.webp", "timeout/starting_attackers.webp", "timeout/active_attackers_40s.webp",
             "timeout/active_tab_open_board_covered.webp", "timeout/active_defenders_tab_closed.webp",
             "timeout/active_ending.webp", "timeout/round_end_clock_16.55.webp")
SPECTATE = f("spectate/card_gora46_cypher.webp", "spectate/card_nexusgames3_clove.webp")
SUMMARY = f("summary/defeat_lotus.webp", "summary/defeat_summit_hover.webp")

RECORDINGS = {
    # A whole match: agent select, the match, a timeout, the end.
    "match": [(p, 3) for p in SELECT] + [(p, 3) for p in MATCH] + [(p, 2) for p in TIMEOUTS]
    + [(p, 2) for p in SPECTATE] + [(p, 4) for p in SUMMARY],
    # The match screens back and forth (readings changing and coming back).
    "flicker": [(p, 1) for p in (MATCH + TIMEOUTS) * 2] + [(p, 2) for p in reversed(MATCH)],
    # Every fixture backwards, twice each.
    "backwards": [(p, 2) for p in reversed(SELECT + MATCH + TIMEOUTS + SPECTATE + SUMMARY)],
}


def main(out):
    for name, frames in RECORDINGS.items():
        folder = os.path.join(out, name, "frames")
        os.makedirs(folder, exist_ok=True)
        seq = 0
        for path, times in frames:
            img = Image.open(path).convert("RGB")
            for _ in range(times):
                img.save(os.path.join(folder, f"{seq:06d}-{seq * 0.5:09.2f}.jpg"), "JPEG", quality=QUALITY)
                seq += 1
        print(f"{name}: {seq} frames")


if __name__ == "__main__":
    main(sys.argv[1])
