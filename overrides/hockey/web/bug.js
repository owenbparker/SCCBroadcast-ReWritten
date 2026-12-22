// Hockey's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  css: `#even { position: absolute; left: 0; right: 0; top: 100%; height: 32px; display: flex; align-items: center; justify-content: center; gap: 10px; background: #ffd45e; color: #101216; font-size: 23px; z-index: -1; transform: translateY(-100%); opacity: 0; transition: transform .4s, opacity .3s; white-space: nowrap; }
    #even.on { transform: none; opacity: 1; } #clock.none { font-size: 46px; } .foot { font-size: 25px; } .foot .t { margin-left: auto; } .right .foot .t { margin: 0 auto 0 0; }`,
  mid: '<div id="clock"></div><div id="under"><div id="period"></div></div><div id="even"></div>',
  sub: (t, s) => s.config.show.shots ? { html: `Shots ${t.shots}` } : "",
  // The power play is under the team that has it.
  foot(t, s, side) {
    const g = s.game;
    if (g.shootout) return { html: `<span>${t.goals_so}</span>${kickDots(t.kicks, g.kicks)}` };
    return s.config.show.power_play && g.pp.side === side ? { html: `<span>${g.pp.text}</span><span class="t"></span>`, hot: true } : null;
  },
  call: t => t.won ? "Wins the shootout" : t.empty_net ? "Empty net" : "",
  update(s) {
    const g = s.game, even = s.config.show.power_play && !!g.pp.text && !g.pp.side;
    set($("period"), g.period_text);
    $("even").classList.toggle("on", even);
    if (even) html($("even"), `<span>${g.pp.text}</span><span class="t"></span>`);
  },
  tick(s) {
    const g = s.game, ms = Live.timer("clock");
    if (g.shootout) set($("clock"), "Shootout");
    $("clock").classList.toggle("none", g.shootout);
    $("clock").classList.toggle("last", !g.shootout && ms < 60000 && ms > 0);
    if (g.pp.text) for (const el of document.querySelectorAll(".t")) set(el, Live.text(Live.ms(g.pp.timer)));
  },
};
