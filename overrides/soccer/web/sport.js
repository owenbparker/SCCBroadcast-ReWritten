// Soccer's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, line, grid, clock, periods, shootout } = Desk;
  const goal = (side, delta) => ({ do: "score", side, delta });
  window.SPORT = {
    title: "Soccer", accent: "#38b36a",
    team: s => `<div class="pts" style="grid-template-columns:2fr 1fr">${btn("Goal", goal(s, 1))}${btn("−1", goal(s, -1))}</div>` +
      line("Yellow cards", `${s}.yellow`, { do: "yellow", side: s }) + line("Red cards", `${s}.red`, { do: "red", side: s }),
    mid: () => `${clock("63:20")}
      <div class="line"><span>Added time <span class="v num">+<span data-v="added"></span></span></span>${btn("−", { do: "added", delta: -1 })}${btn("+", { do: "added", delta: 1 })}</div>
      ${btn("Whistle: this half is over", { do: "end", on: true }, { lit: "over", off: { do: "end", on: false } })}
      ${shootout("pens", "Penalties")}${grid(2, periods("Half"))}`,
    keys: { q: goal("left", 1), p: goal("right", 1), "=": { do: "added", delta: 1 }, "-": { do: "added", delta: -1 }, h: { do: "end" } },
    keyNote: "[Space] clock · [Q] / [P] goal left / right · [+] [-] added time · [H] half-time / full-time",
    rules: [["half_secs", "Half (minutes)", 60], ["et_secs", "Extra time half (minutes, 0: none)", 60], ["kicks", "Penalty kicks each"]],
    shows: [["cards", "Red cards"], ["added", "Added time"]],
  };
  SPORT.keys["+"] = SPORT.keys["="];
})();
