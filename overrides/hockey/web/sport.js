// Hockey's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, line, timeouts, grid, clock, periods, shootout } = Desk;
  const goal = (side, delta) => ({ do: "score", side, delta }), shot = side => ({ do: "shots", side, delta: 1 });
  const numbers = {};
  window.SPORT = {
    title: "Hockey", accent: "#3fa0e8",
    top: s => btn("Empty net", { do: "net", side: s, on: true }, { lit: `${s}.empty_net`, off: { do: "net", side: s, on: false } }),
    team: s => `<div class="pts" style="grid-template-columns:2fr 1fr">${btn("Goal", goal(s, 1))}${btn("−1", goal(s, -1))}</div>` + line("Shots", `${s}.shots`, { do: "shots", side: s }) +
      `<div class="row pen" data-pen="${s}"><input style="width:58px" maxlength="3" inputmode="numeric" placeholder="No." aria-label="The penalised player's number"><button data-secs="120">2:00</button><button data-secs="240">4:00</button><button data-secs="300">5:00</button><button data-secs="600" title="A misconduct: the team isn't short">10:00</button></div>
      <div data-list="${s}"></div>` + timeouts(s),
    mid: () => `${clock()}<div class="big num" id="pp"></div>${grid(2, btn("Both 2:00", { do: "penalty_both", secs: 120 }, { title: "One each at the same time: 4 on 4" }), btn("Both 5:00, still 5 on 5", { do: "penalty_both", secs: 300, short: false }))}
      ${shootout("shootout", "Shootout")}${grid(2, periods())}`,
    keys: { q: goal("left", 1), p: goal("right", 1), a: shot("left"), l: shot("right") },
    keyNote: "[Space] clock · [Q] / [P] goal left / right · [A] / [L] shot left / right. A power-play goal ends the minor by itself",
    setup: ({ act }) => {
      for (const row of document.querySelectorAll("[data-pen]")) row.onclick = async e => {
        const secs = e.target.dataset.secs, no = row.querySelector("input");
        if (secs && await act({ do: "penalty", side: row.dataset.pen, secs: +secs, number: no.value })) no.value = "";
      };
    },
    rules: [["periods", "Periods"], ["period_secs", "Period (minutes)", 60], ["ot_secs", "Overtime (minutes, 0: none)", 60], ["ot_skaters", "Skaters in overtime"], ["shootout", "Shooters each (0: no shootout)"], ["timeouts", "Timeouts"]],
    shows: [["shots", "Shots on goal"], ["power_play", "Power play and its clock"]],
    options: [["goal_adds_shot", "A goal counts as a shot"], ["timeout_stops_clock", "Calling a timeout stops the clock"]],
    update: s => {
      for (const box of document.querySelectorAll("[data-list]")) {
        const list = s.game.penalties.filter(p => p.side === box.dataset.list), key = JSON.stringify(list.map(p => [p.n, p.number, p.secs, p.waiting]));
        if (numbers[box.dataset.list] === key) continue;
        numbers[box.dataset.list] = key;
        box.innerHTML = list.map(p => `<div class="line"><span>${p.number ? `#${p.number.replace(/[<&]/g, "")} ` : ""}<span class="v num" data-n="${p.n}"></span>${p.waiting ? "<small>waits</small>" : ""}</span>${btn("Over", { do: "penalty_end", n: p.n })}</div>`).join("");
      }
    },
    tick: () => {
      const g = Live.state().game;
      document.getElementById("pp").textContent = g.pp.text ? `${g.pp.side ? Live.state().names[g.pp.side] + " " : ""}${g.pp.text} ${Live.text(Live.ms(g.pp.timer))}` : "Even strength";
      for (const p of g.penalties) { const el = document.querySelector(`[data-n="${p.n}"]`); if (el) el.textContent = Live.text(Live.ms(p.timer)); }
    },
  };
})();
