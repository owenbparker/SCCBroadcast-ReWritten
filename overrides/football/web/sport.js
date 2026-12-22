// Football's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, line, timeouts, grid, scores, clock, periods } = Desk;
  const got = (side, kind) => ({ do: "score", side, kind });
  const down = mode => ({ do: "down", mode }), gain = yards => ({ do: "gain", yards });
  window.SPORT = {
    title: "Football", accent: "#c9743a",
    top: s => btn("Ball", { do: "ball", side: s }, { lit: `ball=${s}`, off: { do: "ball", side: "" }, title: "This team has the ball: 1st & 10" }),
    team: s => scores([["TD 6", got(s, "td")], ["FG 3", got(s, "fg")], ["Convert 1", got(s, "convert")], ["Convert 2", got(s, "two")], ["Safety 2", got(s, "safety")], ["Single 1", got(s, "rouge")]], "small") +
      grid(2, btn("−1", { do: "score", side: s, delta: -1 }), btn("+1", { do: "score", side: s, delta: 1 })) + timeouts(s),
    mid: () => `${clock()}
      <div class="box"><span class="num" id="play"></span><div>${grid(4, `<button data-act='{"do":"play","mode":"full"}' id="pfull"></button>`, `<button data-act='{"do":"play","mode":"short"}' id="pshort"></button>`, btn("Stop", { do: "play", mode: "toggle" }), btn("Off", { do: "play", mode: "off" }))}</div></div>
      <div class="big num" id="down"></div>
      ${grid(3, btn("1st &amp; 10", down("first")), btn("Next down", down("next")), btn("Turnover", { do: "ball" }))}
      ${grid(4, btn("−1 to go", { do: "distance", delta: -1 }), btn("+1 to go", { do: "distance", delta: 1 }), btn("&amp; Goal", { do: "distance", value: 0 }), btn("No down", down("none")))}
      <form class="row" id="gain"><input id="yards" style="flex:1;width:auto" inputmode="numeric" placeholder="Play over: yards gained (-3 for a loss)" autocomplete="off"><button>Enter</button></form>
      <form class="row" id="spot" style="flex-wrap:nowrap"><input id="yard" style="flex:1;width:80px" inputmode="numeric" placeholder="Ball on: yard line" autocomplete="off"><button data-half="own">Own half</button><button data-half="opp">Other half</button></form>
      ${btn("Flag", { do: "flag", on: true }, { lit: "flag", off: { do: "flag", on: false } })}${grid(2, periods("Quarter"))}`,
    keys: { f: { do: "play", mode: "full" }, g: { do: "play", mode: "short" }, n: down("next"), m: down("first"), t: { do: "ball" }, x: { do: "flag" } },
    keyNote: "[Space] clock · [F] [G] play clock full / short · [N] next down · [M] 1st &amp; 10 · [T] turnover · [X] flag",
    setup: ({ act, say }) => {
      const $ = id => document.getElementById(id);
      const whole = el => { const n = Number(el.value.trim()); if (el.value.trim() === "" || !Number.isInteger(n)) { say("Type a whole number of yards"); return null; } return n; };
      $("gain").onsubmit = async e => { e.preventDefault(); const n = whole($("yards")); if (n !== null && await act(gain(n))) $("yards").value = ""; };
      $("spot").onsubmit = async e => { e.preventDefault(); const n = whole($("yard")); if (n !== null && await act({ do: "spot", yard: n, half: e.submitter?.dataset.half || "own" })) $("yard").value = ""; };
    },
    rules: [["periods", "Quarters"], ["period_secs", "Quarter (minutes)", 60], ["ot_secs", "Overtime (minutes, 0: no clock)", 60], ["downs", "Downs"], ["field", "Field (yards)"],
      ["play_secs", "Play clock (s)"], ["play_short_secs", "Short play clock (s)"], ["timeouts", "Timeouts each half"], ["timeouts_ot", "Timeouts, overtime"], ["warning_secs", "Clock turns red at (s left in a half)"]],
    shows: [["down", "Down and distance"], ["spot", "Yard line"], ["play", "Play clock"], ["timeouts", "Timeouts left"], ["possession", "Who has the ball"]],
    options: [["timeout_stops_clock", "Calling a timeout stops the clocks"]],
    update: s => {
      const g = s.game, $ = id => document.getElementById(id);
      $("pfull").textContent = s.config.rules.play_secs;
      $("pshort").textContent = s.config.rules.play_short_secs;
      $("pshort").hidden = s.config.rules.play_secs === s.config.rules.play_short_secs;
      $("down").textContent = (g.down_text || "No down") + (g.spot_side ? ` · ${s.names[g.spot_side]} ${g.spot_yard}` : "");
    },
    tick: () => { document.getElementById("play").textContent = Live.state().game.play_on ? Live.secs("play") : "–"; },
  };
})();
