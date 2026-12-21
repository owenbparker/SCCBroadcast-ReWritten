// The CS2 scoreboard / post-game board. Same stream as the HUD (/api/stream).
(function () {
  "use strict";
  const Q = new URLSearchParams(location.search);
  const POST = Q.get("post") === "1";
  const MAPN = Q.has("map") ? Number(Q.get("map")) : null;
  const esc = (s) => String(s == null ? "" : s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
  const nice = (m) => (m || "").replace(/^(de|cs|ar)_/, "").replace(/_/g, " ");
  const logo = (l) => (!l ? "" : /^(https?:|data:)/.test(l) ? l : "logos/" + encodeURIComponent(l.replace(/^.*[\\/]/, "")));
  let last = "";

  function table(rows) {
    const best = rows.length ? Math.max(...rows.map((p) => p.kills || 0)) : -1;
    return "<table><tr><th>PLAYER</th><th>K</th><th>A</th><th>D</th><th>+/-</th><th>ADR</th><th>HS%</th><th>MULTI</th><th>MVP</th></tr>" +
      rows.map((p) => {
        const diff = (p.kills || 0) - (p.deaths || 0);
        const m = p.multi || [0, 0, 0, 0];
        const multi = m.map((n, i) => (n ? n + "×" + (i + 2) + "K" : "")).filter(Boolean).slice(-2).join(" ") || "–";
        return '<tr class="' + (p.kills === best && best > 0 ? "best" : "") + '"><td>' + esc(p.name) + '</td><td class="k">' + (p.kills || 0) + "</td><td>" + (p.assists || 0) + "</td><td>" + (p.deaths || 0) +
          '</td><td class="' + (diff ? "" : "dim") + '">' + (diff > 0 ? "+" : "") + diff + "</td><td>" + Math.round(p.adr || 0) + "</td><td>" + (p.hs_pct || 0) + '%</td><td class="dim" style="font-size:16px">' + multi + "</td><td>" + (p.mvps || 0) + "</td></tr>";
      }).join("") + "</table>";
  }

  function apply(S) {
    const g = S.global || {}, sides = S.sides || { left: "ct", right: "t" };
    const root = document.documentElement.style;
    if (g.left && g.left.color) root.setProperty("--left", g.left.color);
    if (g.right && g.right.color) root.setProperty("--right", g.right.color);
    if (!(g.left && g.left.color)) root.setProperty("--left", sides.left === "t" ? "#f0b34a" : "#66b5f4");
    if (!(g.right && g.right.color)) root.setProperty("--right", sides.right === "t" ? "#f0b34a" : "#66b5f4");
    const maps = S.maps_played || [];
    let mapName = (S.map || {}).name, ls, rs, players = S.postgame || {};
    if (MAPN !== null && maps[MAPN - 1]) {
      const m = maps[MAPN - 1];
      mapName = m.map; ls = m.left; rs = m.right; players = m.players || players;
    } else {
      ls = ((S.teams || {})[sides.left] || {}).score || 0;
      rs = ((S.teams || {})[sides.right] || {}).score || 0;
    }
    const ser = S.series || {};
    const label = POST ? (((S.map || {}).phase === "gameover" || MAPN !== null) ? "Map result" : "Score") : "Scoreboard";
    const half = (t) => '<div class="t ' + t + '">' + (logo((g[t === "l" ? "left" : "right"] || {}).logo) ? '<img src="' + esc(logo(g[t === "l" ? "left" : "right"].logo)) + '">' : "") +
      '<div class="nm">' + esc((g[t === "l" ? "left" : "right"] || {}).name || ((S.teams || {})[sides[t === "l" ? "left" : "right"]] || {}).name || (t === "l" ? "Team A" : "Team B")) + '</div><div class="sc">' + (t === "l" ? ls : rs) + "</div></div>";
    let html = '<div class="head">' + half("l") + '<div class="mid"><small>' + esc(label) + "</small><b>" + esc(nice(mapName)) + "</b>" +
      (POST && ser.best_of > 1 ? "<small>Series " + (ser.left || 0) + " – " + (ser.right || 0) + "</small>" : "") + "</div>" + half("r") + "</div>";
    html += '<div class="tables">' + table(players.left || []) + table(players.right || []) + "</div>";
    if (POST && maps.length) {
      html += '<div class="maps">' + maps.map((m, i) => '<div class="' + (MAPN === i + 1 ? "cur" : "") + '">Map ' + (i + 1) + " · " + esc(nice(m.map)) + "<b>" + m.left + " – " + m.right + "</b></div>").join("") + "</div>";
    }
    if (html !== last) { document.getElementById("board").innerHTML = html; last = html; }
  }

  function connect() {
    const es = new EventSource("api/stream");
    es.onmessage = (e) => { try { apply(JSON.parse(e.data)); } catch (x) {} };
    es.onerror = () => { es.close(); setTimeout(connect, 1500); };
  }
  connect();
})();
