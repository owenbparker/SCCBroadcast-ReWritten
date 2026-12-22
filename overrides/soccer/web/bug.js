// Soccer's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  css: `.cards { display: flex; gap: 5px; } .cards i { width: 14px; height: 20px; border-radius: 2px; background: #e02433; box-shadow: 0 0 0 1.500px rgba(255,255,255,.7); }
    #added { position: absolute; left: 0; right: 0; top: 100%; height: 34px; display: grid; place-items: center; background: #31c392; color: #06140e; font-size: 27px; z-index: -1; transform: translateY(-100%); opacity: 0; transition: transform .4s, opacity .3s; }
    #added.on { transform: none; opacity: 1; } #under .cell { flex-basis: 96px; }
    #clock.none { font-size: 42px; }`,
  mid: '<div id="clock"></div><div id="under"><div id="period"></div><div class="cell last" id="more"></div></div><div id="added"></div>',
  sub: (t, s) => s.config.show.cards && t.red ? { html: `<span class="cards">${"<i></i>".repeat(Math.min(t.red, 5))}</span>` } : "",
  foot: (t, s) => s.game.pens ? { html: `<span>${t.pens}</span>${kickDots(t.kicks, s.game.kicks)}` } : null,
  call: t => t.won ? "Wins on penalties" : "",
  update(s) {
    set($("period"), s.game.period_text);
    $("added").classList.toggle("on", s.config.show.added && s.game.added > 0);
    if (s.game.added > 0) set($("added"), `+${s.game.added} min`);
  },
  tick(s) {
    const none = !s.game.clock, more = Live.added();
    if (none) set($("clock"), "Penalties");
    $("clock").classList.toggle("none", none);
    $("more").classList.toggle("on", !!more && !s.game.over);
    set($("more"), `+${more}`);
  },
};
