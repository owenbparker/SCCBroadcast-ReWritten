// SCC CS2 HUD over the game. Reads /api/stream (the clean game model plus
// which side each Global team is on, the Global names/logos/colours and the
// show switches) and draws the top bar, side bars, watched player and our own
// kill feed. Nothing here talks to the game: the app does that.
(function () {
  "use strict";

  const Q = new URLSearchParams(location.search);
  const HIDE = new Set((Q.get("hide") || "").split(",").map((s) => s.trim()).filter(Boolean));
  const $ = (s, el) => (el || document).querySelector(s);
  const esc = (s) => String(s == null ? "" : s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

  // Weapon names as casters say them.
  const WEAPONS = {
    ak47: "AK-47", m4a1_silencer: "M4A1-S", m4a1_silencer_off: "M4A1-S", m4a1: "M4A4", awp: "AWP", ssg08: "SSG 08",
    sg556: "SG 553", aug: "AUG", famas: "FAMAS", galilar: "Galil AR", scar20: "SCAR-20", g3sg1: "G3SG1",
    usp_silencer: "USP-S", usp_silencer_off: "USP-S", hkp2000: "P2000", glock: "Glock-18", p250: "P250",
    fiveseven: "Five-SeveN", tec9: "Tec-9", cz75a: "CZ75-Auto", deagle: "Desert Eagle", revolver: "R8 Revolver",
    elite: "Dual Berettas", mac10: "MAC-10", mp9: "MP9", mp7: "MP7", mp5sd: "MP5-SD", ump45: "UMP-45",
    p90: "P90", bizon: "PP-Bizon", nova: "Nova", xm1014: "XM1014", mag7: "MAG-7", sawedoff: "Sawed-Off",
    m249: "M249", negev: "Negev", taser: "Zeus x27", knife: "Knife", knife_t: "Knife", bayonet: "Knife",
    hegrenade: "HE Grenade", flashbang: "Flashbang", smokegrenade: "Smoke", molotov: "Molotov",
    incgrenade: "Incendiary", inferno: "Fire", decoy: "Decoy", c4: "C4", planted_c4: "C4", world: "World",
  };
  const NADE = { hegrenade: "HE", flashbang: "F", smokegrenade: "S", molotov: "M", incgrenade: "I", decoy: "D" };
  const wname = (w) => {
    if (!w) return "";
    if (WEAPONS[w]) return WEAPONS[w];
    if (w.startsWith("knife") || w.startsWith("bayonet")) return "Knife";
    return w.replace(/_/g, " ");
  };

  const SVG = {
    armor: '<svg viewBox="0 0 24 24"><path d="M12 2 4 5v6c0 5 3.4 9.6 8 11 4.6-1.4 8-6 8-11V5z"/></svg>',
    helmet: '<svg viewBox="0 0 24 24"><path d="M12 3C7 3 3 7 3 12v3h4l2 3h9a3 3 0 0 0 3-3v-3c0-5-4-9-9-9zm-1 4h2v5h-2z"/></svg>',
    kit: '<svg viewBox="0 0 24 24"><path d="M14.7 3.3 11 7l1.4 1.4-6.9 6.9-1.4-1.4L2.7 15.3l6 6 1.4-1.4-1.4-1.4 6.9-6.9L17 13l3.7-3.7z"/></svg>',
    bomb: '<svg viewBox="0 0 24 24"><path d="M3 7h18v12H3zm2 2v8h14V9zm2 2h4v4H7zm6 0h4v1h-4zm0 2h4v1h-4zM8 4h8v2H8z"/></svg>',
    skull: '<svg viewBox="0 0 24 24"><path d="M12 2a9 9 0 0 0-9 9c0 3 1.5 5.3 4 6.7V21h2v-2h2v2h2v-2h2v2h2v-3.3c2.5-1.4 4-3.7 4-6.7a9 9 0 0 0-9-9zM8.5 9A2 2 0 1 1 8.5 13 2 2 0 0 1 8.5 9zm7 0a2 2 0 1 1 0 4 2 2 0 0 1 0-4z"/></svg>',
  };

  let S = null; // last state from the app
  let clock = { phase: "", ends: 0, at: 0, total: 0 };
  const rows = { l: [], r: [] };
  const feedEls = new Map();

  function shown(part) {
    if (HIDE.has(part)) return false;
    const sh = (S && S.show) || {};
    return sh[part] !== false;
  }

  // ------------------------------------------------------------------ top bar
  function team(which) {
    // Global team for a screen side + the game side (ct/t) it plays on now.
    const g = ((S.global || {})[which]) || {};
    const side = ((S.sides || {})[which]) || (which === "left" ? "ct" : "t");
    const t = ((S.teams || {})[side]) || {};
    return { g, side, t };
  }

  function setText(el, v) {
    const s = String(v);
    if (el.textContent !== s) el.textContent = s;
  }

  function drawTop() {
    const top = $("#top");
    const on = shown("top") && S.status === "live";
    top.classList.toggle("hidden", !on);
    if (!on) return;
    for (const [which, cls] of [["left", "l"], ["right", "r"]]) {
      const { g, t } = team(which);
      const half = $(".half." + cls, top);
      setText($(".name i", half), g.name || t.name || (which === "left" ? "Team A" : "Team B"));
      setText($(".score i", half), t.score || 0);
      const img = $(".logo img", half);
      const src = g.logo ? (/^(https?:|data:)/.test(g.logo) ? g.logo : "logos/" + encodeURIComponent(g.logo.replace(/^.*[\\/]/, ""))) : "";
      if (img.getAttribute("src") !== src) {
        if (src) img.setAttribute("src", src);
        else img.removeAttribute("src");
      }
      $(".logo", half).style.display = src ? "" : "none";
      const left = t.timeouts == null ? 0 : t.timeouts;
      const tos = $(".tos", half);
      const want = Array.from({ length: 3 }, (_, i) => (i < left ? "<b></b>" : '<b class="used"></b>')).join("");
      if (tos.innerHTML !== want) tos.innerHTML = want;
    }
    const r = S.round || {};
    const ph = r.phase_name || r.phase || "";
    let strip = "ROUND " + (r.number || 1);
    const m = S.map || {};
    if (m.phase === "warmup" || ph === "warmup") strip = "WARMUP";
    else if (ph.startsWith("timeout")) strip = "TECHNICAL TIMEOUT";
    else if (ph === "paused") strip = "MATCH PAUSED";
    else if (m.phase === "intermission") strip = "HALF TIME";
    else if (m.phase === "gameover") strip = "MATCH OVER";
    if (m.name) strip += "  ·  " + m.name.replace(/^(de|cs|ar)_/, "").toUpperCase();
    setText($("#strip i"), strip);
  }

  function syncClock() {
    const r = S.round || {};
    const ph = r.phase_name || "";
    const ends = Number(r.ends_in) || 0;
    const now = performance.now() / 1000;
    const local = clock.ends - (now - clock.at);
    // Keep the local count unless the game moved it by more than half a second.
    if (ph !== clock.phase || Math.abs(local - ends) > 0.5) {
      let total = clock.total;
      if (ph !== clock.phase) total = ph === "bomb" ? 40 : ph === "defuse" ? (ends > 5.5 ? 10 : 5) : ends;
      clock = { phase: ph, ends, at: now, total: Math.max(total, ends) };
    }
  }

  function tickClock() {
    if (!S) return;
    const el = $("#clock");
    const now = performance.now() / 1000;
    const left = Math.max(0, clock.ends - (now - clock.at));
    const ph = clock.phase;
    const r = S.round || {};
    let label = "";
    let txt;
    if (ph === "bomb" || ph === "defuse") txt = left.toFixed(1);
    else txt = Math.floor(left / 60) + ":" + String(Math.floor(left % 60)).padStart(2, "0");
    if (ph === "freezetime") label = "BUY TIME";
    else if (ph === "bomb") label = "BOMB PLANTED";
    else if (ph === "defuse") label = "DEFUSING";
    else if (ph === "warmup") label = "WARMUP";
    else if (ph && ph.startsWith("timeout")) label = "TIMEOUT";
    else if (ph === "paused") label = "PAUSED";
    else if (ph === "over") {
      const w = r.win_team;
      const who = w ? (team("left").side === w ? team("left") : team("right")) : null;
      label = who ? "ROUND WON" : "ROUND OVER";
      txt = who ? (who.g.short || who.g.name || who.t.name || w.toUpperCase()) : "—";
    }
    el.className = ph === "bomb" ? "bomb" : ph === "defuse" ? "defuse" : ph === "over" ? "over" : "";
    setText($(".time i", el), txt);
    setText($(".label i", el), label);
    if (ph === "bomb" || ph === "defuse") {
      $(".bar b", el).style.width = (clock.total ? (left / clock.total) * 100 : 0).toFixed(2) + "%";
    }
  }

  // ------------------------------------------------------------------ side bars
  function makeRow() {
    const d = document.createElement("div");
    d.className = "pl";
    d.innerHTML =
      '<div class="slot"></div><div class="main"><div class="row1"><div class="nm"></div><div class="hpn"></div>' +
      '<div class="skull">' + SVG.skull + "</div></div>" +
      '<div class="row2"><div class="ic"></div><div class="wp"></div><div class="nades"></div><div class="money"></div><div class="kda"></div></div></div>' +
      '<div class="hpbar"><div class="trail"></div><div class="now"></div></div><div class="flash"></div>';
    return d;
  }

  function drawSide(which, cls) {
    const box = $(which === "left" ? "#side-left" : "#side-right");
    const on = shown("sides") && S.status === "live";
    box.style.display = on ? "" : "none";
    if (!on) return;
    const side = team(which).side;
    const ps = (S.players || []).filter((p) => p.side === side).slice(0, 5);
    const list = rows[cls];
    while (list.length < ps.length) {
      const d = makeRow();
      box.appendChild(d);
      list.push(d);
    }
    while (list.length > ps.length) list.pop().remove();
    const freeze = (S.round || {}).phase === "freezetime";
    ps.forEach((p, i) => {
      const d = list[i];
      d.classList.toggle("dead", !p.alive);
      d.classList.toggle("low", p.alive && p.health <= 25);
      d.classList.toggle("watched", !!S.observed && S.observed === p.steamid);
      setText($(".slot", d), p.slot === 0 ? 10 : p.slot);
      setText($(".nm", d), p.name);
      setText($(".hpn", d), p.health);
      const hp = Math.max(0, Math.min(100, p.health)) + "%";
      $(".now", d).style.width = hp;
      $(".trail", d).style.width = hp;
      let ic = "";
      if (p.alive && p.armor > 0) ic += "<span>" + (p.helmet ? SVG.helmet : SVG.armor) + "</span>";
      if (p.alive && p.kit) ic += "<span>" + SVG.kit + "</span>";
      if (p.alive && p.has_bomb) ic += '<span class="bomb">' + SVG.bomb + "</span>";
      const icEl = $(".ic", d);
      if (icEl.innerHTML !== ic) icEl.innerHTML = ic;
      setText($(".wp", d), p.alive ? wname(primary(p)) : "");
      const nd = p.alive ? (p.grenades || []).map((n) => "<b>" + (NADE[n] || "?") + "</b>").join("") : "";
      const nEl = $(".nades", d);
      if (nEl.innerHTML !== nd) nEl.innerHTML = nd;
      // Money during buy time and when dead; K/D otherwise.
      const showMoney = freeze || !p.alive;
      setText($(".money", d), showMoney ? "$" + p.money : "");
      setText($(".kda", d), showMoney ? "" : p.kills + "/" + p.deaths);
      $(".flash", d).style.opacity = p.alive ? Math.min(0.85, (p.flashed || 0) / 255).toFixed(2) : 0;
    });
  }

  // The gun worth showing: the one in hand, else the best one carried.
  function primary(p) {
    const ws = p.weapons || [];
    const act = ws.find((w) => w.active);
    if (act && act.type !== "Grenade" && act.type !== "C4") return act.name;
    const order = ["Rifle", "SniperRifle", "Submachine Gun", "Machine Gun", "Shotgun", "Pistol", "Knife"];
    for (const k of order) {
      const w = ws.find((x) => x.type === k);
      if (w) return w.name;
    }
    return p.active || "";
  }

  // ------------------------------------------------------------------ watched player
  function drawSpec() {
    const el = $("#spec");
    const p = (S.players || []).find((x) => x.steamid === S.observed);
    const on = shown("spec") && S.status === "live" && p && p.alive;
    el.classList.toggle("hidden", !on);
    if (!on) return;
    const which = team("left").side === p.side ? "left" : "right";
    el.style.setProperty("--c", "var(--" + which + ")");
    const act = (p.weapons || []).find((w) => w.active) || {};
    const ammo = act.ammo_max > 0 ? act.ammo + "<small> / " + act.reserve + "</small>" : "";
    const nd = (p.grenades || []).map((n) => "<b>" + (NADE[n] || "?") + "</b>").join("");
    const html =
      '<div class="edge"></div><div class="who"><div class="nm">' + esc(p.name) + "</div>" +
      '<div class="st"><span>K<b>' + p.kills + "</b></span><span>A<b>" + p.assists + "</b></span><span>D<b>" + p.deaths +
      "</b></span><span>ADR<b>" + Math.round(p.adr || 0) + "</b></span><span>$<b>" + p.money + "</b></span>" +
      (p.round_kills ? "<span><b style=\"margin:0;color:var(--gold)\">" + p.round_kills + "K</b></span>" : "") + "</div></div>" +
      '<div class="hp"><div class="n">' + p.health + '</div><div class="a">' + (p.armor ? (p.helmet ? "HELMET " : "ARMOR ") + p.armor : "NO ARMOR") + "</div></div>" +
      '<div class="wp"><div class="w">' + esc(wname(act.name || p.active)) + '</div><div class="am">' + ammo + '</div><div class="nades">' + nd + "</div></div>";
    if (el.dataset.h !== html) {
      el.innerHTML = html;
      el.dataset.h = html;
    }
  }

  // ------------------------------------------------------------------ kill feed
  const KEEP = 7;
  function sideColor(side) {
    if (!side) return "#fff";
    return team("left").side === side ? "var(--left)" : "var(--right)";
  }
  function drawFeed() {
    const box = $("#feed");
    const on = shown("feed") && S.status === "live";
    box.style.display = on ? "" : "none";
    const ks = on ? (S.kills || []).filter((k) => (k.age || 0) < KEEP).slice(-5) : [];
    const keep = new Set(ks.map((k) => k.id));
    for (const [id, el] of feedEls) {
      if (!keep.has(id) && !el.classList.contains("old")) {
        el.classList.add("old");
        setTimeout(() => { el.remove(); feedEls.delete(id); }, 500);
      }
    }
    for (const k of ks) {
      if (feedEls.has(k.id)) continue;
      const el = document.createElement("div");
      el.className = "kill";
      if (S.observed && k.killer && k.killer.steamid === S.observed) el.classList.add("mine");
      const tags = [];
      if (k.blind) tags.push("<em>BLIND</em>");
      if (k.smoke) tags.push("<em>SMOKE</em>");
      if (k.headshot) tags.push("<em>HS</em>");
      if (k.teamkill) tags.push("<em>TEAM</em>");
      const killer = k.killer
        ? '<span style="color:' + sideColor(k.killer.side) + '">' + esc(k.killer.name) + "</span>" +
          (k.assister ? '<span class="as">+ ' + esc(k.assister.name) + "</span>" : "")
        : "";
      el.innerHTML =
        killer + '<span class="w">' + esc(wname(k.weapon)) + tags.join("") + "</span>" +
        '<span style="color:' + sideColor(k.victim && k.victim.side) + '">' + esc(k.victim ? k.victim.name : "") + "</span>";
      box.appendChild(el);
      feedEls.set(k.id, el);
    }
  }

  // ------------------------------------------------------------------ main
  function apply(st) {
    S = st;
    const g = S.global || {};
    const root = document.documentElement.style;
    root.setProperty("--left", (g.left && g.left.color) || (team("left").side === "t" ? "#f0b34a" : "#66b5f4"));
    root.setProperty("--right", (g.right && g.right.color) || (team("right").side === "t" ? "#f0b34a" : "#66b5f4"));
    syncClock();
    drawTop();
    drawSide("left", "l");
    drawSide("right", "r");
    drawSpec();
    drawFeed();
    tickClock();
  }

  function connect() {
    let es;
    try {
      es = new EventSource("api/stream");
    } catch (e) {
      setTimeout(connect, 2000);
      return;
    }
    es.onmessage = (ev) => {
      try { apply(JSON.parse(ev.data)); } catch (e) { /* keep the last frame */ }
    };
    es.onerror = () => { es.close(); setTimeout(connect, 1500); };
  }

  setInterval(tickClock, 100);
  connect();
  // Test page: ?demo loads the state once from /api/overlay (no stream).
  if (Q.has("once")) fetch("api/overlay").then((r) => r.json()).then(apply).catch(() => {});
})();
