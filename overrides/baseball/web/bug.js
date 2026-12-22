// Baseball's scorebug (what's shared: overrides/sports/web/overlay.js).
window.BUG = {
  css: `#mid { width: 330px; display: flex; align-items: center; justify-content: space-between; padding: 0 20px; }
    #inning { font-size: 48px; display: flex; align-items: center; gap: 9px; } #inning i { border: 11px solid transparent; }
    #inning i.top { border-bottom: 15px solid #d3202e; border-top: 0; } #inning i.bot { border-top: 15px solid #d3202e; border-bottom: 0; } #inning i.none { display: none; }
    #bases { position: relative; width: 84px; height: 62px; }
    #bases i { position: absolute; width: 27px; height: 27px; transform: rotate(45deg); border: 3px solid #101216; transition: background .25s; }
    #bases i:nth-child(1) { right: 5px; bottom: 7px; } #bases i:nth-child(2) { left: 28.500px; top: 6px; } #bases i:nth-child(3) { left: 5px; bottom: 7px; }
    #bases i.on { background: #f0a51e; }
    #count { font-size: 42px; text-align: center; } #outs { display: flex; gap: 7px; justify-content: center; margin-top: 8px; }
    #outs i { width: 15px; height: 15px; border-radius: 50%; border: 2.500px solid #101216; } #outs i.on { background: #d3202e; border-color: #d3202e; }
    #mid.still { justify-content: center; } #mid.still > :not(#inning) { display: none; }`,
  mid: '<div id="inning"><i></i><span></span></div><div id="bases"><i></i><i></i><i></i></div><div><div id="count"></div><div id="outs"><i></i><i></i></div></div>',
  // The pitcher's count, under the team in the field.
  foot: (t, s) => s.config.show.pitches && !t.batting && !s.game.over && !s.game.between && t.pitches ? { html: `<span>Pitches ${t.pitches}</span>` } : null,
  marker: t => t.batting,
  update(s) {
    const g = s.game, still = g.over || g.between;
    $("mid").classList.toggle("still", still);
    set($("inning").lastChild, still ? g.period_text : g.inning);
    $("inning").firstChild.className = still ? "none" : g.bottom ? "bot" : "top";
    g.base.forEach((on, i) => $("bases").children[i].classList.toggle("on", on));
    set($("count"), g.count);
    [0, 1].forEach(i => $("outs").children[i].classList.toggle("on", g.outs > i));
  },
};
