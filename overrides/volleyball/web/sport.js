// Volleyball's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, timeouts, grid } = Desk;
  const point = (side, delta) => ({ do: "score", side, delta });
  window.SPORT = {
    title: "Volleyball", accent: "#e8b923",
    top: s => btn("Serve", { do: "serve", side: s }, { lit: `serve=${s}`, off: { do: "serve", side: "" } }),
    team: s => `<div class="pts" style="grid-template-columns:2fr 1fr">${btn("Point", point(s, 1))}${btn("−1", point(s, -1))}</div>` +
      `<div class="line"><span>Sets <span class="v num" data-v="${s}.sets"></span><small data-v="${s}.point"></small></span></div>` + timeouts(s),
    mid: () => `<div class="clock num" style="font-size:64px"><span data-v="left.sets"></span> – <span data-v="right.sets"></span></div>
      <div class="big num" id="sets" style="font-size:24px"></div>
      <button id="next" data-act='{"do":"next_set"}'>Next set ▶</button>
      ${btn("◀ Back to the last set", { do: "set_back" })}`,
    keys: { q: point("left", 1), p: point("right", 1), n: { do: "next_set" } },
    keyNote: "[Q] / [P] point left / right (the serve goes with it) · [N] next set",
    rules: [["best_of", "Best of (sets)"], ["points", "Points in a set"], ["last_points", "Points in the last set"], ["win_by", "Win by"], ["timeouts", "Timeouts each set"]],
    shows: [["sets", "The sets so far"], ["serve", "Who serves"], ["timeouts", "Timeouts left"]],
    update: s => {
      const g = s.game, next = document.getElementById("next");
      document.getElementById("sets").textContent = g.left.line.map((n, i) => `${n}-${g.right.line[i]}`).join("   ") || `Set to ${g.to}`;
      next.classList.toggle("on", g.set_over && !g.over);
      next.disabled = !g.set_over || g.over;
    },
  };
})();
