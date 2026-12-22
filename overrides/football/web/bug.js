// Football's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  css: `.foot .flagged { background: #ffd45e; color: #101216; padding: 3px 12px; }
    #flag { position: absolute; left: 0; right: 0; top: 100%; height: 32px; display: grid; place-items: center; background: #ffd45e; color: #101216; font-size: 24px; letter-spacing: .08em; z-index: -1; transform: translateY(-100%); opacity: 0; transition: transform .35s, opacity .2s; }
    #flag.on { transform: none; opacity: 1; }
    #clock.none { font-size: 46px; }
    .foot { font-size: 26px; } .foot small { font-size: 21px; opacity: .8; }`,
  mid: '<div id="clock"></div><div id="under"><div id="period"></div><div class="cell" id="play"></div></div><div id="flag">Flag</div>',
  sub(t, s) {
    if (!s.config.show.timeouts) return "";
    const r = s.config.rules, had = s.game.period > r.periods ? r.timeouts_ot : r.timeouts;
    return { pips: [t.timeouts, Math.max(had, t.timeouts)] };
  },
  marker: (t, s) => s.config.show.possession && t.ball,
  // The down is under the team that has the ball.
  foot(t, s, side) {
    const g = s.game, show = s.config.show;
    if (!t.ball || !g.down_text || !show.down) return null;
    const name = document.createElement("i");
    name.textContent = g.spot_side ? s.names[g.spot_side] : "";
    const spot = !show.spot || !g.spot_side ? "" : 2 * g.spot === s.config.rules.field ? `<small>Midfield</small>` : `<small>${name.innerHTML} ${g.spot_yard}</small>`;
    return { html: `<span>${g.down_text}</span>${spot}` };
  },
  update(s) {
    set($("period"), s.game.period_text);
    $("flag").classList.toggle("on", s.game.flag);
  },
  tick(s) {
    const g = s.game, r = s.config.rules, ms = Live.timer("clock");
    if (!g.clock) set($("clock"), g.period_long);
    $("clock").classList.toggle("none", !g.clock);
    const half = g.period === r.periods || g.period === r.periods / 2;
    $("clock").classList.toggle("last", !!g.clock && half && ms <= r.warning_secs * 1000 && ms > 0);
    const play = Live.secs("play");
    $("play").classList.toggle("on", s.config.show.play && g.play_on);
    $("play").classList.toggle("last", Number(play) <= 5);
    set($("play"), `:${play.padStart(2, "0")}`);
  },
};
