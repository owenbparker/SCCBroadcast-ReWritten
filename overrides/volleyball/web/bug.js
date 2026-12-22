// Volleyball's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  css: `#clock { display: none; } #mid { grid-template-rows: 1fr; } #set { display: grid; place-items: center; font-size: 46px; padding-top: 4px; }
    #past { position: absolute; left: 50%; top: 100%; height: 32px; transform: translateX(-50%); display: flex; align-items: center; gap: 18px; padding: 0 16px; background: #1c1f25; color: #fff; font-size: 23px; white-space: nowrap; z-index: -1; min-width: 100%; justify-content: center; }
    #past:empty { display: none; }
    .left .arrow { right: 174px; } .right .arrow { left: 174px; } .team { width: 410px; }`,
  mid: '<div id="set"></div><div id="past"></div>',
  sub: (t, s) => s.config.show.timeouts ? { pips: [t.timeouts, Math.max(s.config.rules.timeouts, t.timeouts)] } : "",
  aside: t => t.sets,
  marker: (t, s) => s.config.show.serve && t.serve,
  call: t => t.point,
  update(s) {
    const g = s.game;
    set($("set"), g.period_text);
    html($("past"), s.config.show.sets ? g.left.line.slice(-4).map((n, i) => `<span>${n}-${g.right.line.slice(-4)[i]}</span>`).join("") : "");
  },
};
