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
