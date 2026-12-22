// The operator page of every sport: sport.js (each sport's own) says what's on
// its desk; every button is one POST /api/action.
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const all = sel => document.querySelectorAll(sel);

document.title = `${SPORT.title} Control`;
document.querySelector("header h1").textContent = SPORT.title;
document.documentElement.style.setProperty("--accent", SPORT.accent);
window.SHELL = { app: SPORT.title, logo: "assets/icon.svg", pages: [{ id: "game", label: "Game", icon: "live" }, { id: "setup", label: "Setup", icon: "settings" }, { id: "engine", label: "GFX Engine", icon: "engine", group: "Connections" }] };

let sayTimer;
function say(text) {
  $("say").textContent = text;
  $("say").hidden = false;
  clearTimeout(sayTimer);
  sayTimer = setTimeout(() => { $("say").hidden = true; }, 4000);
}
async function post(path, body) {
  try {
    const r = await fetch(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    const d = await r.json();
    if (!r.ok || d.error) throw new Error(d.error || `HTTP ${r.status}`);
    Live.take(d);
    return true;
  } catch (e) { say(e.message); return false; }
}
const act = body => post("/api/action", body);

// --- the game -----------------------------------------------------------------

for (const box of all(".team")) {
  const s = box.dataset.side;
  box.innerHTML = `<div class="top"><img alt="" hidden><b></b>${SPORT.top ? SPORT.top(s) : ""}</div><div class="score num" data-v="${s}.score"></div>${SPORT.team(s)}`;
}
document.querySelector(".mid").innerHTML = `<div class="period" id="period"></div>${SPORT.mid()}
  ${Desk.grid(2, '<button data-act=\'{"do":"undo"}\' id="undo"></button>', '<button id="bug"></button>')}`;

const same = spec => { const [path, is = "true"] = spec.split("="); return String(Live.get(path)) === is; };
document.addEventListener("click", e => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.act) act(JSON.parse(b.dataset.off && b.classList.contains("on") ? b.dataset.off : b.dataset.act));
  if (b.dataset.copy) {
    navigator.clipboard.writeText($(b.dataset.copy).textContent).then(() => { b.textContent = "Copied"; setTimeout(() => { b.textContent = "Copy"; }, 1200); }, () => say("Couldn't copy: select the address and press Ctrl+C"));
  }
  b.blur(); // (or Space would press it again instead of running the clock)
});

const running = () => !!Live.state() && Live.state().game.timers.clock?.dir !== 0 && (Live.timer("clock") > 0 || !!Live.state().game.timers.end);
const toggle = () => act({ do: "clock", mode: running() ? "stop" : "start" });
if ($("go")) {
  $("go").onclick = toggle;
  $("setclock").onsubmit = async e => {
    e.preventDefault();
    const m = /^(?:(\d{1,3}):)?(\d{1,4}(?:\.\d+)?)$/.exec($("clocktext").value.trim());
    if (!m) return say("Type the clock like 4:32 or 12.5");
    if (await act({ do: "clock", set: Math.round(((+m[1] || 0) * 60 + +m[2]) * 1000) })) { $("clocktext").value = ""; $("clocktext").blur(); }
  };
}
$("bug").onclick = () => post("/api/config", { show: { bug: !Live.state().config.show.bug } });
// New game: a second press says yes.
let sure;
$("newgame").onclick = () => {
  const b = $("newgame");
  clearTimeout(sure);
  const reset = () => { delete b.dataset.sure; b.textContent = "Start a new game"; b.classList.remove("on"); };
  if (b.dataset.sure) { reset(); act({ do: "new_game" }); return; }
  b.dataset.sure = "1"; b.textContent = "Press again to clear this game"; b.classList.add("on");
  sure = setTimeout(reset, 4000);
};

const KEYS = { ...SPORT.keys, z: { do: "undo" } };
$("keys").innerHTML = `Keys: ${SPORT.keyNote.replace(/\[(.+?)\]/g, "<kbd>$1</kbd>")} · <kbd>Z</kbd> undo.${$("go") ? " Undo never moves a running clock." : ""}`;
document.addEventListener("keydown", e => {
  if (e.repeat || e.ctrlKey || e.altKey || e.metaKey || e.target.closest("input, select, textarea")) return;
  // (only while the Game page is what's on screen)
  if (!$("period").offsetParent) return;
  const key = e.key.toLowerCase();
  if (e.key === " " && $("go")) { e.preventDefault(); toggle(); } else if (Object.hasOwn(KEYS, key)) { e.preventDefault(); act(KEYS[key]); }
});
if (SPORT.setup) SPORT.setup({ act, say });

// --- setup ---------------------------------------------------------------------

const RULES = SPORT.rules;
$("rules").innerHTML = RULES.map(([k, label]) => `<div><label for="r-${k}">${label}</label><input type="number" step="any" id="r-${k}"></div>`).join("");
for (const [k, , per = 1] of RULES) $("r-" + k).onchange = e => {
  if (e.target.value === "") return Live.take(Live.state());
  post("/api/config", { rules: { [k]: Math.round(+e.target.value * per) } });
};
const checks = (kind, list) => list.map(([k, label]) => `<label><input type="checkbox" data-${kind}="${k}"> ${label}</label>`).join("");
$("shows").innerHTML = checks("show", [...SPORT.shows, ["logos", "Logos"]]);
$("shows").onchange = e => post("/api/config", { show: { [e.target.dataset.show]: e.target.checked } });
if (SPORT.options) {
  $("options").innerHTML = `<h2 style="margin-top:18px">While you run the game</h2>${checks("option", SPORT.options)}`;
  $("options").onchange = e => post("/api/config", { options: { [e.target.dataset.option]: e.target.checked } });
}
$("teams").innerHTML = ["left", "right"].map(s => `<div class="row" style="align-items:flex-end" data-team="${s}">
  <div style="flex:3"><label>${s === "left" ? "Left" : "Right"} team</label><input data-k="name" maxlength="80"></div>
  <div style="flex:1.9"><label>Short</label><input data-k="short" maxlength="8"></div>
  <div style="flex:.8"><label>Colour</label><input type="color" data-k="color"></div></div>`).join("");
$("teams").onchange = e => post("/api/config", { [e.target.closest("[data-team]").dataset.team]: { [e.target.dataset.k]: e.target.value } });
$("presets").onclick = e => { const b = e.target.closest("[data-preset]"); if (b) post("/api/config", { ruleset: b.dataset.preset }); };

const put = (el, v) => { if (document.activeElement !== el && el.value !== String(v)) el.value = v; };
const words = (el, t) => { t = String(t ?? ""); if (el.textContent !== t) el.textContent = t; };

Live.on(s => {
  const g = s.game, c = s.config;
  for (const box of all(".team")) {
    const side = box.dataset.side, t = c[side], img = box.querySelector("img"), src = Live.logo(t);
    box.style.setProperty("--c", Live.colour(t, side));
    if (src && img.getAttribute("src") !== src) img.src = src;
    img.hidden = !src;
    words(box.querySelector(".top b"), t.name || s.names[side]);
  }
  for (const el of all(".pens [data-side]")) el.style.setProperty("--c", Live.colour(c[el.dataset.side], el.dataset.side));
  for (const el of all("[data-name]")) words(el, s.names[el.dataset.name]);
  for (const el of all("[data-kicks]")) words(el, g[el.dataset.kicks].kicks.map(x => x ? "●" : "✕").join(" ") || "–");
  for (const el of all("[data-v]")) words(el, Live.get(el.dataset.v));
  for (const el of all("[data-lit]")) el.classList.toggle("on", same(el.dataset.lit));
  for (const el of all("[data-hide]")) el.hidden = !same(el.dataset.hide);
  words($("period"), g.period_long + (/^(END|HALF|FINAL|HT|FT|AET|ET HT)/.test(g.period_text) ? ` · ${g.period_text}` : ""));
  words($("undo"), g.undo ? `Undo: ${g.undo}` : "Nothing to undo");
  $("undo").disabled = !g.undo;
  $("bug").classList.toggle("on", c.show.bug);
  words($("bug"), c.show.bug ? "Scorebug on air" : "Scorebug off air");
  for (const [k, , per = 1] of RULES) put($("r-" + k), +(c.rules[k] / per).toFixed(2));
  for (const el of all("[data-show]")) el.checked = c.show[el.dataset.show];
  for (const el of all("[data-option]")) el.checked = c.options[el.dataset.option];
  for (const el of all("[data-team] input")) {
    const v = c[el.closest("[data-team]").dataset.team][el.dataset.k];
    put(el, el.type === "color" ? (/^#[0-9a-f]{6}$/i.test(v) ? v : "#444444") : v);
  }
  $("presets").innerHTML = [...s.presets, ...(c.ruleset === "custom" ? [{ id: "", name: "Custom" }] : [])]
    .map(p => `<button ${p.id ? `data-preset="${esc(p.id)}"` : "disabled"} class="${p.id === c.ruleset || !p.id ? "on" : ""}">${esc(p.name)}</button>`).join("");
  words($("url"), `http://127.0.0.1:${s.app.port}/overlay`);
  $("lanbox").hidden = !s.app.lan_url;
  words($("lan"), `${s.app.lan_url}/overlay`);
  if (SPORT.update) SPORT.update(s);
  tick();
});
function tick() {
  if (!Live.state()) return;
  if ($("clock")) {
    const run = running(), more = Live.added();
    words($("clock"), (Live.clock() || "–") + (more ? ` +${more}` : ""));
    $("clock").classList.toggle("long", !!more);
    words($("go"), run ? "Stop clock" : "Start clock");
    $("go").classList.toggle("stop", run);
  }
  if (SPORT.tick) SPORT.tick();
}
(function loop() { tick(); requestAnimationFrame(loop); })();
const fit = () => { const p = $("preview"); p.firstChild.style.transform = `scale(${p.clientWidth / 1920})`; };
new ResizeObserver(fit).observe($("preview"));
Live.connect();

let lastLine = 0;
setInterval(async () => {
  if (!$("log").offsetParent) return;
  try {
    for (const l of (await (await fetch(`/api/log?after=${lastLine}`)).json()).lines) {
      lastLine = Math.max(lastLine, l.id || 0);
      const d = document.createElement("div");
      d.textContent = `${l.time}  ${l.message}`;
      $("log").append(d);
    }
    $("log").scrollTop = $("log").scrollHeight;
  } catch { /* closing */ }
}, 1500);
