"""Parity harness, Python side: runs the Python Overwatch HUD's readers
(scoreboard.py's rows_of / parse / merge, with the rows read from the
picture given as they would come from ocrtable.image_rows; workshop.py's
parse) on generated inputs and dumps every input and reading as JSON, for
the Rust side (examples/parity.rs) to read the same inputs and require
identical readings.

Text recognition is Windows-only, so the scoreboard's input is the words it
would return (made-up Tab screens: one table under the other or side by
side, with or without the header, the ultimate charge, role icons read as
numbers, numbers split at their comma, rows missing numbers, jitter).

    /home/user/pyenv/bin/python crates/scc-owhud/tools/parity_dump.py OUT.json [CASES]
    cargo run -p scc-owhud --example parity -- OUT.json
"""
import json
import os
import random
import sys

REPO = "/home/user/sccbroadcastengine"
sys.path[:0] = [os.path.join(REPO, "apps", "owhud"), REPO, os.path.join(REPO, "apps", "hudbuilder")]

from owhud import scoreboard, workshop  # noqa: E402

NAMES = ["Saint1", "Saint Two", "HOUND", "Hound2", "Proper", "Kevster", "LIP", "Fearless", "Shu", "Viol2t", "Hanbin",
         "Stalk3r", "Chiyo", "Lethal", "Mer1t", "ZEST", "D0NUT", "Ojee", "Smurf", "Hadi"]
HEROES = ["Ana", "Kiriko", "Reinhardt", "Genji", "Soldier: 76", "Lúcio", "D.Va", "Mercy", "Tracer", "Sigma"]


def num_text(v, rng):
    t = f"{v:,}"
    if rng.random() < 0.05:
        t = t.replace("0", "O")
    if rng.random() < 0.03:
        t = t.replace("1", "l")
    return t


def board_words(rng):
    """A made-up Tab screen's words; also the 'image rows' for some of them."""
    layout = rng.choice(["stack", "stack", "side", "ow"])
    header = rng.random() < 0.7
    dx = rng.uniform(-40, 40)
    cols = [x + dx for x in (700, 780, 860, 960, 1080, 1200)]
    if layout == "ow":
        cols = [x + dx for x in (940, 991, 1041, 1122, 1213, 1305)]
    words = []
    rows = []
    n_teams = 2 if rng.random() < 0.9 else 1
    for t in range(n_teams):
        ox = 960 if layout == "side" and t == 1 else 0
        tcols = [c - (350 if layout == "side" else 0) + ox for c in cols]
        y0 = 200 + (330 if layout != "side" and t == 1 else 0) + rng.uniform(-5, 5)
        if header:
            for lab, x in zip(("E", "A", "D", "DMG", "H", "MIT"), tcols):
                words.append((lab, x - 8 + rng.uniform(-2, 2), y0, 16, 18))
        for i in range(rng.choice([5, 5, 5, 4, 3])):
            ry = y0 + 40 + i * rng.choice([50, 50, 66]) + rng.uniform(-3, 3)
            name = rng.choice(NAMES)
            nx = (40 if layout == "side" else 300) + ox
            if layout == "ow":
                nx = 676
                words.append(("0", 640, ry, 12, 20))
            for j, part in enumerate(name.split()):
                words.append((part, nx + 70 * j, ry, 60, 22))
            if layout == "ow" and rng.random() < 0.7:
                words.append(("8", 880, ry, 20, 20))
            if rng.random() < 0.1:
                words.append((f"{rng.randint(0, 100)}%", nx - 30, ry, 20, 20))
            nums = [rng.randint(0, 40), rng.randint(0, 30), rng.randint(0, 15), rng.randint(0, 25000),
                    rng.choice([0, rng.randint(0, 20000)]), rng.randint(0, 9000)]
            row_nums = []
            for k, (v, x) in enumerate(zip(nums, tcols)):
                if rng.random() < 0.06:
                    row_nums.append((None, x))
                    continue
                txt = num_text(v, rng)
                w = 10 * len(txt)
                if "," in txt and rng.random() < 0.2:
                    a, b = txt.split(",", 1)
                    words.append((a + ",", x - w / 2, ry, 10 * len(a) + 10, 22))
                    words.append((b, x - w / 2 + 10 * len(a) + 12, ry, 10 * len(b), 22))
                else:
                    words.append((txt, x - w / 2 + rng.uniform(-3, 3), ry, w, 22))
                row_nums.append((v, x + rng.uniform(-4, 4)))
            if layout == "ow" and rng.random() < 0.5:
                words.append(("A", 1370, ry, 18, 18))
            rows.append({"name": name, "y": ry + 11, "x": nx, "nums": row_nums})
    rng.shuffle(words)
    return words, rows


def stat_line(t, team, name, hero, rng, censor=False):
    vals = [t, 2, team, name, hero] + [round(rng.uniform(0, 30)) for _ in range(3)]
    dmg = round(rng.uniform(0, 20000), 2)
    vals += ["****" if censor else dmg, round(rng.uniform(0, 3000), 2), dmg, round(rng.uniform(0, 15000), 2)]
    vals += [round(rng.uniform(0, 100), 1) for _ in range(25)] + [round(rng.uniform(0, 600), 2)]
    return f"[00:10:00] ,player_stat," + ",".join(str(v) for v in vals)


def workshop_log(rng):
    lines = [f"[00:00:00] ,match_start,0,{rng.choice(['Busan', 'Ilios', 'Havana'])},Control,Team 1,Team 2"]
    for rnd in range(1, rng.randint(1, 4) + 1):
        t = rnd * 200.5
        for _ in range(rng.choice([1, 2])):
            for team in ("Team 1", "Team 2"):
                for p in range(rng.randint(3, 7)):
                    for h in rng.sample(HEROES, rng.choice([1, 1, 2])):
                        lines.append(stat_line(t, team, f"{team[-1]}P{p}", h, rng, censor=rng.random() < 0.05))
        lines.append(f"[00:13:00] ,round_end,{t},{rnd},0,{rng.randint(0, 3)},{rng.randint(0, 3)},0,100,37.92,0")
        if rng.random() < 0.1:
            lines.append("garbage line, (1, 2), x")
    if rng.random() < 0.7:
        lines.append(f"[00:13:00] ,match_end,400,{rng.randint(0, 3)},{rng.randint(0, 3)},0")
    return "\r\n".join(lines) if rng.random() < 0.2 else "\n".join(lines)


def main():
    out = sys.argv[1]
    cases = int(sys.argv[2]) if len(sys.argv) > 2 else 400
    rng = random.Random(1234)
    dump = {"boards": [], "logs": []}
    for _ in range(cases):
        words, rows = board_words(rng)
        width = rng.choice([1920, 2560, 1280])
        found = scoreboard.rows_of(words)
        teams = scoreboard.parse(words, width)["teams"]
        with_rows = scoreboard.parse(words, width, rows)["teams"] if rng.random() < 0.5 else None
        blank = {"name": "", "hero": "", **dict.fromkeys(scoreboard.COLS, 0)}
        cur = {s: [dict(blank, name=rng.choice(NAMES + [""] * 6), hero=rng.choice(HEROES + [""])) for _ in range(5)]
               for s in ("left", "right")}
        stats, info = scoreboard.merge(cur, teams)
        dump["boards"].append({"words": words, "width": width, "rows": rows if with_rows is not None else None,
                               "rows_of": found, "teams": teams, "teams_with_rows": with_rows,
                               "current": cur, "merged": stats, "merge_info": info})
    for _ in range(cases // 4):
        text = workshop_log(rng)
        dump["logs"].append({"text": text, "match": workshop.parse(text)})
    with open(out, "w", encoding="utf-8") as f:
        json.dump(dump, f)
    print(f"{len(dump['boards'])} boards, {len(dump['logs'])} logs -> {out}")


if __name__ == "__main__":
    main()
