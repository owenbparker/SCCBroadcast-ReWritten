// What each sport's sport.js builds its desk from: HTML with the actions and
// the game's own values named in it, kept up to date by control.js.
//
//   data-act   sent to /api/action when it's pressed
//   data-lit   "path=value": lit while the game has that (true without a value)
//   data-off   sent instead while it's lit
//   data-v     the value at a path ("left.fouls")
//   data-hide  "path=value": there only while the game has that
window.Desk = (() => {
  "use strict";
  const attr = v => String(v).replace(/&/g, "&amp;").replace(/'/g, "&#39;").replace(/</g, "&lt;");
  const btn = (label, act, o = {}) => `<button data-act='${attr(JSON.stringify(act))}'${o.lit ? ` data-lit='${attr(o.lit)}'` : ""}` +
    `${o.off ? ` data-off='${attr(JSON.stringify(o.off))}'` : ""}${o.title ? ` title='${attr(o.title)}'` : ""}>${label}</button>`;
  const val = path => `<span data-v="${path}"></span>`;
  // Label and value, then its buttons (− and +, or others).
  const line = (label, path, act, buttons) => `<div class="line"><span>${label} <span class="v num" data-v="${path}"></span></span>` +
    (buttons || btn("−", { ...act, delta: -1 }) + btn("+", { ...act, delta: 1 })) + "</div>";
  const timeouts = s => line("Timeouts left", `${s}.timeouts`, null,
    btn("+", { do: "timeout", side: s, delta: 1 }, { title: "Give one back" }) +
    btn("Timeout", { do: "timeout", side: s, delta: -1 }, { lit: `timeout=${s}`, off: { do: "timeout_end" }, title: "Uses one up" }));
  const grid = (n, ...cells) => `<div class="grid${n}">${cells.join("")}</div>`;
  const scores = (list, cls = "") => `<div class="pts ${cls}">${list.map(([label, act]) => btn(label, act)).join("")}</div>`;
  // The clock, its big button and its corrections.
  const clock = (note = "4:32 or 12.5") => `<div class="clock num" id="clock"></div><button id="go"></button>
    ${grid(4, ...[[-10, "−10 s"], [-1, "−1 s"], [1, "+1 s"], [10, "+10 s"]].map(([n, l]) => btn(l, { do: "clock", adjust: n * 1000 })))}
    <form class="row" id="setclock"><input id="clocktext" style="flex:1;width:auto" placeholder="Set the clock: ${note}" spellcheck="false" autocomplete="off"><button>Set</button></form>`;
  const periods = (word = "Period") => btn(`◀ ${word} back`, { do: "period", delta: -1 }) + btn(`Next ${word.toLowerCase()} ▶`, { do: "period", delta: 1 });
  const shootout = (path, word) => `<div data-hide="${path}"><p class="note" style="margin:0 0 6px">${word}</p><div class="pens">${["left", "right"].map(s =>
    `<div data-side="${s}"><b data-name="${s}"></b><span data-kicks="${s}"></span>${btn("Scored", { do: "kick", side: s, goal: true })}${btn("Missed", { do: "kick", side: s, goal: false })}</div>`).join("")}</div></div>`;
  return { btn, val, line, timeouts, grid, scores, clock, periods, shootout };
})();
