// The CS2 HUD's control panel: observer setup, live data, overview.
"use strict";
const $ = id => document.getElementById(id);
const esc = t => String(t == null ? "" : t).replace(/[&<>"]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const showUpdate = updateButton($("update"), $("version"));
let state = null, setup = null, live = null, logAfter = 0, filled = false;

async function post(url, body) {
  try {
    const r = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body || {}) });
    const data = await r.json();
    if (data.error) return { error: data.error };
    return data;
  } catch (e) { return { error: "The HUD isn't answering" }; }
}
function say(el, data, ok) {
  el.className = "msg " + (data.error ? "err" : "ok");
  el.textContent = data.error || ok || data.message || "";
}

// --- Observer setup ----------------------------------------------------------
const STATUS = {
  waiting: ["Waiting for CS2", "Launch CS2 below. The HUD reads it as soon as it sends game data."],
  player: ["CS2 connected, not spectating", "Only this player's data comes through: join as a spectator, through CSTV / FACEIT Playcast, or play a demo."],
  live: ["Getting game data", ""],
  lost: ["CS2 stopped sending", "No game data for a while: is CS2 still open?"],
};
function renderSetup(s) {
  setup = s;
  renderHlae(s.hlae);
  $("checks").innerHTML = s.checks.map(c => {
    const cls = c.ok === true ? "ok" : c.ok === false ? "bad" : "unknown";
    const mark = c.ok === true ? "✓" : c.ok === false ? "!" : "?";
    return `<div class="check ${cls}"><span class="dot">${mark}</span><div><b>${esc(c.label)}</b><small>${esc(c.detail)}</small></div></div>`;
  }).join("");
  $("launch-opts").textContent = s.launch_options;
  $("launch").disabled = !s.cs2 || s.running;
  $("launch").textContent = s.running ? "CS2 is running" : "Launch CS2";
  $("paths").innerHTML = [s.steam && `Steam: <code>${esc(s.steam)}</code>`, s.cfg_dir && `CS2 cfg folder: <code>${esc(s.cfg_dir)}</code>`].filter(Boolean).join("<br>");
  $("console-note").textContent = s.console.connected ? `Connected to CS2's console (port ${s.console.port}).`
    : `Not connected: CS2 opens its console on port ${s.console.port} when started with Launch CS2.`;
}
function renderHlae(h) {
  if (!h) return;
  if (document.activeElement !== $("hlae-on")) $("hlae-on").checked = !!h.on;
  if (document.activeElement !== $("hlae-path") && !$("hlae-path").dataset.typed) $("hlae-path").value = h.path || "";
  $("hlae-state").innerHTML = !h.found ? (h.bundled ? "The HLAE that comes with the app wasn't found: pick your HLAE folder." : "No HLAE.exe in that folder.")
    : `HLAE: ${esc(h.found)}<br>${h.connected ? `<b style="color:var(--ok,#5fd38d)">Connected to CS2</b> · ${h.messages} messages` : "Not connected (CS2 started through HLAE connects by itself)"}`;
}
$("hlae-on").onchange = async () => { const d = await post("/api/hlae", { on: $("hlae-on").checked }); say($("hlae-msg"), d, $("hlae-on").checked ? "HLAE mode on: Launch CS2 starts it through HLAE" : "HLAE mode off"); if (!d.error) { renderHlae(d.hlae); renderSetup(d.setup); } };
$("hlae-path").oninput = () => { $("hlae-path").dataset.typed = "1"; };
$("hlae-save").onclick = async () => { const d = await post("/api/hlae", { path: $("hlae-path").value.trim() }); say($("hlae-msg"), d, "Saved"); delete $("hlae-path").dataset.typed; if (!d.error) { renderHlae(d.hlae); renderSetup(d.setup); } };

async function loadSetup() {
  try { renderSetup(await (await fetch("/api/setup")).json()); } catch (e) {}
}
$("install").onclick = async () => { say($("setup-msg"), await post("/api/setup/install")); loadSetup(); };
$("launch").onclick = async () => { $("launch").disabled = true; say($("setup-msg"), await post("/api/launch")); setTimeout(loadSetup, 1500); };
$("join").onclick = async () => {
  const d = await post("/api/join", { text: $("join-text").value, password: $("join-pw").value });
  say($("join-msg"), d, d.sent ? "Sent: " + d.sent.join("; ") : "");
  if (!d.error) $("join-pw").value = "";
};
$("join-text").onkeydown = e => { if (e.key === "Enter") $("join").click(); };
async function sendCmd() {
  const cmd = $("cmd").value;
  const d = await post("/api/console", { cmd });
  if (d.error) alert(d.error); else $("cmd").value = "";
  setTimeout(loadConsole, 300);
}
$("send").onclick = sendCmd;
$("cmd").onkeydown = e => { if (e.key === "Enter") sendCmd(); };
$("hud-off").onclick = async () => { const d = await post("/api/observer", { on: true }); if (d.error) alert(d.error); };
$("hud-on").onclick = async () => { const d = await post("/api/observer", { on: false }); if (d.error) alert(d.error); };
$("save-path").onclick = async () => {
  const d = await post("/api/setup/path", { path: $("cs2-path").value });
  if (d.error) alert(d.error); else renderSetup(d);
};
const later = (el, fn) => { clearTimeout(el._t); el._t = setTimeout(fn, 500); };
$("opts").oninput = () => later($("opts"), () => post("/api/setup/options", { launch_options: $("opts").value }).then(d => d.checks && renderSetup(d)));
$("netcon").onchange = async () => { const d = await post("/api/setup/options", { netcon_port: +$("netcon").value }); if (d.error) alert(d.error); else renderSetup(d); };
$("auto-exec").onchange = () => post("/api/setup/options", { auto_exec: $("auto-exec").checked });
async function loadConsole() {
  try {
    const c = await (await fetch("/api/console")).json();
    const el = $("console");
    const atEnd = el.scrollTop + el.clientHeight >= el.scrollHeight - 4;
    el.textContent = c.lines.join("\n");
    if (atEnd) el.scrollTop = el.scrollHeight;
  } catch (e) {}
}

// --- Live data -----------------------------------------------------------------
const WIN = { elimination: "☠", bomb: "💣", defuse: "✂", time: "⏱" };
const name = id => ((live && live.players) || []).find(p => p.steamid === id)?.name || "";
function renderLive(m) {
  live = m;
  const st = STATUS[m.status] || STATUS.waiting;
  const bar = $("status-bar");
  bar.className = "status-bar " + m.status;
  $("status-title").textContent = st[0];
  $("status-text").textContent = m.status === "live"
    ? `${m.map.name} · round ${m.round.number} · ${m.rate} updates/s · watching ${name(m.observed) || "free camera"}`
    : st[1];
  for (const side of ["ct", "t"]) {
    const t = m.teams[side];
    $(side + "-name").textContent = t.name || (side === "ct" ? "Counter-Terrorists" : "Terrorists");
    $(side + "-score").textContent = t.score;
    $(side + "-info").textContent = `Timeouts ${t.timeouts} · loss streak ${t.loss_streak} · maps won ${t.series_won}`;
  }
  const facts = [["Map", m.map.name || "-"], ["Mode", m.map.mode || "-"], ["Map phase", m.map.phase || "-"], ["Round", m.round.number],
                 ["Round phase", m.round.phase || "-"], ["Clock", m.round.phase_name ? `${m.round.phase_name} ${m.round.ends_in.toFixed(1)} s` : "-"],
                 ["Updates/s", m.rate], ["Last update", m.age == null ? "-" : `${m.age} s ago`]];
  $("facts").innerHTML = facts.map(([k, v]) => `<span>${k} <b>${esc(v)}</b></span>`).join("");
  const head = `<tr><th>#</th><th>Player</th><th>Side</th><th>Health</th><th class="n">Armor</th><th class="n">$</th><th class="n">Equip</th>
    <th class="n">K</th><th class="n">A</th><th class="n">D</th><th class="n">ADR</th><th class="n">Rnd K</th><th>Weapon</th><th>Utility</th><th>Status</th></tr>`;
  $("players").innerHTML = head + m.players.map(p => {
    const flags = [p.has_bomb && "💣 bomb", p.kit && "kit", p.flashed > 0 && "flashed", p.burning > 0 && "burning", p.smoked > 0 && "in smoke"].filter(Boolean).join(", ");
    return `<tr class="${p.alive ? "" : "dead"} ${p.steamid === m.observed ? "observed" : ""}">
      <td>${p.slot}</td><td title="${esc(p.steamid)}">${esc(p.name)}</td><td class="${p.side === "ct" ? "ct" : "tt"}">${p.side.toUpperCase()}</td>
      <td><span class="hp"><i style="width:${p.health}%"></i></span>${p.health}</td><td class="n">${p.armor}${p.helmet ? " ⛑" : ""}</td>
      <td class="n">${p.money}</td><td class="n">${p.equip_value}</td><td class="n">${p.kills}</td><td class="n">${p.assists}</td><td class="n">${p.deaths}</td>
      <td class="n">${p.adr}</td><td class="n">${p.round_kills}</td><td>${esc(p.active)}</td><td>${esc(p.grenades.join(", "))}</td><td>${esc(flags)}</td></tr>`;
  }).join("");
  $("rounds").innerHTML = m.round_wins.length ? m.round_wins.map(r => `<span class="${r.side}" title="Round ${r.round}: ${r.side.toUpperCase()} by ${r.how}">${WIN[r.how] || r.round}</span>`).join("")
    : '<span style="width:auto;padding:0 8px">No rounds yet</span>';
  const b = m.bomb;
  $("bomb").innerHTML = b.state ? `Bomb: <b>${esc(b.state)}</b>${b.carrier ? ` (${esc(name(b.carrier))})` : ""}${b.countdown ? ` · ${b.countdown.toFixed(1)} s` : ""}` : "No bomb data";
  $("nades").innerHTML = m.grenades.length ? "<tr><th>Utility</th><th>Thrown by</th><th class='n'>Time</th></tr>" + m.grenades.map(g =>
    `<tr><td>${esc(g.type)}${g.flames ? ` (${g.flames} flames)` : ""}</td><td>${esc(name(g.owner))}</td><td class="n">${(g.effecttime || g.lifetime).toFixed(1)} s</td></tr>`).join("") : "";
}
$("show-raw").onchange = () => { $("raw").hidden = !$("show-raw").checked; loadRaw(); };
async function loadRaw() {
  if (!$("show-raw").checked) return;
  try { $("raw").textContent = JSON.stringify(await (await fetch("/api/raw")).json(), null, 2); } catch (e) {}
}
// (the game state streams in: at most 10 updates a second)
function stream() {
  const es = new EventSource("/api/stream");
  es.onmessage = e => { try { renderLive(JSON.parse(e.data)); } catch (err) {} };
  es.onerror = () => { es.close(); setTimeout(stream, 2000); };
}

// --- Overview ----------------------------------------------------------------------
function renderState(s) {
  state = s;
  showUpdate(s.app.update);
  const d = s.data;
  $("ov-data").innerHTML = `<div class="status-bar ${d.status}"><span class="dot"></span><div><b>${esc((STATUS[d.status] || STATUS.waiting)[0])}</b>
    <div class="note" style="margin:0">${d.updates} updates · ${d.rate}/s${d.map ? " · " + esc(d.map) : ""}${s.playing ? " · playing back " + esc(s.playing) : ""}</div></div></div>`;
  $("network").checked = !!s.config.allow_network;
  renderHud(s);
  renderSeries(s);
  renderVeto(s);
  renderFaceit(s);
  if (document.activeElement !== $("auto-hold")) $("auto-hold").value = (s.config.director || {}).hold || 6;
  $("rec").textContent = s.recording ? `■ Stop recording (${s.recording.updates} updates)` : "● Record game data";
  $("recs").innerHTML = s.recordings.length ? s.recordings.map(r => `<div class="item"><div class="grow">${esc(r.file)}<br><small>${(r.bytes / 1048576).toFixed(1)} MB</small></div>
      <button data-play="${esc(r.file)}">${s.playing === r.file ? "Stop" : "Play back"}</button></div>`).join("") : '<span class="note">No recordings yet.</span>';
  $("seen").innerHTML = s.players.length ? s.players.map(p => `<div class="item"><div class="grow">${esc(p.name)}<br><small>${esc(p.steamid)}</small></div></div>`).join("")
    : '<span class="note">Nobody yet.</span>';
  if (!filled) {
    filled = true;
    const c = s.config.cs2 || {};
    $("cs2-path").value = c.path || "";
    $("opts").value = c.launch_options || "";
    $("netcon").value = c.netcon_port || 2121;
    $("auto-exec").checked = c.auto_exec !== false;
    if (s.config.join && s.config.join.last) $("join-text").value = s.config.join.last;
  }
}
$("network").onchange = async () => { const d = await post("/api/network", { on: $("network").checked }); if (d.error) alert(d.error); else renderState(d); };
$("rec").onclick = async () => { const d = await post("/api/record", { on: !(state && state.recording) }); if (d.error) alert(d.error); poll(); };
$("recs").onclick = async e => {
  const f = e.target.dataset.play;
  if (f === undefined) return;
  const d = await post("/api/replay", { file: state.playing === f ? "" : f });
  if (d.error) alert(d.error);
  poll();
};

// --- The HUD ---------------------------------------------------------------------
function renderHud(s) {
  const ow = s.overlay_window || {};
  const sel = $("ow-screen");
  const want = (ow.screens || []).map((r, i) => `<option value="${i}">Screen ${i + 1} (${r[2]}x${r[3]})</option>`).join("") || '<option value="0">Main screen</option>';
  if (sel.dataset.h !== want) { sel.innerHTML = want; sel.dataset.h = want; }
  if (document.activeElement !== sel) sel.value = String((s.config.overlay_window || {}).screen || 0);
  $("ow-open").textContent = ow.open ? "Hide HUD on game" : "Show HUD on game";
  $("ow-open").disabled = ow.available === false && !ow.open;
  if (ow.available === false) say($("ow-msg"), { error: "Needs the SCC Broadcast Engine window (start the engine normally)." });
  $("ov-url").textContent = `http://${location.hostname}:${location.port}/overlay`;
  const sh = s.config.show || {};
  document.querySelectorAll("[data-show]").forEach(el => { el.checked = sh[el.dataset.show] !== false; });
  const sd = s.sides || {}, g = s.config;
  const nm = w => esc((g[w] && g[w].name) || (w === "left" ? "Left team" : "Right team"));
  const HOW = { lineups: "from the lineups", names: "from the team names", default: "CT on the left until the lineups are taken" };
  $("sides-now").innerHTML = sd.left ? `<b>${nm("left")}</b> on the left (${String(sd.left).toUpperCase()}), <b>${nm("right")}</b> on the right (${String(sd.right).toUpperCase()}) · ${esc(HOW[sd.how] || sd.how || "")}${g.sides && g.sides.swap ? " · swapped by hand" : ""}` : "";
}
// --- Map veto -----------------------------------------------------------------------
let vetoFilled = false;
function renderVeto(s, force) {
  const v = s.config.veto || {};
  if (vetoFilled && !force) return;
  vetoFilled = true;
  $("veto-form").value = v.form || "bo3";
  $("veto-a").value = v.team_a || "left";
  $("veto-pool").value = (v.pool || []).join(", ");
  drawVetoSteps(v);
}
function drawVetoSteps(v) {
  const form = $("veto-form").value, steps = v[form] || [];
  const g = (state && state.config) || {};
  const a = $("veto-a").value, b = a === "left" ? "right" : "left";
  const tn = t => t === "a" ? ((g[a] && g[a].name) || "Team A") : t === "b" ? ((g[b] && g[b].name) || "Team B") : "";
  const pool = $("veto-pool").value.split(",").map(x => x.trim()).filter(Boolean);
  const opt = (list, cur) => list.map(([val, label]) => `<option value="${esc(val)}"${val === cur ? " selected" : ""}>${esc(label)}</option>`).join("");
  $("veto-steps").innerHTML = "<tr><th>#</th><th>Action</th><th>Team</th><th>Map</th><th>Side</th><th>Side picked by</th></tr>" + steps.map((st, i) => `<tr data-i="${i}">
    <td>${i + 1}</td>
    <td><select data-k="action">${opt([["ban", "Ban"], ["pick", "Pick"], ["decider", "Decider"]], st.action)}</select></td>
    <td><select data-k="team">${opt([["a", tn("a")], ["b", tn("b")], ["", "—"]], st.team || "")}</select></td>
    <td><select data-k="map">${opt([["", "—"]].concat(pool.map(m => [m, m])), st.map || "")}</select></td>
    <td><select data-k="side">${opt([["", "—"], ["attack", "T (attack)"], ["defence", "CT (defence)"]], st.side || "")}</select></td>
    <td><select data-k="side_team">${opt([["", "—"], ["a", tn("a")], ["b", tn("b")]], st.side_team || "")}</select></td></tr>`).join("");
}
function vetoSteps() {
  return [...$("veto-steps").querySelectorAll("tr[data-i]")].map(tr => {
    const o = {};
    tr.querySelectorAll("select").forEach(sel => { o[sel.dataset.k] = sel.value; });
    return o;
  });
}
$("veto-form").onchange = () => drawVetoSteps((state && state.config.veto) || {});
$("veto-a").onchange = () => { const v = JSON.parse(JSON.stringify((state && state.config.veto) || {})); v[$("veto-form").value] = vetoSteps(); drawVetoSteps(v); };
$("veto-pool").onchange = $("veto-a").onchange;
$("veto-save").onclick = async () => {
  const body = { form: $("veto-form").value, team_a: $("veto-a").value, pool: $("veto-pool").value.split(",").map(x => x.trim()).filter(Boolean) };
  body[$("veto-form").value] = vetoSteps();
  const d = await post("/api/veto", body);
  say($("veto-msg"), d, "Veto saved and sent to the GFX Engine");
  if (!d.error) { renderState(d); renderVeto(d, true); }
};
$("veto-clear").onclick = async () => { const d = await post("/api/veto", { clear: true }); say($("veto-msg"), d, "Maps cleared"); if (!d.error) { renderState(d); renderVeto(d, true); } };

// --- FACEIT -----------------------------------------------------------------------
function renderFaceit(s, info) {
  const f = s.config.faceit || {};
  $("fc-key").placeholder = f.has_key ? "Saved (type to replace)" : "Server side key from developers.faceit.com";
  const teams = (info && info.teams) || f.teams || [];
  $("fc-state").innerHTML = f.match ? `Linked: ${esc(f.match)}<br>` + teams.map(t => `<b>${esc(t.name)}</b>: ${(t.players || []).map(p => esc(p.nickname || p.name)).join(", ")}`).join("<br>") : "";
}
$("fc-save").onclick = async () => { const d = await post("/api/faceit", { api_key: $("fc-key").value }); say($("fc-msg"), d, "Key saved"); $("fc-key").value = ""; if (!d.error) { renderState(d); renderFaceit(d); } };
$("fc-link").onclick = async () => {
  $("fc-msg").textContent = "Asking FACEIT…";
  const d = await post("/api/faceit", { match: $("fc-match").value });
  say($("fc-msg"), d, "Linked: lineups taken from FACEIT");
  if (!d.error) { renderState(d); renderFaceit(d, d.faceit_match); }
};

function renderSeries(s) {
  const ser = s.config.series || {}, g = s.config;
  $("ser-lname").textContent = (g.left && g.left.name) || "Left team";
  $("ser-rname").textContent = (g.right && g.right.name) || "Right team";
  $("ser-l").textContent = ser.left || 0; $("ser-r").textContent = ser.right || 0;
  if (document.activeElement !== $("ser-bo")) $("ser-bo").value = String(ser.best_of || 3);
  $("ser-auto").checked = ser.auto !== false;
  const maps = s.config.maps_played || [];
  $("ser-maps").innerHTML = maps.length ? maps.map((m, i) => `<div class="item"><div class="grow">Map ${i + 1}: <b>${esc(m.map)}</b><br><small>${esc(m.left_name || "Left")} ${m.left} : ${m.right} ${esc(m.right_name || "Right")}</small></div></div>`).join("") : '<span class="note">No maps finished yet.</span>';
}
document.querySelectorAll("[data-ser]").forEach(b => b.onclick = async () => {
  const side = b.dataset.ser, ser = (state && state.config.series) || {};
  const d = await post("/api/series", { [side]: Math.max(0, Math.min(9, (ser[side] || 0) + Number(b.dataset.d))) });
  if (!d.error) renderState(d); else alert(d.error);
});
$("ser-bo").onchange = async () => { const d = await post("/api/series", { best_of: Number($("ser-bo").value) }); if (!d.error) renderState(d); };
$("ser-auto").onchange = async () => { const d = await post("/api/series", { auto: $("ser-auto").checked }); if (!d.error) renderState(d); };
$("ser-reset").onclick = async () => { const d = await post("/api/series", { reset_maps: true }); if (!d.error) renderState(d); };
$("ow-open").onclick = async () => {
  const open = !(state && state.overlay_window && state.overlay_window.open);
  const d = await post("/api/overlay-window", { open, screen: Number($("ow-screen").value) || 0 });
  say($("ow-msg"), d, open ? "HUD shown on the game" : "HUD hidden");
  if (!d.error) renderState(d);
};
$("ow-screen").onchange = async () => {
  const d = await post("/api/overlay-window", { screen: Number($("ow-screen").value) || 0 });
  if (!d.error) renderState(d); else say($("ow-msg"), d);
};
document.querySelectorAll("[data-show]").forEach(el => el.onchange = async () => {
  const d = await post("/api/show", { [el.dataset.show]: el.checked });
  if (!d.error) renderState(d);
});
for (const [id, what, ok] of [["sides-swap", "swap", "Sides swapped"], ["sides-capture", "capture", "Lineups taken"], ["sides-clear", "clear", "Lineups forgotten"]]) {
  $(id).onclick = async () => { const d = await post("/api/sides", { do: what }); say($("sides-msg"), d, ok); if (!d.error) renderState(d); };
}
// --- Radar ----------------------------------------------------------------------
let radarShown = "";
function renderRadar(v) {
  const SRC = { game: "read from the game files", "built-in": "built-in numbers (the game files couldn't be read)", none: "no map data" };
  const lv = (v.levels || []).map(l => `${esc(l.name)}: ${l.image ? (l.image.includes("/custom/") ? "your picture" : "game picture") : "no picture"}`).join(" · ");
  $("radar-info").innerHTML = v.map ? `<b>${esc(v.map)}</b> · ${esc(SRC[v.source] || v.source)}${lv ? "<br>" + lv : ""}${v.problem ? `<br><span style="color:var(--warn,#e5b454)">${esc(v.problem)}</span>` : ""}` : "No map yet.";
  radarShown = v.map || "";
}
async function loadRadar() {
  try { renderRadar(await (await fetch("/api/radar?map=" + encodeURIComponent($("radar-map").value.trim()))).json()); } catch (e) {}
}
$("radar-load").onclick = loadRadar;
$("radar-refresh").onclick = async () => { const d = await post("/api/radar/refresh", { map: $("radar-map").value.trim() || radarShown }); say($("radar-msg"), d, "Read again"); if (!d.error) renderRadar(d); };
$("radar-pick").onclick = () => $("radar-file").click();
$("radar-file").onchange = () => {
  const f = $("radar-file").files[0];
  if (!f) return;
  const map = $("radar-map").value.trim() || radarShown;
  if (!map) { say($("radar-msg"), { error: "Type the map name first" }); return; }
  const rd = new FileReader();
  rd.onload = async () => { const d = await post("/api/radar/picture", { map, data: rd.result }); say($("radar-msg"), d, "Picture saved"); if (!d.error) renderRadar(d); };
  rd.readAsDataURL(f);
  $("radar-file").value = "";
};
setInterval(() => { if (!$("radar-map").value.trim() && location.hash.includes("hud")) loadRadar(); }, 5000);
loadRadar();

// --- Who to watch ---------------------------------------------------------------------
async function loadSuggest() {
  if (!location.hash.includes("live")) return;
  try {
    const d = await (await fetch("/api/suggest")).json();
    $("suggest").innerHTML = d.list.length ? d.list.slice(0, 4).map(p => `<div class="item"><div class="grow"><b class="${p.side === "t" ? "tt" : "ct"}">${esc(p.name)}</b> <small>slot ${p.slot}${p.watched ? " · watched now" : ""}</small><br><small>${esc((p.why || []).join(" · ") || "—")}</small></div>
      <button data-watch="${esc(p.steamid)}"${p.watched ? " disabled" : ""}>Watch</button></div>`).join("") : '<span class="note">Nobody alive.</span>';
    if (document.activeElement !== $("auto-obs")) $("auto-obs").checked = !!d.auto;
  } catch (e) {}
}
$("suggest").onclick = async e => {
  const id = e.target.dataset.watch;
  if (!id) return;
  const d = await post("/api/watch", { steamid: id });
  if (d.error) alert(d.error);
  loadSuggest();
};
$("auto-obs").onchange = () => post("/api/director", { auto: $("auto-obs").checked });
$("auto-hold").onchange = () => post("/api/director", { hold: Number($("auto-hold").value) || 6 });
setInterval(loadSuggest, 1000);

// --- Health -------------------------------------------------------------------------------
async function loadHealth() {
  if (!location.hash.includes("overview")) return;
  try {
    const d = await (await fetch("/api/health")).json();
    $("health").innerHTML = d.checks.map(c => {
      const cls = c.ok === true ? "ok" : c.ok === false ? "bad" : "unknown";
      const mark = c.ok === true ? "✓" : c.ok === false ? "!" : "–";
      return `<div class="check ${cls}"><span class="dot">${mark}</span><div><b>${esc(c.label)}</b><small>${esc(c.detail)}</small></div></div>`;
    }).join("");
  } catch (e) {}
}
setInterval(loadHealth, 3000);
$("cp-get").textContent = `http://127.0.0.1:${location.port}/api/companion`;
$("cp-post").textContent = `http://127.0.0.1:${location.port}/api/companion`;

async function poll() {
  try { renderState(await (await fetch("/api/state")).json()); } catch (e) {}
}
async function pollLog() {
  try {
    const d = await (await fetch("/api/log?after=" + logAfter)).json();
    const el = $("log");
    for (const l of d.lines) {
      logAfter = Math.max(logAfter, l.n || l.id || 0);
      const div = document.createElement("div");
      div.className = l.level || "";
      div.innerHTML = `<span class="t">${esc(l.time || "")}</span>${esc(l.message || l.text || "")}`;
      el.appendChild(div);
    }
    if (d.lines.length) el.scrollTop = el.scrollHeight;
  } catch (e) {}
}
setInterval(poll, 2000); poll();
setInterval(loadSetup, 3000); loadSetup();
setInterval(loadConsole, 1500);
setInterval(pollLog, 2000); pollLog();
setInterval(loadRaw, 1000);
stream();
