// Basketball's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  mid: '<div id="clock"></div><div id="under"><div id="period"></div><div class="cell" id="shot"></div></div>',
  sub(t, s) {
    if (!s.config.show.timeouts) return "";
    // (as many marks as this part of the game started with, or as are left)
    const r = s.config.rules, p = s.game.period;
    const had = p > r.periods ? r.timeouts_ot : r.timeouts_second >= 0 && p > r.periods / 2 ? r.timeouts_second : r.timeouts_first;
    return { pips: [t.timeouts, Math.max(had, t.timeouts)] };
  },
  marker: (t, s) => s.config.show.possession && t.arrow,
  foot: (t, s) => s.config.show.fouls ? { html: `<span>Fouls ${t.fouls}</span><b>${t.bonus}</b>` } : null,
  update: s => set($("period"), s.game.period_text),
  tick(s) {
    const ms = Live.timer("clock"), shot = s.game.shot_blank ? "" : Live.secs("shot");
    $("clock").classList.toggle("last", ms < 60000 && ms > 0);
    $("shot").classList.toggle("on", s.config.show.shot && shot !== "" && ms > 0);
    $("shot").classList.toggle("last", Number(shot) <= 5);
    set($("shot"), shot);
  },
};
