// The operator page: every button is one POST /api/action (game.rs act).
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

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

for (const box of document.querySelectorAll(".team")) {
  const s = box.dataset.side, b = (body, label, attrs = "") => `<button data-act='${JSON.stringify({ ...body, side: s })}' ${attrs}>${label}</button>`;
  box.innerHTML = `<div class="top"><img alt="" hidden><b></b>${b({ do: "arrow" }, "Arrow", 'class="arrow" title="Possession arrow to this team"')}</div>
    <div class="score num"></div>
    <div class="pts">${[1, 2, 3].map(n => b({ do: "score", delta: n }, `+${n}`)).join("")}</div>
    ${b({ do: "score", delta: -1 }, "−1")}
    <div class="line"><span>Team fouls <span class="v num fouls"></span><small></small></span>${b({ do: "foul", delta: -1 }, "−")}${b({ do: "foul", delta: 1 }, "+")}</div>
    <div class="line"><span>Timeouts left <span class="v num tos"></span></span>${b({ do: "timeout", delta: 1 }, "+", 'title="Give one back"')}${b({ do: "timeout", delta: -1 }, "Timeout", 'class="to" title="Uses one up"')}</div>`;
}
document.addEventListener("click", e => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.act) {
    const body = JSON.parse(b.dataset.act), g = (Live.state() || {}).game;
    // (pressed while it's lit: the arrow off, the TIMEOUT line off)
    if (b.classList.contains("arrow") && b.classList.contains("on")) body.side = "";
    act(b.classList.contains("to") && g && g.timeout === body.side ? { do: "timeout_end" } : body);
  }
  if (b.dataset.copy) {
    navigator.clipboard.writeText($(b.dataset.copy).textContent).then(() => { b.textContent = "Copied"; setTimeout(() => { b.textContent = "Copy"; }, 1200); }, () => say("Couldn't copy: select the address and press Ctrl+C"));
  }
  b.blur(); // (or Space would press it again instead of running the clock)
});

const toggle = () => act({ do: "clock", mode: Live.state() && Live.state().game.running && Live.clock() > 0 ? "stop" : "start" });
$("go").onclick = toggle;
$("bug").onclick = () => post("/api/config", { show: { bug: !Live.state().config.show.bug } });
$("setclock").onsubmit = async e => {
  e.preventDefault();
  const m = /^(?:(\d{1,2}):)?(\d{1,4}(?:\.\d+)?)$/.exec($("clocktext").value.trim());
  if (!m) return say("Type the clock like 4:32 or 12.5");
  if (await act({ do: "clock", set: Math.round(((+m[1] || 0) * 60 + +m[2]) * 1000) })) { $("clocktext").value = ""; $("clocktext").blur(); }
};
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

const KEYS = {
  q: { do: "score", side: "left", delta: 1 }, w: { do: "score", side: "left", delta: 2 }, e: { do: "score", side: "left", delta: 3 },
  i: { do: "score", side: "right", delta: 1 }, o: { do: "score", side: "right", delta: 2 }, p: { do: "score", side: "right", delta: 3 },
  a: { do: "foul", side: "left", delta: 1 }, l: { do: "foul", side: "right", delta: 1 },
  f: { do: "shot", mode: "full" }, g: { do: "shot", mode: "short" }, z: { do: "undo" },
};
document.addEventListener("keydown", e => {
  if (e.repeat || e.ctrlKey || e.altKey || e.metaKey || e.target.closest("input, select, textarea")) return;
  // (only while the Game page is what's on screen)
  if (!$("clock").offsetParent) return;
  if (e.key === " ") { e.preventDefault(); toggle(); } else if (KEYS[e.key.toLowerCase()]) act(KEYS[e.key.toLowerCase()]);
});

// --- setup ---------------------------------------------------------------------

const RULES = [["periods", "Periods"], ["period_secs", "Period (minutes)", 60], ["ot_secs", "Overtime (minutes)", 60], ["shot_secs", "Shot clock (s)"],
  ["shot_short_secs", "Short shot clock (s)"], ["bonus_at", "Bonus at team foul"], ["double_bonus_at", "Double bonus at (0: none)"],
  ["timeouts_first", "Timeouts, first half"], ["timeouts_second", "Timeouts, second half (-1: carry over)"], ["timeouts_ot", "Timeouts, overtime"]];
$("rules").innerHTML = RULES.map(([k, label]) => `<div><label for="r-${k}">${label}</label><input type="number" step="any" id="r-${k}"></div>`).join("");
for (const [k, , per = 1] of RULES) $("r-" + k).onchange = e => {
  if (e.target.value === "") return Live.take(Live.state());
  post("/api/config", { rules: { [k]: Math.round(+e.target.value * per) } });
};
const SHOWS = [["shot", "Shot clock (someone has to run it)"], ["fouls", "Team fouls and bonus"], ["timeouts", "Timeouts left"], ["possession", "Possession arrow"], ["logos", "Logos"]];
$("shows").innerHTML = SHOWS.map(([k, label]) => `<label><input type="checkbox" data-show="${k}"> ${label}</label>`).join("");
$("shows").onchange = e => post("/api/config", { show: { [e.target.dataset.show]: e.target.checked } });
$("tostop").onchange = e => post("/api/config", { timeout_stops_clock: e.target.checked });
$("teams").innerHTML = ["left", "right"].map(s => `<div class="row" style="align-items:flex-end" data-team="${s}">
  <div style="flex:3"><label>${s === "left" ? "Left" : "Right"} team</label><input data-k="name" maxlength="80"></div>
  <div style="flex:1.9"><label>Short</label><input data-k="short" maxlength="8"></div>
  <div style="flex:.8"><label>Colour</label><input type="color" data-k="color"></div></div>`).join("");
$("teams").onchange = e => post("/api/config", { [e.target.closest("[data-team]").dataset.team]: { [e.target.dataset.k]: e.target.value } });
$("presets").onclick = e => { const b = e.target.closest("[data-preset]"); if (b) post("/api/config", { ruleset: b.dataset.preset }); };

const put = (el, v) => { if (document.activeElement !== el && el.value !== String(v)) el.value = v; };

Live.on(s => {
  const g = s.game, c = s.config;
  for (const box of document.querySelectorAll(".team")) {
    const side = box.dataset.side, t = c[side], n = g[side], img = box.querySelector("img"), src = Live.logo(t);
    box.style.setProperty("--c", Live.colour(t.color, side === "left" ? "#0b5d3b" : "#7a1f2b"));
    if (src && img.getAttribute("src") !== src) img.src = src;
    img.hidden = !src;
    box.querySelector(".top b").textContent = t.name || s.names[side];
    box.querySelector(".score").textContent = n.score;
    box.querySelector(".fouls").textContent = n.fouls;
    box.querySelector(".tos").textContent = n.timeouts;
    box.querySelector("small").textContent = n.bonus;
    box.querySelector(".arrow").classList.toggle("on", g.arrow === side);
    box.querySelector(".to").classList.toggle("on", g.timeout === side);
  }
  $("period").textContent = g.period_long + (/^(END|HALF|FINAL)/.test(g.period_text) ? ` · ${g.period_text}` : "");
  $("undo").textContent = g.undo ? `Undo: ${g.undo}` : "Nothing to undo";
  $("undo").disabled = !g.undo;
  $("bug").classList.toggle("on", c.show.bug);
  $("bug").textContent = c.show.bug ? "Scorebug on air" : "Scorebug off air";
  $("sfull").textContent = c.rules.shot_secs;
  $("sshort").textContent = c.rules.shot_short_secs;
  for (const [k, , per = 1] of RULES) put($("r-" + k), +(c.rules[k] / per).toFixed(2));
  for (const el of document.querySelectorAll("[data-show]")) el.checked = c.show[el.dataset.show];
  $("tostop").checked = c.timeout_stops_clock;
  for (const el of document.querySelectorAll("[data-team] input")) {
    const v = c[el.closest("[data-team]").dataset.team][el.dataset.k];
    put(el, el.type === "color" ? (/^#[0-9a-f]{6}$/i.test(v) ? v : "#444444") : v);
  }
  $("presets").innerHTML = [...s.presets, ...(c.ruleset === "custom" ? [{ id: "", name: "Custom" }] : [])]
    .map(p => `<button ${p.id ? `data-preset="${esc(p.id)}"` : "disabled"} class="${p.id === c.ruleset || !p.id ? "on" : ""}">${esc(p.name)}</button>`).join("");
  $("url").textContent = `http://127.0.0.1:${s.app.port}/overlay`;
  $("lanbox").hidden = !s.app.lan_url;
  $("lan").textContent = `${s.app.lan_url}/overlay`;
  tick();
});
function tick() {
  const s = Live.state();
  if (!s) return;
  const ms = Live.clock(), run = s.game.running && ms > 0;
  $("clock").textContent = Live.text(ms);
  $("shot").textContent = Live.shotText() || "–";
  $("go").textContent = run ? "Stop clock" : "Start clock";
  $("go").classList.toggle("stop", run);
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
