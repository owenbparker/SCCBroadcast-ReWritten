// Basketball's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, line, timeouts, grid, scores, clock, periods } = Desk;
  const up = (side, delta) => ({ do: "score", side, delta });
  window.SPORT = {
    title: "Basketball", accent: "#f58a1f",
    top: s => btn("Arrow", { do: "arrow", side: s }, { lit: `arrow=${s}`, off: { do: "arrow", side: "" }, title: "Possession arrow to this team" }),
    team: s => scores([1, 2, 3].map(n => [`+${n}`, up(s, n)])) + btn("−1", up(s, -1)) +
      `<div class="line"><span>Team fouls <span class="v num" data-v="${s}.fouls"></span><small data-v="${s}.bonus"></small></span>${btn("−", { do: "foul", side: s, delta: -1 })}${btn("+", { do: "foul", side: s, delta: 1 })}</div>` + timeouts(s),
    mid: () => `${clock()}<div class="box"><span class="num" id="shot"></span><div>${grid(3, `<button data-act='{"do":"shot","mode":"full"}' id="sfull"></button>`, `<button data-act='{"do":"shot","mode":"short"}' id="sshort"></button>`, btn("Off", { do: "shot", mode: "off" }))}</div></div>${grid(2, periods())}`,
    keys: { q: up("left", 1), w: up("left", 2), e: up("left", 3), i: up("right", 1), o: up("right", 2), p: up("right", 3),
      a: { do: "foul", side: "left", delta: 1 }, l: { do: "foul", side: "right", delta: 1 }, f: { do: "shot", mode: "full" }, g: { do: "shot", mode: "short" } },
    keyNote: "[Space] clock · [Q] [W] [E] left +1 +2 +3 · [I] [O] [P] right +1 +2 +3 · [A] / [L] foul left / right · [F] [G] shot clock full / short",
    rules: [["periods", "Periods"], ["period_secs", "Period (minutes)", 60], ["ot_secs", "Overtime (minutes)", 60], ["shot_secs", "Shot clock (s)"],
      ["shot_short_secs", "Short shot clock (s)"], ["bonus_at", "Bonus at team foul"], ["double_bonus_at", "Double bonus at (0: none)"],
      ["timeouts_first", "Timeouts, first half"], ["timeouts_second", "Timeouts, second half (-1: carry over)"], ["timeouts_ot", "Timeouts, overtime"]],
    shows: [["shot", "Shot clock (someone has to run it)"], ["fouls", "Team fouls and bonus"], ["timeouts", "Timeouts left"], ["possession", "Possession arrow"]],
    options: [["timeout_stops_clock", "Calling a timeout stops the clock"]],
    update: s => {
      document.getElementById("sfull").textContent = s.config.rules.shot_secs;
      document.getElementById("sshort").textContent = s.config.rules.shot_short_secs;
    },
    tick: () => { document.getElementById("shot").textContent = Live.state().game.shot_blank ? "–" : Live.secs("shot"); },
  };
})();
