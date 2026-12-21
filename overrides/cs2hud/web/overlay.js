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

  // ------------------------------------------------------------------ economy + round history
  const HOW = {
    elimination: '<svg viewBox="0 0 24 24"><path d="M12 2a9 9 0 0 0-9 9c0 3 1.5 5.3 4 6.7V21h10v-3.3c2.5-1.4 4-3.7 4-6.7a9 9 0 0 0-9-9zM8.5 9a2 2 0 1 1 0 4 2 2 0 0 1 0-4zm7 0a2 2 0 1 1 0 4 2 2 0 0 1 0-4z"/></svg>',
    bomb: '<svg viewBox="0 0 24 24"><path d="M3 7h18v12H3zm4 4v4h4v-4zM8 4h8v2H8z"/></svg>',
    defuse: '<svg viewBox="0 0 24 24"><path d="M14.7 3.3 11 7l1.4 1.4-6.9 6.9-1.4-1.4L2.7 15.3l6 6 1.4-1.4-1.4-1.4 6.9-6.9L17 13l3.7-3.7z"/></svg>',
    time: '<svg viewBox="0 0 24 24"><path d="M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm1 5v5.4l4 2.4-1 1.7-5-3V7z"/></svg>',
  };
  const money = (n) => "$" + Number(n || 0).toLocaleString("en-US");
  function buyType(eq, n) {
    const avg = n ? eq / n : 0;
    return avg < 1500 ? "ECO" : avg < 3800 ? "FORCE BUY" : "FULL BUY";
  }
  function drawEcon() {
    const el = $("#econ");
    const ph = (S.round || {}).phase_name || (S.round || {}).phase;
    const on = shown("econ") && S.status === "live" && ph === "freezetime";
    el.classList.toggle("hidden", !on);
    if (!on) return;
    let html = '<div class="row">';
    for (const [which, cls] of [["left", "l"], ["right", "r"]]) {
      const { side, t } = team(which);
      const ps = (S.players || []).filter((p) => p.side === side);
      const cash = ps.reduce((a, p) => a + (p.money || 0), 0);
      const eq = ps.reduce((a, p) => a + (p.equip_value || 0), 0);
      const streak = Math.min(4, Math.max(0, (t.loss_streak || 0) - 1));
      const bonus = 1400 + 500 * streak;
      html += '<div class="team ' + cls + '" style="flex:1"><div class="cell"><b>' + money(cash) + '</b><small>Team money</small></div>' +
        '<div class="cell"><b>' + money(eq) + '</b><small>Equipment</small></div>' +
        '<div class="cell"><b>' + money(bonus) + '</b><small>Loss bonus</small></div><div class="buy">' + buyType(eq, ps.length) + "</div></div>";
    }
    html += "</div>";
    const hist = S.history || [];
    if (hist.length) {
      const last = hist[hist.length - 1].round;
      const total = Math.max(24, last <= 24 ? 24 : 24 + Math.ceil((last - 24) / 6) * 6);
      const byR = {};
      for (const h of hist) byR[h.round] = h;
      let cells = "";
      const from = total > 24 ? total - 11 : 1; // overtime: the last 12 slots
      for (let r = from; r <= total; r++) {
        if (r > from && (r === 13 || (r > 24 && (r - 25) % 3 === 0))) cells += '<div class="gap"></div>';
        const h = byR[r];
        cells += h ? '<div class="r ' + (h.winner === "left" ? "l" : "rr") + '">' + (HOW[h.how] || "") + "<i>" + r + "</i></div>" : '<div class="r none"><i>' + r + "</i></div>";
      }
      html += '<div class="hist">' + cells + "</div>";
    }
    if (el.dataset.h !== html) { el.innerHTML = html; el.dataset.h = html; }
  }

  // ------------------------------------------------------------------ round win banner
  const HOWTXT = { elimination: "All enemies eliminated", bomb: "Bomb detonated", defuse: "Bomb defused", time: "Time ran out" };
  function drawWin() {
    const el = $("#win");
    const r = S.round || {};
    const on = shown("win") && S.status === "live" && r.phase === "over" && r.win_team;
    el.classList.toggle("hidden", !on);
    if (!on) { el.dataset.k = ""; return; }
    const which = team("left").side === r.win_team ? "left" : "right";
    const g = (S.global || {})[which] || {};
    const t = (S.teams || {})[r.win_team] || {};
    const hist = S.history || [];
    const h = hist.length ? hist[hist.length - 1] : null;
    const key = which + (r.number || "");
    if (el.dataset.k === key) return;
    el.dataset.k = key;
    el.style.setProperty("--c", "var(--" + which + ")");
    const src = g.logo ? (/^(https?:|data:)/.test(g.logo) ? g.logo : "logos/" + encodeURIComponent(g.logo.replace(/^.*[\\/]/, ""))) : "";
    const img = $(".logo img", el);
    if (src) img.setAttribute("src", src); else img.removeAttribute("src");
    $(".logo", el).style.display = src ? "" : "none";
    $(".txt b", el).textContent = (g.name || t.name || r.win_team.toUpperCase()) + " win the round";
    $(".txt small", el).textContent = h ? HOWTXT[h.how] || "" : "";
    // restart the animation
    el.style.animation = "none"; void el.offsetWidth; el.style.animation = "";
  }

  // ------------------------------------------------------------------ player cams
  // The watched player's webcam (SCC Player Cam app, Counter-Strike 2 mode):
  // every connected cam is opened straight to this page (WebRTC on the local
  // network; the HUD only passes the messages along) and kept open, so
  // switching players is a straight cut. Shown only once its picture plays.
  const CAM = { me: Math.random().toString(16).slice(2, 18), peers: {}, registered: false, key: "" };
  const camPost = (path, body) => fetch(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })
    .then((r) => r.json().then((d) => { if (!r.ok) throw new Error(d.error || r.status); return d; }));
  function camDrop(id) {
    const p = CAM.peers[id];
    if (!p) return;
    delete CAM.peers[id];
    try { p.pc.close(); } catch (e) { /* closed */ }
    p.video.remove();
  }
  function gathered(pc) {
    if (pc.iceGatheringState === "complete") return Promise.resolve();
    return new Promise((res) => { pc.addEventListener("icegatheringstatechange", () => { if (pc.iceGatheringState === "complete") res(); }); setTimeout(res, 2500); });
  }
  // (a cam on another network: its hidden "<id>.local" address -> where its messages came from)
  function unhide(sdp, ip) {
    if (ip && /^(127\.|::1$|::ffff:127\.)/.test(ip)) ip = /^localhost$/i.test(location.hostname) ? "127.0.0.1" : location.hostname;
    if (!sdp || !ip || !/^\d+\.\d+\.\d+\.\d+$/.test(ip)) return sdp;
    return sdp.replace(/^(a=candidate:\S+ \d+ \S+ \d+ )\S+\.local( \d+ typ host)/gm, "$1" + ip + "$2");
  }
  function camConnect(id) {
    const video = document.createElement("video");
    video.autoplay = video.muted = video.playsInline = true;
    $("#cam .videos").appendChild(video);
    const pc = new RTCPeerConnection({ iceServers: [] });
    CAM.peers[id] = { pc, video, started: Date.now() };
    pc.addTransceiver("video", { direction: "recvonly" });
    pc.ontrack = (e) => { video.srcObject = e.streams[0] || new MediaStream([e.track]); video.play().catch(() => {}); };
    pc.onconnectionstatechange = () => { if (pc.connectionState === "failed" || pc.connectionState === "closed") camDrop(id); };
    pc.createOffer().then((o) => pc.setLocalDescription(o)).then(() => gathered(pc))
      .then(() => camPost("api/cam/send", { to: id, from: CAM.me, data: { type: "offer", sdp: pc.localDescription.sdp } }))
      .catch(() => camDrop(id));
  }
  (async function camInbox() {
    if (HIDE.has("cams") || typeof RTCPeerConnection === "undefined") return;
    for (;;) {
      try {
        const r = await camPost("api/cam/poll", { id: CAM.me, wait: CAM.registered ? 20 : 0 });
        CAM.registered = true;
        for (const m of r.messages || []) {
          const p = CAM.peers[m.from];
          if (!p) continue;
          if (m.type === "answer" && p.pc.signalingState === "have-local-offer") p.pc.setRemoteDescription({ type: "answer", sdp: unhide(m.sdp, m.ip) }).catch(() => camDrop(m.from));
          else if (m.type === "bye") camDrop(m.from);
        }
      } catch (e) { await new Promise((res) => setTimeout(res, 2000)); }
    }
  })();
  addEventListener("pagehide", () => {
    for (const id of Object.keys(CAM.peers)) navigator.sendBeacon && navigator.sendBeacon("api/cam/send", new Blob([JSON.stringify({ to: id, from: CAM.me, data: { type: "bye" } })], { type: "text/plain" }));
  });
  function drawCam() {
    const box = $("#cam");
    const on = !HIDE.has("cams") && shown("cams");
    const pubs = on ? S.cams || [] : [];
    const key = pubs.map((p) => p.id).join(",") + "|" + CAM.registered;
    if (key !== CAM.key) {
      CAM.key = key;
      const want = {};
      for (const p of pubs) { want[p.id] = true; if (CAM.registered && !CAM.peers[p.id]) camConnect(p.id); }
      for (const id of Object.keys(CAM.peers)) if (!want[id]) camDrop(id);
    }
    for (const p of pubs) {
      const peer = CAM.peers[p.id];
      if (peer && peer.pc.connectionState !== "connected" && Date.now() - peer.started > 10000) { camDrop(p.id); CAM.key = ""; }
    }
    const w = (S.players || []).find((p) => p.steamid === S.observed);
    const cam = w && w.alive && S.status === "live" && shown("spec") ? pubs.find((p) => p.player && p.player.name === w.name) : null;
    const peer = cam && CAM.peers[cam.id];
    const ready = !!(peer && peer.video.readyState >= 2);
    if (ready) {
      for (const id of Object.keys(CAM.peers)) CAM.peers[id].video.classList.toggle("on", id === cam.id);
      box.style.setProperty("--c", "var(--" + (team("left").side === w.side ? "left" : "right") + ")");
    }
    box.classList.toggle("on", ready);
  }

  // ------------------------------------------------------------------ radar
  // Our own radar: the map picture from the game files (or one the user gave),
  // player dots moved smoothly between updates, the watched player's view,
  // smokes, fires, flying grenades and the bomb.
  const R = { map: "", info: null, imgs: {}, shown: {}, dead: {}, round: -1, cv: null, ctx: null, last: 0 };
  const UNITS = 1024; // radar pictures cover 1024 * scale game units
  function loadRadar(map) {
    R.map = map; R.info = null; R.imgs = {}; R.shown = {}; R.dead = {};
    if (!map) return;
    fetch("api/radar?map=" + encodeURIComponent(map)).then((r) => r.json()).then((info) => {
      if (R.map !== map) return;
      R.info = info;
      for (const l of info.levels || []) {
        if (!l.image) continue;
        const im = new Image();
        im.src = l.image;
        R.imgs[l.name] = im;
      }
      $("#radar").classList.toggle("levels", (info.levels || []).length > 1);
    }).catch(() => {});
  }
  function levelOf(z) {
    const ls = (R.info && R.info.levels) || [];
    for (const l of ls) if (z >= l.min && z < l.max) return l.name;
    return "default";
  }
  function drawRadar(now) {
    const box = $("#radar");
    const info = R.info;
    const on = shown("radar") && S && S.status === "live" && info && info.scale;
    box.classList.toggle("hidden", !on);
    if (!on) return;
    if (!R.cv) { R.cv = $("canvas", box); R.ctx = R.cv.getContext("2d"); }
    const c = R.ctx, W = R.cv.width, k = W / UNITS;
    const dt = Math.min(0.2, (now - (R.last || now)) / 1000);
    R.last = now;
    const P = (x, y) => [((x - info.pos_x) / info.scale) * k, ((info.pos_y - y) / info.scale) * k];
    const watched = (S.players || []).find((p) => p.steamid === S.observed);
    const lvl = watched && watched.position ? levelOf(watched.position[2]) : "default";
    setText($(".lvl i", box), lvl === "default" ? "UPPER" : lvl.toUpperCase());
    c.clearRect(0, 0, W, W);
    const im = R.imgs[lvl] || R.imgs.default;
    if (im && im.complete && im.naturalWidth) c.drawImage(im, 0, 0, W, W);
    else {
      c.strokeStyle = "rgba(255,255,255,.06)"; c.lineWidth = 2;
      for (let i = 1; i < 8; i++) { c.beginPath(); c.moveTo((i * W) / 8, 0); c.lineTo((i * W) / 8, W); c.moveTo(0, (i * W) / 8); c.lineTo(W, (i * W) / 8); c.stroke(); }
    }
    const rnd = (S.round || {}).number;
    if (rnd !== R.round) { R.round = rnd; R.dead = {}; }
    // Utility.
    for (const g of S.grenades || []) {
      const t = (g.type || "").toLowerCase();
      if (t === "inferno") {
        c.fillStyle = "rgba(255,120,40,.55)";
        for (const f of g.flame_points || []) { const [x, y] = P(f[0], f[1]); c.beginPath(); c.arc(x, y, (60 / info.scale) * k, 0, 7); c.fill(); }
        continue;
      }
      if (!g.position) continue;
      const [x, y] = P(g.position[0], g.position[1]);
      if (t === "smoke" && g.effecttime > 0) {
        c.fillStyle = "rgba(200,206,214,.6)"; c.beginPath(); c.arc(x, y, (144 / info.scale) * k, 0, 7); c.fill();
      } else {
        c.fillStyle = t === "flashbang" ? "#fff" : t === "frag" ? "#ee5b58" : "#c9d1dc";
        c.beginPath(); c.arc(x, y, 5, 0, 7); c.fill();
      }
    }
    // Players.
    const ease = Math.min(1, dt * 14);
    for (const p of S.players || []) {
      if (!p.position) continue;
      const tgt = P(p.position[0], p.position[1]);
      const sh = R.shown[p.steamid] || (R.shown[p.steamid] = tgt.slice());
      sh[0] += (tgt[0] - sh[0]) * ease; sh[1] += (tgt[1] - sh[1]) * ease;
      if (!p.alive) R.dead[p.steamid] = R.dead[p.steamid] || sh.slice();
    }
    const dim = (p) => (p.position && levelOf(p.position[2]) !== lvl ? 0.4 : 1);
    for (const p of S.players || []) {
      if (p.alive || !R.dead[p.steamid]) continue;
      const [x, y] = R.dead[p.steamid];
      c.globalAlpha = 0.7 * dim(p); c.strokeStyle = sideColorHex(p.side); c.lineWidth = 4;
      c.beginPath(); c.moveTo(x - 11, y - 11); c.lineTo(x + 11, y + 11); c.moveTo(x + 11, y - 11); c.lineTo(x - 11, y + 11); c.stroke();
    }
    c.globalAlpha = 1;
    const order = (S.players || []).filter((p) => p.alive && R.shown[p.steamid]).sort((a, b) => (a.steamid === S.observed) - (b.steamid === S.observed));
    for (const p of order) {
      const [x, y] = R.shown[p.steamid];
      const me = p.steamid === S.observed;
      const col = sideColorHex(p.side);
      c.globalAlpha = dim(p);
      if (me && p.forward) {
        const a = Math.atan2(-p.forward[1], p.forward[0]);
        const g = c.createRadialGradient(x, y, 0, x, y, 110);
        g.addColorStop(0, "rgba(255,255,255,.45)"); g.addColorStop(1, "rgba(255,255,255,0)");
        c.fillStyle = g; c.beginPath(); c.moveTo(x, y); c.arc(x, y, 110, a - 0.45, a + 0.45); c.closePath(); c.fill();
      }
      c.fillStyle = col; c.beginPath(); c.arc(x, y, me ? 19 : 16, 0, 7); c.fill();
      c.lineWidth = me ? 4 : 2; c.strokeStyle = me ? "#fff" : "rgba(0,0,0,.6)"; c.stroke();
      if (p.has_bomb) { c.strokeStyle = "#ee5b58"; c.lineWidth = 3; c.beginPath(); c.arc(x, y, 25, 0, 7); c.stroke(); }
      if ((p.flashed || 0) > 60) { c.fillStyle = "rgba(255,255,255,.8)"; c.beginPath(); c.arc(x, y, 16, 0, 7); c.fill(); }
      c.fillStyle = "#0d121a"; c.font = "700 " + (me ? 22 : 20) + "px 'S27 Narrow', sans-serif"; c.textAlign = "center"; c.textBaseline = "middle";
      c.fillText(String(p.slot === 0 ? 0 : p.slot), x, y + 1);
    }
    c.globalAlpha = 1;
    const b = S.bomb || {};
    if (b.position && b.state && b.state !== "carried") {
      const [x, y] = P(b.position[0], b.position[1]);
      const blink = b.state === "planted" || b.state === "defusing" ? 0.5 + 0.5 * Math.sin(now / 120) : 1;
      c.globalAlpha = 0.5 + 0.5 * blink; c.fillStyle = b.state === "defusing" ? "#66b5f4" : "#ee5b58";
      c.fillRect(x - 12, y - 12, 24, 24); c.strokeStyle = "#fff"; c.lineWidth = 3; c.strokeRect(x - 12, y - 12, 24, 24);
      c.globalAlpha = 1;
    }
  }
  // Canvas needs real colours, not CSS variables.
  function sideColorHex(side) {
    const which = team("left").side === side ? "left" : "right";
    return getComputedStyle(document.documentElement).getPropertyValue("--" + which).trim() || "#fff";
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
      if (k.noscope) tags.push("<em>NOSCOPE</em>");
      if (k.wallbang) tags.push("<em>WALL</em>");
      if (k.inair) tags.push("<em>AIR</em>");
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
    drawEcon();
    drawWin();
    drawCam();
    tickClock();
    const mapName = (S.map || {}).name || "";
    if (mapName !== R.map) loadRadar(mapName);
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
  const frame = (t) => { try { drawRadar(t); } catch (e) { /* next frame */ } requestAnimationFrame(frame); };
  requestAnimationFrame(frame);
  connect();
  // Test page: ?demo loads the state once from /api/overlay (no stream).
  if (Q.has("once")) fetch("api/overlay").then((r) => r.json()).then(apply).catch(() => {});
})();
