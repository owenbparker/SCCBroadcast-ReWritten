// Every sport's scorebug: two teams around a middle. bug.js (each sport's own)
// says what's in the middle and around the teams:
//
//   css, mid        its own style, the middle's HTML
//   sub(t, s, side)    under the name: { pips: [left, of] }, { html } or text
//   marker(t, s)    the arrow beside the score is on
//   aside(t, s)     a small number beside the score (sets), or null
//   foot(t, s, side)   the tab under the team: { html, hot }, or null
//   call(t, s)      the tab over the team ("TIMEOUT"), or ""
//   update(s), tick(s)   the middle: on a change, and every frame
const $ = id => document.getElementById(id);
const q = new URLSearchParams(location.search);
if (q.get("pos") === "top") document.body.classList.add("top");
const scale = parseFloat(q.get("scale"));
if (scale > 0) document.documentElement.style.setProperty("--scale", scale);
const set = (el, t) => { t = String(t ?? ""); if (el.textContent !== t) { el.textContent = t; return true; } return false; };
const html = (el, h) => { if (el.dataset.h !== h) { el.dataset.h = h; el.innerHTML = h; } };
const kickDots = (kicks, rounds) => `<span class="dots">${Array.from({ length: Math.max(rounds, kicks.length) }, (_, i) => `<i class="${i < kicks.length ? (kicks[i] ? "in" : "out") : ""}"></i>`).slice(-8).join("")}</span>`;

if (BUG.css) document.head.append(Object.assign(document.createElement("style"), { textContent: BUG.css }));
$("mid").innerHTML = BUG.mid;
for (const side of ["left", "right"]) {
  $(side).innerHTML = `<div class="plate"><img class="logo" alt="" hidden><div class="who"><div class="name"></div><div class="tos"></div><div class="sub"></div></div><div class="shout"></div></div>
    <div class="aside"></div><div class="score"><span></span></div><i class="arrow"></i><div class="tab foot"></div><div class="tab call"></div>`;
}

// Black or white words, whichever reads better on the team's colour.
function ink(colour) {
  const c = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  c.fillStyle = colour; c.fillRect(0, 0, 1, 1);
  const [r, g, b] = c.getImageData(0, 0, 1, 1).data;
  return r * .299 + g * .587 + b * .114 > 160 ? "#101216" : "#ffffff";
}

// Squeezed when it's wider than its room, never cut off.
function fit(el, room) {
  el.style.transform = "";
  if (el.scrollWidth > room) el.style.transform = `scaleX(${room / el.scrollWidth})`;
}

let colours = {}, first = true, flashed = 0;
const quiet = {};
function shout(side, text) {
  const el = $(side).querySelector(".shout");
  el.innerHTML = "<span></span>";
  el.firstChild.textContent = text;
  el.firstChild.style.cssText = "flex:none;transform-origin:50% 50%";
  const wide = el.firstChild.offsetWidth, room = el.clientWidth - 24;
  if (wide > room) el.firstChild.style.transform = `scaleX(${room / wide})`;
  el.classList.add("on");
  clearTimeout(quiet[side]);
  quiet[side] = setTimeout(() => el.classList.remove("on"), 5000);
}
function team(side, s) {
  const el = $(side), t = s.config[side], g = s.game[side], show = s.config.show;
  const part = name => el.querySelector("." + name);
  const colour = Live.colour(t, side);
  if (colours[side] !== colour) {
    colours[side] = colour;
    el.style.setProperty("--c", colour);
    el.style.setProperty("--ink", ink(colour));
  }
  const img = part("logo"), src = show.logos ? Live.logo(t) : "";
  if (src && img.getAttribute("src") !== src) img.src = src;
  img.hidden = !src;
  const aside = BUG.aside ? BUG.aside(g, s) : null;
  part("aside").classList.toggle("on", aside !== null);
  if (aside !== null) set(part("aside"), aside);
  const score = part("score").firstChild;
  if (set(score, g.score) && !first) { score.classList.remove("flip"); void score.offsetWidth; score.classList.add("flip"); }
  const sub = (BUG.sub && BUG.sub(g, s, side)) || "";
  const [left, of] = sub.pips || [0, 0];
  html(part("tos"), Array.from({ length: of }, (_, i) => `<i class="${i < left ? "" : "used"}"></i>`).join(""));
  part("tos").hidden = !of;
  html(part("sub"), sub.html || "");
  const name = part("name");
  set(name, s.names[side]);
  fit(name, part("plate").clientWidth - 32 - (src ? 78 : 0));
  const foot = BUG.foot ? BUG.foot(g, s, side) : null;
  part("foot").classList.toggle("on", !!foot);
  // (what it said stays on it while it slides away)
  if (foot) { html(part("foot"), foot.html); part("foot").classList.toggle("hot", !!foot.hot); }
  const call = g.timeout ? "Timeout" : (BUG.call && BUG.call(g, s)) || "";
  part("call").classList.toggle("on", !!call);
  if (call) set(part("call"), call);
  part("arrow").classList.toggle("on", !!(BUG.marker && BUG.marker(g, s)));
}

Live.on(s => {
  team("left", s); team("right", s);
  BUG.update(s);
  const f = s.game.flash;
  if (f) {
    if (!first && f.n > flashed && s.config.show.bug) shout(f.side, f.text);
    // (undone, or a new game: it wasn't one after all)
    if (f.n < flashed) for (const el of document.querySelectorAll(".shout")) el.classList.remove("on");
    flashed = f.n;
  }
  first = false;
  tick();
  document.body.classList.toggle("off", !s.config.show.bug);
});
function tick() {
  const s = Live.state();
  if (!s) return;
  if ($("clock")) set($("clock"), Live.clock());
  if (BUG.tick) BUG.tick(s);
}
(function loop() { tick(); requestAnimationFrame(loop); })();
document.fonts.ready.then(Live.connect);
