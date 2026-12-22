// Baseball's desk (the page itself: overrides/sports/web/control.js).
(() => {
  const { btn, line, grid, scores } = Desk;
  const hit = bases => ({ do: "hit", bases }), run = (side, delta) => ({ do: "score", side, delta });
  const base = n => btn("", { do: "base", n, on: true }, { lit: `base.${n - 1}`, off: { do: "base", n, on: false }, title: ["1st", "2nd", "3rd"][n - 1] + " base" });
  window.SPORT = {
    title: "Baseball", accent: "#e0474c",
    top: s => btn("Bats 2nd", { do: "home", side: s }, { lit: `home=${s}`, title: "The home team: bats in the bottom half" }),
    team: s => `<div class="pts" style="grid-template-columns:2fr 1fr">${btn("+1 run", run(s, 1))}${btn("−1", run(s, -1))}</div>` +
      line("Hits", `${s}.hits`, { do: "hits", side: s }) + line("Errors", `${s}.errors`, { do: "error", side: s }) + line("Pitches", `${s}.pitches`, { do: "pitches", side: s }),
    mid: () => `<div class="clock num" style="font-size:64px"><span data-v="count"></span></div>
      <div class="big num"><span data-v="outs"></span> out</div>
      <div class="bases">${base(1)}${base(2)}${base(3)}</div>
      ${scores([["Ball", { do: "ball" }], ["Strike", { do: "strike" }], ["Foul", { do: "foul" }]])}
      ${grid(3, btn("Out in play", { do: "out", kind: "batter" }), btn("Runner out", { do: "out", kind: "runner" }), btn("Batter to 1st", { do: "walk" }, { title: "Hit by pitch, intentional walk" }))}
      ${grid(4, btn("Single", hit(1)), btn("Double", hit(2)), btn("Triple", hit(3)), btn("Home run", hit(4)))}
      ${grid(3, btn("New batter", { do: "batter" }), btn("No outs", { do: "count", outs: 0 }), btn("Final", { do: "final", on: true }, { lit: "over", off: { do: "final", on: false } }))}
      ${grid(2, btn("◀ Half inning back", { do: "half", delta: -1 }), btn("Next half inning ▶", { do: "half", delta: 1 }))}`,
    keys: { b: { do: "ball" }, s: { do: "strike" }, f: { do: "foul" }, o: { do: "out", kind: "batter" }, r: { do: "out", kind: "runner" }, w: { do: "walk" }, n: { do: "batter" },
      1: hit(1), 2: hit(2), 3: hit(3), 4: hit(4) },
    keyNote: "[B] ball · [S] strike · [F] foul · [O] out in play · [R] runner out · [1] to [4] single to home run · [W] batter to 1st · [N] new batter. A hit moves every runner as far as the batter: click a base to put a runner right",
    rules: [["innings", "Innings"]],
    shows: [["pitches", "Pitch count"]],
  };
})();
