// SCC Broadcast Engine: the top bar, Home, Settings and first start.
// Every part (the GFX Engine, each game HUD, HUD Builder, Multistream) shows
// its own pages in a frame under the top bar, from its usual port.
"use strict";

const $ = s => document.querySelector(s);
const esc = s => String(s ?? "").replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

const ICONS = {
  home: '<path d="M3 11l9-7 9 7v9a1 1 0 01-1 1h-5v-6h-6v6H4a1 1 0 01-1-1z"/>',
  live: '<circle cx="12" cy="12" r="2.5"/><path d="M7.8 7.8a6 6 0 000 8.4M16.2 7.8a6 6 0 010 8.4M5 5a10 10 0 000 14M19 5a10 10 0 010 14"/>',
  cams: '<rect x="2" y="6" width="14" height="12" rx="2"/><path d="M16 10l6-3v10l-6-3z"/>',
  stream: '<path d="M4 12h3l2-6 4 12 2-6h5"/>',
  sports: '<path d="M7 4h10v5a5 5 0 01-10 0zM7 5.500H4c0 3 1.200 4.500 3.300 4.800M17 5.500h3c0 3-1.200 4.500-3.300 4.800M12 14v3.500M8 20h8"/>',
  games: '<rect x="2" y="7" width="20" height="11" rx="5"/><path d="M7 11v3M5.5 12.5h3"/><circle cx="16" cy="11.5" r="1"/><circle cx="18" cy="13.5" r="1"/>',
  composer: '<path d="M4 20l4-1 11-11-3-3L5 16z"/><path d="M14 6l3 3"/>',
  builder: '<rect x="3" y="3" width="8" height="8" rx="1.5"/><rect x="13" y="3" width="8" height="5" rx="1.5"/><rect x="13" y="10" width="8" height="11" rx="1.5"/><rect x="3" y="13" width="8" height="8" rx="1.5"/>',
  global: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 010 18M12 3a14 14 0 000 18"/>',
  teams: '<circle cx="9" cy="8" r="3"/><circle cx="17" cy="9" r="2.5"/><path d="M3 19c0-3 2.7-5 6-5s6 2 6 5M15 14.5c3 0 6 1.5 6 4.5"/>',
  bracket: '<path d="M3 5h5v6H3M3 19h5v-6M8 8h4v8H8M12 12h9"/>',
  schedule: '<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M3 10h18M8 3v4M16 3v4"/>',
  assets: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="M21 16l-5-5-9 9"/>',
  data: '<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>',
  transitions: '<rect x="3" y="6" width="9" height="12" rx="1.5"/><rect x="12" y="6" width="9" height="12" rx="1.5" opacity=".5"/><path d="M9 12h7m-2-2l2 2-2 2"/>',
  outputs: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  // owen's gear + wrench + hand settings icon (2026-12-03)
  settings: '<path fill="currentColor" stroke="none" fill-rule="evenodd" d="M12.78 23.99C12.47 23.97 12.21 23.92 11.71 23.81C10.8 23.61 9.99 23.39 8.73 23.03C7.67 22.72 7.16 22.58 6.92 22.53C6.14 22.38 5.34 22.44 4.59 22.69C4.32 22.78 4.03 22.9 3.12 23.31C2.81 23.45 2.73 23.48 2.7 23.45C2.69 23.45 2.18 22.36 1.57 21.05C0.71 19.21 0.45 18.65 0.46 18.63C0.46 18.61 0.49 18.58 0.53 18.56C0.62 18.5 2.68 17.35 3.5 16.9C3.92 16.68 4.08 16.59 4.3 16.5C4.97 16.2 5.61 16.03 6.33 15.96C6.59 15.93 7.15 15.93 7.43 15.96C7.95 16.01 8.46 16.11 8.93 16.27C9.13 16.33 9.8 16.59 10.07 16.7C10.86 17.04 11.56 17.21 12.42 17.29C12.61 17.31 12.9 17.31 14.1 17.34C14.42 17.35 14.91 17.36 15.2 17.37C15.69 17.38 15.73 17.39 15.84 17.41C16.41 17.56 16.77 18.09 16.7 18.65C16.67 18.9 16.56 19.11 16.38 19.29C16.21 19.47 16.05 19.56 15.79 19.63L15.7 19.66L12.96 19.66C10.88 19.67 10.21 19.67 10.18 19.68C10.06 19.73 9.98 19.8 9.95 19.92C9.91 20.07 9.99 20.22 10.14 20.3L10.2 20.32L12.89 20.32C14.79 20.33 15.61 20.32 15.7 20.31C16.35 20.25 16.84 19.93 17.15 19.37C17.19 19.31 17.24 19.2 17.27 19.13C17.3 19.05 17.34 18.97 17.37 18.94C17.4 18.91 17.51 18.84 17.78 18.68C17.98 18.56 18.48 18.26 18.9 18.01C20.89 16.81 21.65 16.36 21.97 16.21C22.17 16.11 22.26 16.09 22.45 16.09C22.67 16.08 22.8 16.1 22.95 16.18C23.17 16.29 23.33 16.46 23.44 16.72C23.53 16.91 23.55 17.14 23.5 17.35C23.47 17.49 23.36 17.71 23.27 17.81C23.19 17.91 23.11 17.97 22.2 18.7C21.04 19.63 20.2 20.29 19.35 20.93C18.73 21.39 18.54 21.51 17.94 21.84C17.77 21.93 17.36 22.17 17.02 22.36C15.1 23.43 14.42 23.76 13.81 23.91C13.49 23.99 13.15 24.01 12.78 23.99ZM17.37 18.1C17.36 18.08 17.34 18.03 17.32 17.99C17.31 17.95 17.27 17.86 17.24 17.78C16.96 17.21 16.54 16.87 15.97 16.76C15.76 16.72 15.37 16.69 14.52 16.68C13.72 16.66 12.78 16.63 12.55 16.62C11.69 16.56 11.25 16.45 10.02 15.96C9.32 15.69 9 15.58 8.62 15.48C8.27 15.39 7.87 15.33 7.48 15.29C7.23 15.26 6.45 15.27 6.22 15.29C5.21 15.41 4.37 15.67 3.44 16.18C3.35 16.23 3.26 16.27 3.25 16.27C3.19 16.27 3.12 16.16 3.13 16.1C3.14 16.08 3.42 15.7 4.01 14.91C4.35 14.47 4.34 14.48 4.34 14.42C4.34 14.37 4.33 14.33 4.29 14.26C4.07 13.81 3.88 13.3 3.76 12.89C3.71 12.7 3.7 12.67 3.66 12.63C3.62 12.59 3.56 12.57 3.3 12.52C2.66 12.39 1.62 12.16 1.57 12.14C1.48 12.12 1.47 12.09 1.44 11.85C1.36 11.13 1.34 10.25 1.4 9.55C1.42 9.27 1.46 8.99 1.47 8.95C1.48 8.93 1.5 8.9 1.52 8.89C1.55 8.87 1.97 8.78 3.02 8.57C3.65 8.44 3.65 8.44 3.69 8.36C3.7 8.33 3.74 8.23 3.77 8.12C3.92 7.61 4.06 7.24 4.31 6.74L4.51 6.35L4.51 6.26C4.51 6.18 4.5 6.15 4.48 6.1C4.46 6.06 4.31 5.83 4.15 5.59C3.67 4.87 3.43 4.5 3.41 4.44C3.36 4.34 3.38 4.3 3.53 4.11C4.05 3.46 4.73 2.77 5.4 2.22C5.62 2.03 5.63 2.03 5.73 2.09C5.76 2.12 5.98 2.26 6.2 2.41C6.43 2.55 6.79 2.79 7 2.93C7.21 3.07 7.41 3.19 7.43 3.2C7.49 3.23 7.54 3.22 7.72 3.11C8.23 2.81 8.91 2.52 9.61 2.32C9.7 2.29 9.8 2.26 9.82 2.24C9.89 2.2 9.91 2.13 9.97 1.86C10.08 1.32 10.32 0.18 10.33 0.15C10.35 0.09 10.38 0.08 10.67 0.06C11.5 -0.01 12.32 -0.02 13.11 0.04C13.55 0.07 13.58 0.08 13.62 0.16C13.63 0.2 13.8 1.01 13.94 1.7C14.04 2.16 14.05 2.19 14.13 2.24C14.15 2.25 14.28 2.3 14.43 2.34C15.06 2.54 15.64 2.79 16.16 3.09C16.28 3.15 16.39 3.21 16.41 3.21C16.43 3.22 16.47 3.21 16.5 3.2C16.52 3.19 16.69 3.09 16.87 2.97C17.63 2.47 18.24 2.08 18.28 2.07C18.34 2.05 18.36 2.07 18.6 2.27C19.27 2.83 19.87 3.44 20.39 4.09C20.59 4.34 20.6 4.36 20.54 4.45C20.52 4.48 20.27 4.88 19.96 5.33C19.66 5.79 19.41 6.18 19.41 6.2C19.4 6.22 19.4 6.26 19.4 6.28C19.41 6.3 19.46 6.41 19.52 6.53C19.78 7.02 20 7.56 20.16 8.12C20.22 8.34 20.25 8.4 20.32 8.43C20.35 8.44 20.61 8.5 20.97 8.58C22.04 8.79 22.36 8.86 22.39 8.87C22.41 8.88 22.43 8.89 22.44 8.91C22.48 8.95 22.53 9.35 22.56 9.83C22.57 10.2 22.56 11.21 22.54 11.5C22.49 12.08 22.48 12.11 22.37 12.14C22.32 12.16 21.24 12.4 20.63 12.52C20.44 12.56 20.31 12.59 20.29 12.6C20.24 12.64 20.22 12.68 20.18 12.83C20.06 13.26 19.88 13.74 19.63 14.24C19.56 14.38 19.55 14.43 19.58 14.5C19.59 14.52 19.68 14.65 19.79 14.79C20.03 15.12 20.6 15.89 20.67 15.99C20.74 16.1 20.74 16.13 20.67 16.17C20.61 16.22 17.51 18.08 17.45 18.11L17.4 18.13L17.37 18.1ZM13.86 15.68C14.41 15.46 14.86 15.21 15.23 14.91C16.32 14.04 17 13.04 17.29 11.89C17.39 11.5 17.43 11.16 17.44 10.72C17.45 10.15 17.4 9.62 17.27 9.09C16.98 7.92 16.3 6.92 15.29 6.16C14.42 5.5 13.49 5.13 12.5 5.03C12.28 5.01 11.84 5.01 11.62 5.03C10.24 5.14 8.96 5.73 8.03 6.7C7.18 7.57 6.66 8.67 6.51 9.89C6.49 10.11 6.48 10.59 6.49 10.81C6.56 11.64 6.79 12.47 7.14 13.13C7.75 14.29 8.75 15.14 10.15 15.7C10.3 15.76 10.34 15.76 10.38 15.74C10.4 15.73 10.4 15.71 10.4 14.72C10.4 13.74 10.4 13.71 10.38 13.67C10.36 13.65 10.29 13.59 10.18 13.52C9.5 13.08 9.08 12.62 8.78 12C8.66 11.75 8.6 11.62 8.54 11.4C8.45 11.07 8.41 10.78 8.4 10.42C8.4 10.16 8.41 10.03 8.46 9.8C8.62 8.84 9.19 7.96 10 7.43C10.13 7.34 10.39 7.2 10.44 7.19C10.48 7.18 10.49 7.19 10.51 7.25C10.51 7.28 10.52 7.88 10.52 8.73L10.52 10.16L10.55 10.22C10.56 10.25 10.59 10.29 10.61 10.31C10.63 10.32 10.8 10.42 11 10.53C11.19 10.65 11.46 10.8 11.6 10.89C11.94 11.09 11.96 11.1 12.06 11.07C12.08 11.06 12.25 10.96 12.44 10.85C12.63 10.73 12.89 10.58 13.02 10.51C13.38 10.3 13.4 10.29 13.44 10.18C13.46 10.13 13.46 9.95 13.46 8.65L13.46 7.17L13.52 7.2C13.74 7.28 13.97 7.42 14.24 7.63C14.9 8.16 15.37 8.96 15.51 9.82C15.55 10.04 15.56 10.19 15.56 10.43C15.56 11.01 15.45 11.5 15.2 12.01C14.9 12.61 14.49 13.05 13.85 13.48C13.74 13.55 13.63 13.63 13.62 13.64C13.57 13.7 13.57 13.67 13.57 14.72C13.58 15.82 13.57 15.78 13.65 15.76C13.67 15.76 13.76 15.72 13.86 15.68Z"/>',
  link: '<path d="M10 14a4 4 0 005.6 0l3-3a4 4 0 00-5.6-5.6l-1 1M14 10a4 4 0 00-5.6 0l-3 3a4 4 0 005.6 5.6l1-1"/>',
  appearance: '<circle cx="12" cy="12" r="9"/><path d="M12 3a9 9 0 010 18z" fill="currentColor"/>',
  log: '<path d="M5 4h14v16H5zM8 8h8M8 12h8M8 16h5"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  hudpc: '<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4M6 13l3-4 3 3 2-2 3 3"/>',
};
const icon = (name, cls = "") => `<svg class="i ${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${ICONS[name] || ""}</svg>`;
function paintIcons(root = document) {
  for (const el of root.querySelectorAll("i[data-i]")) el.outerHTML = icon(el.dataset.i, el.className);
}

// What each game's card shows (its own pages, as in its app today).
const GAME_INFO = {
  bball: { short: "Basketball", text: "Scoring, clock and scorebug", tags: ["Bitfocus Companion", "Shot clock"] },
  football: { short: "Football", text: "Scoring, downs and scorebug", tags: ["Bitfocus Companion", "Play clock"] },
  soccer: { short: "Soccer", text: "Scoring, clock and scorebug", tags: ["Bitfocus Companion", "Shootout"] },
  baseball: { short: "Baseball", text: "Count, bases and scorebug", tags: ["Bitfocus Companion", "Pitch count"] },
  volley: { short: "Volleyball", text: "Points, sets and scorebug", tags: ["Bitfocus Companion", "Set point"] },
  hockey: { short: "Hockey", text: "Scoring, penalties and scorebug", tags: ["Bitfocus Companion", "Power play"] },
  lol: { short: "League", tags: ["Live Game", "Champ Select", "Sponsors"] },
  val: { short: "VALORANT", tags: ["Live Game", "Agent Select", "Map Bans"] },
  cod: { short: "Call of Duty", tags: ["Live Game", "Webcams", "Post-game Stats"] },
  rl: { short: "Rocket League", tags: ["Live Game", "Composer HUD"] },
  smash: { short: "Smash", tags: ["Crew Battle", "Stock Reader"] },
  ow: { short: "Overwatch", tags: ["Match", "Map Bans", "Stats"] },
  r6: { short: "R6 Siege", tags: ["Top Bar", "Map Bans", "Webcams", "Series Stats"] },
  eafc: { short: "EA FC", tags: ["Player Cams", "Half Time"] },
};
const ROLES = [
  { key: "control", icon: "live", name: "Control PC", text: "Runs the GFX Engine: Control, Composer, Event and the OBS outputs. Add the games it reads." },
  { key: "hud", icon: "hudpc", name: "HUD PC", text: "Reads one or more games. Control, Composer and Event open from the Control PC over the network." },
  { key: "stream", icon: "stream", name: "Stream PC", text: "Multistream: OBS streams here once and it goes out to every platform." },
];
const STATUS = { on: ["g", "Running"], starting: ["y", "Starting…"], stopping: ["y", "Stopping…"], error: ["r", "Didn't start"], off: ["", "Off"] };

// Opened in a browser through the GFX Engine's port (http://<pc>:8782/sccbe/,
// where http://<pc>:8782/control now leads): the same top bar, Control with its
// run of show and the engine's pages, on that PC's engine. This PC's settings,
// game HUDs, HUD Builder and Multistream stay in the app's own window.
const BASE = location.pathname.startsWith("/sccbe/") ? "/sccbe" : "";
const REMOTE = !!BASE;
const REMOTE_ROUTES = /^(engine(\/|$)|ros$)/;
const KEY_STORE = "scc-pairing-code";   // (the engine's own pages keep the code here too)
let pairing = new URLSearchParams(location.search).get("key") || "";
if (REMOTE) document.documentElement.classList.add("remote");

let S = null;              // the latest /api/state
let route = "home";
const frames = {};         // part key -> iframe
let monFrames = null;      // Home's Preview / Program monitors
let navSeq = 0;            // goes up each time the top bar (or the address) changes page

function pairingCode() {
  if (pairing) return pairing.replace(/\D/g, "");
  try { return (localStorage.getItem(KEY_STORE) || "").replace(/\D/g, ""); } catch (e) { return ""; }
}
async function api(path, body, again) {
  const headers = { "Content-Type": "application/json" };
  if (REMOTE && pairingCode()) headers["X-SCC-Key"] = pairingCode();
  const r = await fetch(BASE + path, body === undefined ? {} : { method: "POST", headers, body: JSON.stringify(body) });
  const data = await r.json();
  if (REMOTE && r.status === 401 && data.code === "key_needed" && !again) {
    // (the engine on that PC wants its pairing code from other PCs)
    const code = (prompt("This engine needs its pairing code.\nOn the engine's PC: System > Outputs & Network.") || "").replace(/\D/g, "");
    if (code) {
      pairing = "";
      try { localStorage.setItem(KEY_STORE, code); } catch (e) { pairing = code; }
      return api(path, body, true);
    }
  }
  if (!r.ok) throw new Error(data.error || r.statusText);
  return data;
}
function apply(state) {
  const prev = S;
  S = state;
  if (!prev || prev.settings.background !== S.settings.background || prev.settings.solid_colour !== S.settings.solid_colour) renderBackground();
  render();
}
async function refresh() {
  try { apply(await api("/api/state")); } catch (e) { /* the app is closing */ }
}
async function post(path, body) {
  try { apply(await api(path, body)); } catch (e) { alertBox(e.message); }
}
function alertBox(msg) {
  const el = document.createElement("div");
  el.className = "glass";
  el.style.cssText = "position:fixed;z-index:50;left:50%;top:84px;transform:translateX(-50%);padding:12px 18px;max-width:640px;color:#ffd60a";
  el.textContent = msg;
  document.body.appendChild(el);
  setTimeout(() => el.remove(), 6000);
}
const part = key => S && S.parts.find(p => p.key === key);
const isHud = p => p.kind === "game" || p.kind === "sport";
const partUrl = p => `http://127.0.0.1:${p.port}${p.entry}`;
const iconSrc = p => p.icon.endsWith(".svg") && !["lol.svg", "valorant.svg", "basketball.svg", "football.svg", "soccer.svg", "baseball.svg", "volleyball.svg", "hockey.svg"].includes(p.icon) ? "" : `assets/games/${p.icon}`;
function partIcon(p, cls = "") {
  const src = iconSrc(p);
  if (src) return `<img class="${cls}" src="${src}" alt="">`;
  return icon(p.key === "builder" ? "builder" : "stream");
}

// --- routing ----------------------------------------------------------------

function go(r) { if (location.hash !== "#" + r) location.hash = r; else show(); }
addEventListener("hashchange", show);
function show() {
  route = location.hash.slice(1) || "home";
  if (REMOTE && !REMOTE_ROUTES.test(route)) {
    // (http://<pc>:8782/control#composer and the like land here as #composer)
    route = "engine/" + (/^[a-z]+$/.test(route) && route !== "home" ? route : "control");
    history.replaceState(null, "", "#" + route);
  }
  navSeq++;
  try { localStorage.setItem("sccbe-route", route); } catch (e) { /* private window */ }
  closeMenus();
  render();
}

function render() {
  if (!S) return;
  const vt = $("#vtag"), v = S.app.version || "";
  vt.hidden = !v;
  vt.textContent = /^\d/.test(v) ? "v" + v : v;
  renderBar();
  document.body.classList.toggle("setup-mode", !S.settings.setup_done);
  if (!S.settings.setup_done) return showView("setup");
  if (route === "setup") route = "home";
  const [head, sub] = route.split("/");
  rosPanel(head === "engine" && (sub || "control") === "control");
  Ros.show("builder", head === "ros");
  if (head === "ros") return showView("ros");
  if (head === "home") return showView("home");
  if (head === "settings") {
    showView("settings");
    if (Net) Net.load();
    if (sub === "updates") $("#updates").scrollIntoView({ block: "center" });
    if (sub === "network") $("#network").scrollIntoView({ block: "start" });
    if (sub === "performance") { $("#perf").scrollIntoView({ block: "start" }); Perf.watch(true); }
    return;
  }
  if (head === "engine") return showEngine(sub || "control");
  const p = part(head);
  if (!p) return showView("home");
  if (p.status !== "on") return showOff(p);
  showFrame(p.key, partUrl(p));
}

function showView(name) {
  if (name !== "settings" && typeof Perf !== "undefined") Perf.watch(false);
  for (const v of document.querySelectorAll(".view")) v.hidden = v.id !== "v-" + name;
  for (const f of Object.values(frames)) f.hidden = true;
  if (name === "home") renderHome(); else stopMonitors();
  if (name === "settings") renderSettings();
  if (name === "setup") renderSetup();
}

function showFrame(key, url) {
  for (const v of document.querySelectorAll(".view")) v.hidden = true;
  stopMonitors();
  let f = frames[key];
  if (f && f.dataset.base !== url.replace(/#.*$/, "")) { f.remove(); f = null; }
  if (!f) {
    f = document.createElement("iframe");
    f.dataset.base = url.replace(/#.*$/, "");
    f.allow = "camera; microphone; display-capture; autoplay; clipboard-read; clipboard-write; fullscreen";
    f.src = url;
    f.className = key;
    $("#frames").appendChild(f);
    frames[key] = f;
  } else if (f.dataset.seq !== String(navSeq)) {
    f.src = url;   // (only the #tab changes: the page switches tab without reloading)
  }
  f.dataset.seq = String(navSeq);
  for (const [k, other] of Object.entries(frames)) other.hidden = k !== key;
}

function showEngine(tab) {
  const e = S.engine, p = part("engine");
  if (!e.base) {
    return showOffView(p, "No GFX Engine on this PC",
      "Switch the GFX Engine on here, or (on a HUD PC) enter the Control PC's address so Control, Composer and Event open from it.",
      [["Switch on the GFX Engine here", () => post("/api/part", { key: "engine", on: true }), true], ["Enter the Control PC", () => go("settings")]]);
  }
  if (!e.remote && p.status !== "on") return showOff(p);
  // (the Control PC's pairing code, so its control panel doesn't ask for it on this PC)
  const code = REMOTE ? pairing : e.remote && S.settings.control_pc_key;
  const key = code ? `?key=${encodeURIComponent(code)}` : "";
  showFrame("engine", `${e.base}/control${key}#${tab}`);
}

function showOff(p) {
  const st = p.status;
  if (st === "starting" || st === "stopping") return showOffView(p, p.title, st === "starting" ? "Starting…" : "Stopping…", []);
  if (st === "error") {
    return showOffView(p, p.title, p.error, [["Try again", () => post("/api/part/restart", { key: p.key }), true], ["Settings", () => go("settings")]], true);
  }
  showOffView(p, p.title, `${p.title} is switched off on this PC.`,
    [[`Switch on ${p.title}`, () => post("/api/part", { key: p.key, on: true }), true]]);
}
function showOffView(p, title, text, actions, err) {
  showView("off");
  $("#off-icon").src = p ? (iconSrc(p) || "assets/logo.png") : "assets/logo.png";
  $("#off-title").textContent = title;
  $("#off-text").textContent = text;
  $("#off-text").className = err ? "err" : "";
  const box = $("#off-actions");
  box.innerHTML = "";
  for (const [label, fn, k] of actions) {
    const b = document.createElement("button");
    b.textContent = label;
    if (k) b.className = "k";
    b.onclick = fn;
    box.appendChild(b);
  }
}

// --- top bar ------------------------------------------------------------------

function renderBar() {
  const [head, sub] = route.split("/");
  const navKey = head === "engine" ? (["control", "cameras"].includes(sub) ? route : head + "/menu") : head;
  for (const t of document.querySelectorAll("#nav [data-go]")) t.classList.toggle("on", t.dataset.go === navKey);
  // Esports and Sports: a menu each (Sports only when this PC has any).
  const games = S.parts.filter(p => p.kind === "game"), sports = S.parts.filter(p => p.kind === "sport");
  $('[data-menu="sports"]').hidden = !sports.length;
  for (const [id, list] of [["games", games], ["sports", sports]]) {
    $(`[data-menu="${id}"]`).classList.toggle("on", list.some(g => g.key === head));
    $("#d-" + id).className = "d" + (list.some(g => g.status === "on") ? " g" : list.some(g => g.status === "error") ? " r" : "");
  }
  $('[data-menu="build"]').classList.toggle("on", head === "builder" || (head === "engine" && ["composer", "assets", "transitions"].includes(sub)));
  $('[data-menu="event"]').classList.toggle("on", head === "ros" || (head === "engine" && ["global", "teams", "tournament", "schedule"].includes(sub)));
  $('[data-menu="system"]').classList.toggle("on", head === "settings" || (head === "engine" && ["outputs", "data", "appearance", "home"].includes(sub)));
  renderWorkspaceChip(head);
  renderTournamentChip(head);
  fitBar();
  $("#chip-settings").classList.toggle("on", head === "settings");
  const st = part("stream");
  if (st) $("#d-stream").className = "d" + (st.status === "on" ? " g" : st.status === "error" ? " r" : "");

  const e = S.engine, chip = $("#chip-engine");
  const [cls, word] = !e.base ? ["", "off"] : e.ok ? (e.program && e.program.length ? ["g", "on air"] : ["g", e.remote ? "Control PC" : "ready"])
    : (part("engine") || {}).status === "starting" ? ["y", "starting"] : ["r", e.remote ? "can't reach" : "not running"];
  chip.querySelector(".dot").className = "dot " + cls;
  chip.querySelector("b").textContent = word;
  chip.title = e.base ? `The GFX Engine at ${e.base}` : "No GFX Engine on this PC";
  const m = e.ok && e.match;
  $("#chip-match").hidden = !m;
  if (m) $("#chip-match b").textContent = `${m.left.short || m.left.name || "Left"} ${m.left.score} – ${m.right.score} ${m.right.short || m.right.name || "Right"}`;
  const up = S.update;
  $("#chip-update").hidden = !up.available;
  $("#chip-update").textContent = up.status === "downloading" ? `Updating ${up.progress}%` : `Update to ${up.latest}`;

  renderGamesMenu("#menu-games", "Esports", games);
  renderGamesMenu("#menu-sports", "Sports", sports);
  const b = part("builder");
  if (b) $("#st-builder").innerHTML = statusHtml(b);
}

function statusHtml(p) {
  const [c, w] = STATUS[p.status] || STATUS.off;
  return `<span class="dot ${c}"></span>${w}`;
}

function renderGamesMenu(menu, title, games) {
  const head = route.split("/")[0];
  $(menu).innerHTML = `<div class="hd">${title}</div>` + games.map(g =>
    `<a class="mi${g.key === head ? " on" : ""}${g.status === "off" ? " off" : ""}" href="#${g.key}">${partIcon(g)}${esc(g.title)}<span class="st">${statusHtml(g)}</span></a>`).join("")
    + `<div class="hd"><a href="#settings">Switch them on or off in Settings ›</a></div>`;
}

// --- the run of show on Control, and the workspaces ---------------------------------

let rosOn = false;
function rosPanel(on) {
  // (only when the engine's Control page is what's showing)
  on = on && !!S.engine.base && (S.engine.remote || (part("engine") || {}).status === "on");
  if (on === rosOn) return;
  rosOn = on;
  $("#ros-panel").hidden = !on;
  document.body.classList.toggle("ros-on", on);
  Ros.show("panel", on);
}

let wsList = null;
function renderWorkspaceChip(head) {
  const chip = $("#chip-ws"), e = S.engine;
  chip.hidden = !(head === "engine" && e.ok);
  if (chip.hidden) return;
  chip.querySelector("b").textContent = e.workspace || "Workspace";
  const pic = chip.querySelector(".wspic");
  const cur = wsList && wsList.workspaces.find(w => w.id === wsList.current);
  const want = cur && cur.picture ? `url("${e.base}/api/workspace-picture/${encodeURIComponent(cur.id)}")` : "";
  if (pic.style.backgroundImage !== want) pic.style.backgroundImage = want;
  if (!wsList) loadWorkspaces();
  fitBar();
}
// The tournament chip: the open tournament's logo and name; its menu lists the
// saved ones (each keeps its own brackets, standings, schedule and logo).
let tnList = null;
function renderTournamentChip(head) {
  const chip = $("#chip-tn"), e = S.engine, t = e.ok && e.tournament;
  chip.hidden = !(head === "engine" && t);
  if (chip.hidden) return;
  chip.querySelector("b").textContent = t.name || "Tournament";
  const pic = chip.querySelector(".tnpic");
  const want = t.logo ? `url("${t.logo}")` : "";
  if (pic.style.backgroundImage !== want) pic.style.backgroundImage = want;
  pic.textContent = t.logo ? "" : (t.name || "?").slice(0, 1);
  if (tnList && tnList.active !== t.id && !$("#menu-tn").hidden) loadTournaments();
}
async function loadTournaments() {
  try { tnList = await api("/api/engine/tournaments"); } catch (e) { tnList = { tournaments: [], active: "" }; }
  renderTournamentMenu();
}
function renderTournamentMenu() {
  const base = S.engine.base, list = (tnList && tnList.tournaments) || [];
  const logo = x => !x.logo ? "" : /^(https?|data):/.test(x.logo) ? x.logo : `${base}/${encodeURI(x.logo)}`;
  const what = x => [x.teams ? `${x.teams} in the bracket` : "", x.standings ? `${x.standings} in the standings` : "",
    x.matches ? `${x.matches} scheduled` : ""].filter(Boolean).join(" · ") || "Nothing entered yet";
  const box = $("#menu-tn");
  box.innerHTML = `<div class="hd">Tournaments</div>` + list.map(x => `<button class="mi${x.id === tnList.active ? " on" : ""}" data-tn="${esc(x.id)}">
      <span class="tnpic"${logo(x) ? ` style="background-image:url('${logo(x)}')"` : ""}>${logo(x) ? "" : esc((x.name || "?").slice(0, 1))}</span>
      <span class="wsn"><span>${esc(x.name)}</span><small>${esc(what(x))}</small></span>${x.id === tnList.active ? `<span class="st">open</span>` : ""}</button>`).join("")
    + `<div class="tn-new"><div class="row"><input type="text" id="tn-name" placeholder="New tournament's name" maxlength="80"><button class="k" id="tn-add">New</button></div>
      <label><input type="checkbox" id="tn-copy"> Start from the open one's teams and brackets</label></div>`
    + `<a class="mi" href="#engine/tournament">${icon("bracket")}Manage tournaments<span class="st">rename, logo, delete</span></a>`;
  const add = async () => {
    const name = $("#tn-name").value.trim();
    if (!name) return $("#tn-name").focus();
    closeMenus();
    try { const r = await api("/api/engine/tournament", { new: name, copy: $("#tn-copy").checked }); tnList = r; refresh(); }
    catch (err) { alertBox(err.message); }
  };
  $("#tn-add").onclick = add;
  $("#tn-name").onkeydown = ev => { if (ev.key === "Enter") add(); };
}
$("#menu-tn").addEventListener("click", async ev => {
  ev.stopPropagation();
  const b = ev.target.closest("[data-tn]");
  if (!b) { if (ev.target.closest("a")) closeMenus(); return; }
  closeMenus();
  if (b.dataset.tn === tnList.active) return;
  try { tnList = await api("/api/engine/tournament", { id: b.dataset.tn }); refresh(); }
  catch (err) { alertBox(err.message); }
});

// When the bar is too narrow for everything, first drop the app name, then
// the labels on the tabs that aren't open (their icons stay).
function fitBar() {
  const bar = $("#bar");
  bar.classList.remove("compact", "icons", "tight");
  const nav = $("#nav");
  for (const t of nav.querySelectorAll(".t")) if (!t.title) t.title = t.textContent.replace(/▾/g, "").trim();
  const over = () => bar.scrollWidth > bar.clientWidth + 1 || nav.scrollWidth > nav.clientWidth + 1 ||
    $("#nav").getBoundingClientRect().right > bar.querySelector(".right").getBoundingClientRect().left - 6;
  if (over()) bar.classList.add("compact");
  if (over()) bar.classList.add("icons");
  if (over()) bar.classList.add("tight");   // narrow window: the chips drop their names too
}
async function loadWorkspaces() {
  try { wsList = await api("/api/engine/workspaces"); } catch (e) { wsList = { workspaces: [], current: "" }; }
  renderWorkspaceMenu();
}
function renderWorkspaceMenu() {
  const e = S.engine, ws = (wsList && wsList.workspaces) || [], dels = (wsList && wsList.deleted) || [];
  $("#menu-ws").innerHTML = `<div class="hd">Workspaces</div>` + ws.map(w => `<button class="mi${w.id === wsList.current ? " on" : ""}" data-ws="${esc(w.id)}">
      <span class="wspic"${w.picture ? ` style="background-image:url('${e.base}/api/workspace-picture/${encodeURIComponent(w.id)}?v=${Math.round(w.updated || 0)}')"` : ""}>${w.picture ? "" : esc((w.name || "?").slice(0, 1))}</span>
      <span class="wsn">${esc(w.name)}<small>${w.graphics || 0} graphics</small></span>${w.id === wsList.current ? `<span class="st">open</span>`
        : `<span class="ws-trash" role="button" data-ws-del="${esc(w.id)}" title="Delete &quot;${esc(w.name)}&quot;" aria-label="Delete ${esc(w.name)}"></span>`}</button>`).join("")
    + (dels.length ? `<div class="hd">Recently deleted</div>` + dels.slice(0, 5).map(w => `<button class="mi ws-gone" data-ws-restore="${esc(w.key)}" title="Put &quot;${esc(w.name)}&quot; back">
      <span class="wspic">${esc((w.name || "?").slice(0, 1))}</span>
      <span class="wsn">${esc(w.name)}<small>${w.graphics || 0} graphics · deleted ${esc(agoText(w.deleted))}</small></span><span class="st">put back</span></button>`).join("") : "")
    + `<a class="mi" href="#engine/home">${icon("settings")}Manage workspaces<span class="st">new, rename, picture</span></a>`
    + (REMOTE || !wsList.current ? "" :
      `<a class="mi" id="ws-export" href="${BASE}/api/engine/workspace-export?id=${encodeURIComponent(wsList.current)}" download>${icon("outputs")}Export this workspace<span class="st">.sccws file</span></a>
      <label class="mi" style="cursor:pointer">${icon("plus")}Import a workspace…<span class="st">added as new</span><input type="file" id="ws-import" accept=".sccws" hidden></label>`);
}
// (Export / Import a whole workspace: graphics, files, Global, tournaments, teams, run of show templates)
$("#menu-ws").addEventListener("change", async ev => {
  if (ev.target.id !== "ws-import") return;
  const f = ev.target.files[0];
  ev.target.value = "";
  closeMenus();
  if (!f) return;
  if (!/\.sccws$/i.test(f.name)) return alertBox("That isn't a workspace file (.sccws): export one from the Workspaces menu on the other PC");
  alertBox(`Importing ${f.name}…`);
  try {
    const r = await fetch(BASE + "/api/engine/workspace-import", { method: "POST", headers: { "X-Filename": encodeURIComponent(f.name) }, body: f });
    const d = await r.json();
    if (!r.ok || d.error) throw new Error(d.error || r.statusText);
    const ros = d.extras && d.extras.run_of_show && d.extras.run_of_show.added ? d.extras.run_of_show.added.length : 0;
    alertBox(`Added "${d.name}": ${d.graphics} graphics` + (d.teams.length ? `, ${d.teams.length} new teams` : "")
      + (ros ? `, ${ros} run of show templates` : "") + ". Pick it here to open it.");
    loadWorkspaces();
  } catch (err) { alertBox("Couldn't import it: " + err.message); }
});
$("#menu-ws").addEventListener("click", ev => {
  if (ev.target.closest("#ws-export")) { closeMenus(); alertBox("Exporting the workspace… (a big one takes a moment)"); }
});
function agoText(t) {
  const m = Math.max(0, Math.round((Date.now() / 1000 - t) / 60));
  return m < 1 ? "just now" : m < 60 ? `${m} min ago` : m < 48 * 60 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} days ago`;
}
// The trash button on a workspace (not the open one), and putting a deleted one back.
// Deleting never throws anything away: the workspace is moved to workspaces/.deleted.
$("#menu-ws").addEventListener("click", async ev => {
  const del = ev.target.closest("[data-ws-del]"), back = ev.target.closest("[data-ws-restore]");
  if (!del && !back) return;
  ev.stopPropagation();
  if (del) {
    const w = (wsList.workspaces || []).find(x => x.id === del.dataset.wsDel);
    if (!w || w.id === wsList.current) return;
    closeMenus();
    if (!confirm(`Delete the workspace "${w.name}" (${w.graphics || 0} graphics)?\n\nIt's moved to Recently deleted in this menu, so you can put it back. The open workspace doesn't change.`)) return;
    try { wsList = await api("/api/engine/workspace", { delete: w.id }); renderWorkspaceMenu(); alertBox(`Deleted "${w.name}". Put it back from Workspaces > Recently deleted.`); }
    catch (err) { alertBox("Couldn't delete it: " + err.message); }
  } else {
    closeMenus();
    try { wsList = await api("/api/engine/workspace", { restore: back.dataset.wsRestore }); renderWorkspaceMenu(); alertBox("Put the workspace back. Pick it in Workspaces to open it."); }
    catch (err) { alertBox("Couldn't put it back: " + err.message); }
  }
});
$("#menu-ws").addEventListener("click", async ev => {
  if (ev.target.closest("[data-ws-del], [data-ws-restore]")) return;
  const b = ev.target.closest("[data-ws]");
  if (!b) return;
  closeMenus();
  if (b.dataset.ws === wsList.current) return;
  try { wsList = await api("/api/engine/workspace", { id: b.dataset.ws }); renderWorkspaceMenu(); refresh(); }
  catch (err) { alertBox(err.message); }
});

function closeMenus() { for (const m of document.querySelectorAll(".menu")) m.hidden = true; }
for (const b of document.querySelectorAll("[data-menu]")) {
  b.addEventListener("click", e => {
    e.stopPropagation();
    const menu = $("#menu-" + b.dataset.menu), open = menu.hidden;
    closeMenus();
    if (!open) return;
    if (b.dataset.menu === "ws") loadWorkspaces();
    if (b.dataset.menu === "tn") loadTournaments();
    const r = b.getBoundingClientRect();
    menu.style.left = Math.max(8, Math.min(r.left, innerWidth - (parseInt(getComputedStyle(menu).width) || 300) - 12)) + "px";
    menu.hidden = false;
  });
}
document.addEventListener("click", e => { if (!e.target.closest(".menu")) closeMenus(); });
document.addEventListener("keydown", e => { if (e.key === "Escape") closeMenus(); });
for (const m of document.querySelectorAll(".menu")) m.addEventListener("click", e => { if (e.target.closest("a")) closeMenus(); });

// --- Home ---------------------------------------------------------------------

function greeting() {
  const h = new Date().getHours();
  const part = h < 5 ? "Good evening" : h < 12 ? "Good morning" : h < 18 ? "Good afternoon" : "Good evening";
  const name = (S.settings.name || "").trim();
  return name ? `${part}, ${name}.` : `${part}.`;
}

function renderHome() {
  $("#greeting").textContent = greeting();
  const card = g => {
    const info = GAME_INFO[g.key] || { tags: [] };
    const [c, w] = STATUS[g.status] || STATUS.off;
    const act = g.status === "off" ? `<button data-on="${g.key}">Switch on</button>`
      : g.status === "error" ? `<button data-restart="${g.key}">Try again</button>` : "";
    return `<div class="game glass2 ${g.key}${g.status === "on" ? " on" : ""}${g.status === "off" ? " disabled" : ""}" data-open="${g.key}">
      <span class="st">${c ? `<span class="dot ${c}"></span>` : ""}${w}</span>
      <div class="logo"><img src="assets/games/${g.icon}" alt=""></div>
      <h2>${esc(info.short || g.title)}</h2><p>${esc(info.text || "HUD, readers, cams and engine link")}</p>
      <div class="tags">${info.tags.map(t => `<span>${esc(t)}</span>`).join("")}</div>
      ${act ? `<div class="act">${act}</div>` : ""}</div>`;
  };
  $("#home-games").innerHTML = S.parts.filter(p => p.kind === "game").map(card).join("");
  const sports = S.parts.filter(p => p.kind === "sport");
  $("#home-sports-h").hidden = !sports.length;
  $("#home-sports").innerHTML = sports.map(card).join("");

  const e = S.engine, m = e.ok && e.match;
  const team = (sel, t) => {
    const el = $(sel);
    el.querySelector("b").textContent = t ? (t.name || t.short) : "–";
    const logo = el.querySelector(".logo");
    logo.style.backgroundColor = t && t.color ? t.color : "#2c2c2e";
    logo.style.backgroundImage = t && t.logo ? `url("${t.logo}")` : "none";
  };
  team("#m-left", m && m.left);
  team("#m-right", m && m.right);
  $("#m-score").textContent = m ? `${m.left.score} – ${m.right.score}` : "–";
  $("#m-event").textContent = m ? [m.event, m.stage].filter(Boolean).join(" · ") || "–" : (e.base ? "Engine not reachable" : "No GFX Engine");
  $("#m-format").textContent = m && m.best_of ? `Best of ${m.best_of}` : "–";
  $("#m-ws").textContent = e.ok ? e.workspace || "–" : "–";
  $("#t-pvw").textContent = "Preview" + (e.ok && e.preview.length ? " · " + e.preview.join(", ") : "");
  $("#t-pgm").textContent = "Program" + (e.ok && e.program.length ? " · " + e.program.join(", ") : "");
  startMonitors();

  $("#home-parts").innerHTML = S.parts.filter(p => p.status !== "off" || !isHud(p)).map(p =>
    `<a class="part-row" href="#${p.key === "engine" ? "engine/control" : p.key}">${partIcon(p)}<span>${esc(p.title)}</span>
      <span class="v">${statusHtml(p)}${p.status === "on" ? ` · ${p.port}` : ""}</span></a>`).join("")
    + (e.remote && e.base ? `<div class="part-row">${icon("link")}<span>Control PC</span><span class="v"><span class="dot ${e.ok ? "g" : "r"}"></span>${esc(e.base.replace(/^https?:\/\//, ""))}</span></div>` : "");
}

function startMonitors() {
  const e = S.engine;
  if (!e.ok) return stopMonitors();
  if (monFrames && monFrames.base === e.base) return;
  stopMonitors();
  monFrames = { base: e.base, els: [] };
  for (const [sel, q] of [["#mon-pvw", "?bus=preview"], ["#mon-pgm", ""]]) {
    const f = document.createElement("iframe");
    f.src = `${e.base}/output${q}`;
    f.tabIndex = -1;
    $(sel).appendChild(f);
    monFrames.els.push(f);
  }
  scaleMonitors();
}
function stopMonitors() {
  if (!monFrames) return;
  for (const f of monFrames.els) f.remove();
  monFrames = null;
}
function scaleMonitors() {
  for (const mon of document.querySelectorAll(".mon")) {
    const f = mon.querySelector("iframe");
    if (f) f.style.transform = `scale(${mon.clientWidth / 1920})`;
  }
}
addEventListener("resize", scaleMonitors);
addEventListener("resize", () => fitBar());

for (const box of ["#home-games", "#home-sports"]) $(box).addEventListener("click", e => {
  const on = e.target.closest("[data-on]"), re = e.target.closest("[data-restart]"), card = e.target.closest("[data-open]");
  if (on) { e.stopPropagation(); post("/api/part", { key: on.dataset.on, on: true }).then(() => go(on.dataset.on)); return; }
  if (re) { e.stopPropagation(); post("/api/part/restart", { key: re.dataset.restart }); return; }
  if (card) go(card.dataset.open);
});

// --- Settings -----------------------------------------------------------------

function roleCards(box, current, onPick) {
  box.innerHTML = ROLES.map(r => `<button class="role${r.key === current ? " on" : ""}" data-role="${r.key}">${icon(r.icon)}<b>${r.name}</b><span>${r.text}</span></button>`).join("");
  for (const b of box.querySelectorAll("[data-role]")) b.onclick = () => onPick(b.dataset.role);
}

const PART_TEXT = {
  engine: "Control, Composer, Event, Cameras and the OBS outputs (port 8782)",
  builder: "Design a HUD for any game (port 8800)",
  stream: "OBS streams here once; it goes out to every platform (port 8775, RTMP 1935)",
};

// A game HUD as a program of its own (Settings: every one with "Run game HUDs
// as separate programs", else each by its own switch; VALORANT's on to start with).
function ownButton(p, s) {
  const all = !!s.separate_huds, own = all || !!(s.own_program || {})[p.key];
  const title = all ? "Every game HUD runs as its own program (Run game HUDs as separate programs, below)"
    : own ? "Runs as its own program: a crash can't take the app down, and its reader can't hold up the GFX Engine. Press to run it inside the app."
      : "Runs inside the app. Press to run it as its own program.";
  return `<button class="small own${own ? " on" : ""}" data-own="${p.key}" aria-pressed="${own}" ${all ? "disabled" : ""} title="${esc(title)}">Own program</button>`;
}

function renderSettings() {
  const s = S.settings;
  roleCards($("#roles"), s.role, role => post("/api/setup", { role }));
  $("#parts-list").innerHTML = S.parts.map(p => {
    const [c, w] = STATUS[p.status] || STATUS.off;
    const on = !!s.parts[p.key];
    const desc = PART_TEXT[p.key] || `${p.kind === "sport" ? "Sports scoring and scorebug" : "Game HUD"} (port ${p.port})`;
    return `<div class="part-set"><span class="ic">${partIcon(p)}</span>
      <div class="nm"><b>${esc(p.title)}</b><span>${c ? `<span class="dot ${c}"></span>${w} · ` : ""}${esc(desc)}</span>
      ${p.status === "error" || (p.status === "starting" && p.error) ? `<span class="err">${esc(p.error)}</span>` : ""}
      ${p.separate && p.restarts ? `<span class="err">Started again ${p.restarts} time${p.restarts > 1 ? "s" : ""} after stopping by itself</span>` : ""}</div>
      ${p.status === "on" || p.status === "error" ? `<button class="small" data-restart="${p.key}">Restart</button>` : ""}
      ${isHud(p) && (on || p.status !== "off") ? ownButton(p, s) : ""}
      <button class="toggle${on ? " on" : ""}" data-toggle="${p.key}" aria-pressed="${on}" title="${on ? "Switch off" : "Switch on"}"></button></div>`;
  }).join("");
  const sep = $("#separate-huds");
  sep.classList.toggle("on", !!s.separate_huds);
  sep.setAttribute("aria-pressed", String(!!s.separate_huds));
  const cp = $("#control-pc");
  if (document.activeElement !== cp) cp.value = s.control_pc || "";
  const ck = $("#control-pc-key");
  if (document.activeElement !== ck) ck.value = s.control_pc_key || "";
  const e = S.engine;
  $("#control-pc-status").innerHTML = e.remote
    ? (e.base ? `<span class="dot ${e.ok ? "g" : "r"}"></span> ${e.ok ? "Connected to " + esc(e.base) : "Can't reach " + esc(e.base) + (e.error ? " (" + esc(e.error) + ")" : "")}` : "Not set")
    : "This PC runs its own GFX Engine, so this isn't used.";
  const bc = S.browser || { on: false, code: "", urls: [] };
  $("#browser-on").classList.toggle("on", !!bc.on);
  $("#browser-on").setAttribute("aria-pressed", String(!!bc.on));
  $("#browser-code").textContent = bc.on ? bc.code || "–" : "Off";
  $("#browser-urls").textContent = bc.urls.length ? bc.urls.join("  ") : "No network";
  $("#browser-copy").disabled = !bc.on || !bc.urls.length;
  $("#browser-renew").disabled = !bc.on;
  $("#browser-note").textContent = !bc.on ? "" : !bc.listening
    ? "Port 8771 is taken on this PC, so browsers can't reach the page. Close whatever uses it and restart the app."
    : "Open the address on the other device, type the code, then pick a HUD. A wrong code 8 times locks that device out for 15 minutes. "
      + "Windows Firewall must let SCC Broadcast Engine through (Network, above).";
  for (const b of document.querySelectorAll("#bg-seg button")) b.classList.toggle("on", b.dataset.bg === s.background);
  const sc = $("#solid-colour");
  if (document.activeElement !== sc) sc.value = s.solid_colour || "#0c0c0e";
  const hn = $("#home-name");
  if (document.activeElement !== hn) hn.value = s.name || "";
  const up = S.update;
  $("#u-version").textContent = S.app.version;
  $("#u-latest").textContent = up.status === "checking" ? "Checking…" : up.check_error ? `Couldn't check (${up.check_error})` : up.latest || "–";
  const ib = $("#u-install");
  ib.hidden = !(up.available && up.can_install) && !["downloading", "installing"].includes(up.status);
  ib.disabled = ["downloading", "installing"].includes(up.status);
  ib.textContent = up.status === "downloading" ? `Downloading ${up.progress}%` : up.status === "installing" ? "Installing…" : `Install ${up.latest}`;
  if (up.busy && up.available) ib.title = `${up.busy}: update once it's over`;
  const back = $("#u-back");
  back.hidden = !(up.previous && up.can_install) || ib.disabled;
  back.textContent = `↩ Go back to ${up.previous || ""}`;
  back.dataset.version = up.previous || "";
  if (up.current_nightly) $("#u-version").textContent += " (nightly build)";
  for (const b of document.querySelectorAll("#u-channel button")) b.classList.toggle("on", b.dataset.ch === up.channel);
  $("#u-channel-note").textContent = up.channel === "nightly"
    ? "Nightly: updates to the newest build, test builds included. They have the latest fixes but less testing."
    : "Stable: normal releases only." + (up.switch ? ` You're on a nightly build: install ${up.latest} to go back to the latest release.` : "");
  if (up.switch && !["downloading", "installing"].includes(up.status)) ib.textContent = `Switch to ${up.latest} (Stable)`;
  $("#f-app").textContent = S.app.app_dir;
  $("#f-data").textContent = S.app.data_dir;
  renderImported();
  if (Net && route.startsWith("settings")) Net.load();
}

$("#parts-list").addEventListener("click", e => {
  const t = e.target.closest("[data-toggle]"), r = e.target.closest("[data-restart]"), o = e.target.closest("[data-own]");
  if (t) post("/api/part", { key: t.dataset.toggle, on: !t.classList.contains("on") });
  if (r) post("/api/part/restart", { key: r.dataset.restart });
  if (o && !o.disabled) post("/api/settings", { own_program: { [o.dataset.own]: !o.classList.contains("on") } });
});
$("#save-control-pc").onclick = () => post("/api/settings", { control_pc: $("#control-pc").value });
$("#browser-on").onclick = () => post("/api/browser-control", { on: !(S.browser && S.browser.on) });
$("#browser-renew").onclick = () => {
  if (confirm("Make a new browser code? Every browser using the old one has to type the new one.")) post("/api/browser-control", { renew: true });
};
$("#browser-copy").onclick = () => {
  const u = ((S.browser || {}).urls || [])[0];
  if (u && navigator.clipboard) navigator.clipboard.writeText(u).catch(() => {});
};
$("#separate-huds").onclick = () => post("/api/settings", { separate_huds: !S.settings.separate_huds });
$("#save-control-pc-key").onclick = () => post("/api/settings", { control_pc_key: $("#control-pc-key").value });
$("#control-pc-key").addEventListener("keydown", e => { if (e.key === "Enter") $("#save-control-pc-key").click(); });
$("#control-pc").addEventListener("keydown", e => { if (e.key === "Enter") $("#save-control-pc").click(); });
for (const b of document.querySelectorAll("#bg-seg button")) b.onclick = () => post("/api/settings", { background: b.dataset.bg });
$("#solid-colour").addEventListener("change", e => post("/api/settings", { solid_colour: e.target.value }));
$("#home-name").addEventListener("change", e => post("/api/settings", { name: e.target.value }));
let uCheckTimer = 0;
$("#u-check").onclick = async () => {
  const b = $("#u-check");
  clearTimeout(uCheckTimer);
  b.classList.remove("bounce", "none", "err");
  void b.offsetWidth;  // restart the bounce on every click
  b.classList.add("bounce");
  b.disabled = true;
  b.textContent = "Checking…";
  await post("/api/update/check", {});
  const up = S.update;
  b.disabled = false;
  if (up.check_error) { b.textContent = "Couldn't check"; b.classList.add("err"); }
  else if (up.available) b.textContent = "Check now";
  else { b.textContent = "No update available"; b.classList.add("none"); }
  uCheckTimer = setTimeout(() => { b.textContent = "Check now"; b.classList.remove("none", "err"); }, 4000);
};
$("#u-check").addEventListener("animationend", e => e.currentTarget.classList.remove("bounce"));
$("#u-install").onclick = () => post("/api/update/install", {});
for (const b of document.querySelectorAll("#u-channel button")) b.onclick = () => {
  if (S.update && S.update.channel === b.dataset.ch) return;
  post("/api/update/channel", { channel: b.dataset.ch });
};
$("#u-back").onclick = () => {
  if (confirm(`Go back to ${$("#u-back").dataset.version}?\n\nThis puts back the version you had before the last update. Everything closes and reopens (about 15 seconds): graphics and HUDs go blank in OBS until it's back. Your data is kept.`))
    post("/api/update/rollback", {});
};
$("#chip-update").addEventListener("click", () => setTimeout(() => go("settings/updates")));
function renderImported() {
  const list = (S.imported && S.imported.folders) || [];
  const names = { gfxengine: "GFX Engine", lolhud: "League HUD", valhud: "VALORANT HUD", codhud: "CoD HUD",
                  rlhud: "RL HUD", smashhud: "Smash HUD", owhud: "Overwatch HUD", r6hud: "R6 HUD", eafchud: "EA FC HUD", multistream: "Multistream" };
  const bk = (S.imported && S.imported.backups) || [];
  $("#bk-list").textContent = "";
  for (const name of bk) {
    const row = document.createElement("div");
    row.className = "li";
    row.innerHTML = `<span class="mono"></span>`;
    row.firstChild.textContent = name;
    $("#bk-list").appendChild(row);
  }
  if (!bk.length) $("#bk-list").innerHTML = `<p class="mut">No backups yet: the first one is made at the next update.</p>`;
  const box = $("#imp-list");
  box.textContent = "";
  if (!list.length) { box.innerHTML = `<p class="mut">No old app folders found yet.</p>`; return; }
  for (const f of list) {
    const row = document.createElement("div");
    row.className = "li";
    row.innerHTML = `<span></span><span class="v mono"></span>`;
    row.children[0].textContent = `${names[f.part] || f.part} · ${f.at || ""}`;
    row.children[1].textContent = f.folder || "";
    box.appendChild(row);
  }
}
$("#imp-go").onclick = async () => {
  const btn = $("#imp-go");
  btn.disabled = true;
  $("#imp-result").textContent = "Importing… the engine and HUDs restart when it's done.";
  try {
    const r = await api("/api/import-old", { folder: $("#imp-folder").value.trim() });
    apply(r);
    const i = r.imported || {};
    $("#imp-result").textContent = i.sources && i.sources.length
      ? `Added ${i.teams} teams, ${i.workspaces.length} workspaces and ${i.files} files.` + (i.errors.length ? ` Problems: ${i.errors.join("; ")}` : "")
      : (i.errors && i.errors.length ? `Problems: ${i.errors.join("; ")}` : "No old app data found there.");
  } catch (e) { $("#imp-result").textContent = e.message; }
  btn.disabled = false;
};
$("#open-backups").onclick = () => post("/api/open-folder", { which: "backups" });
$("#open-data").onclick = () => post("/api/open-folder", { which: "data" });
$("#open-app").onclick = () => post("/api/open-folder", { which: "app" });

// --- background -----------------------------------------------------------------

function renderBackground() {
  if (!S) return;
  const bg = $("#bg"), v = $("#bg-video"), loop = S.settings.background === "loop";
  document.documentElement.style.setProperty("--bg", S.settings.solid_colour || "#0c0c0e");
  bg.className = "bg " + (loop ? "loop" : "solid");
  if (loop && !v.src) { v.src = "assets/bg-loop.webm"; v.play().catch(() => {}); }
  if (!loop && v.src) { v.pause(); v.removeAttribute("src"); v.load(); }
}

// --- first start ----------------------------------------------------------------

const pick = { role: "control", games: new Set() };
function renderSetup() {
  roleCards($("#setup-roles"), pick.role, role => { pick.role = role; renderSetup(); });
  const choice = g => `<button class="${pick.games.has(g.key) ? "on" : ""}" data-game="${g.key}"><img src="assets/games/${g.icon}" alt="">${esc((GAME_INFO[g.key] || {}).short || g.title)}</button>`;
  $("#setup-games").innerHTML = S.parts.filter(p => p.kind === "game").map(choice).join("");
  const sports = S.parts.filter(p => p.kind === "sport");
  $("#setup-sports-h").hidden = !sports.length;
  $("#setup-sports").innerHTML = sports.map(choice).join("");
  for (const b of document.querySelectorAll("#setup-games [data-game], #setup-sports [data-game]")) {
    b.onclick = () => { const k = b.dataset.game; pick.games.has(k) ? pick.games.delete(k) : pick.games.add(k); renderSetup(); };
  }
  $("#setup-controlpc").hidden = pick.role !== "hud";
}
$("#setup-go").onclick = () => {
  const parts = {};
  for (const g of S.parts.filter(isHud)) parts[g.key] = pick.games.has(g.key);
  const body = { role: pick.role, parts };
  if (pick.role === "hud") body.control_pc = $("#setup-control-pc").value;
  post("/api/setup", body).then(() => go("home"));
};

// --- start ------------------------------------------------------------------------

paintIcons();
try { const saved = localStorage.getItem("sccbe-route"); if (!REMOTE && !location.hash && saved) history.replaceState(null, "", "#" + saved); } catch (e) { /* private window */ }
if (REMOTE) {
  $(".brand").href = "#engine/control";
  document.title = "SCC Broadcast Engine · Control";
}
route = location.hash.slice(1) || "home";
if (REMOTE && !REMOTE_ROUTES.test(route)) show();
refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 2000);

// --- Settings > Network --------------------------------------------------------

var Net = (() => {   // (var: show() can run before this line)
  let N = null, loading = false, last = 0;
  const STATE = { open: ["g", "Answers"], refused: ["y", "Nothing listening"], timeout: ["r", "No answer (blocked)"], noname: ["r", "Name not found"] };
  async function load(force) {
    if (REMOTE || loading || (!force && Date.now() - last < 4000)) return;
    loading = true;
    try { N = await api("/api/network"); last = Date.now(); render(); } catch (e) { /* closing */ }
    loading = false;
  }
  async function act(path, body) {
    try { N = await api(path, body); last = Date.now(); render(); return true; } catch (e) { alertBox(e.message); return false; }
  }
  function render() {
    if (!N) return;
    $("#net-me").textContent = `${N.hostname} · ${N.addresses.join(", ") || "no network"}`;
    $("#net-others").innerHTML = N.other_networks.length
      ? N.other_networks.map(e => `<div class="net-row"><div class="nm"><b class="mono">${esc(e)}</b><span>${e.includes("/") ? "A whole network (VLAN)" : "One PC"}</span></div>
          <button data-net-remove="${esc(e)}">Remove</button></div>`).join("")
      : `<p class="mut small">None yet.</p>`;
    $("#net-suggest").textContent = N.suggest.length ? `On the PCs on other networks, add this PC's network here: ${N.suggest.join(", ")}` : "";
    $("#net-parts").innerHTML = N.parts.filter(p => p.running).map(p => {
      const how = p.open ? "Other PCs can connect" : p.can_share ? "This PC only (other PCs get “refused to connect”)" : "This PC only";
      return `<div class="net-row"><span class="dot ${p.open ? "g" : "y"}"></span><div class="nm"><b>${esc(p.title)}</b><span>Port ${p.port} · ${how}</span></div>
        ${p.can_share ? `<button data-net-share="${p.key}" data-on="${p.open ? 0 : 1}">${p.open ? "This PC only" : "Let other PCs connect"}</button>` : ""}</div>`;
    }).join("") || `<p class="mut small">Nothing running.</p>`;
    $("#net-fw-row").hidden = !N.windows;
    $("#net-ports").textContent = `If PCs still can't reach each other, the network between the VLANs is blocking it. IT needs to allow ${N.ports_text}.`;
  }
  function renderCheck(r) {
    const cls = r.verdict === "ok" && r.results.every(x => x.state === "open") ? "ok" : r.verdict === "ok" ? "" : "bad";
    $("#net-result").innerHTML = `<p class="net-sum ${cls}">${esc(r.summary)}</p>` + r.results.map(x => {
      const [c, w] = STATE[x.state] || ["", x.state];
      return `<div class="net-row"><span class="dot ${c}"></span><div class="nm"><b>${x.port}</b> ${esc(x.what)}<span>${w}${x.ms != null ? ` · ${x.ms} ms` : ""}${x.name ? ` · ${esc(x.name)}` : ""}</span></div></div>`;
    }).join("") + (r.ip && !r.same_network && !N.other_networks.some(e => e === r.host || (e.includes("/") && sameNet(e, r.ip)))
      ? `<div class="row"><button data-net-addnet="${esc(r.ip.split(".").slice(0, 3).join(".") + ".0/24")}">Look on ${esc(r.ip.split(".").slice(0, 3).join(".") + ".x")} from now on</button></div>` : "");
  }
  const sameNet = (net, ip) => net.endsWith("/24") && net.split(".").slice(0, 3).join(".") === ip.split(".").slice(0, 3).join(".");
  async function fw(fix) {
    const box = $("#net-fw");
    box.textContent = fix ? "Windows asks for administrator rights: press Yes…" : "Checking Windows Firewall…";
    try {
      const f = await api("/api/network/firewall", fix ? {} : undefined);
      box.innerHTML = `<span class="dot ${f.verdict === "ok" ? "g" : f.verdict === "source" ? "" : "r"}"></span> ${esc(f.text || "")}` +
        (f.profiles && f.profiles.length ? ` <span class="mut">(this PC's network: ${f.profiles.map(p => esc(p.category)).join(", ")})</span>` : "");
      load(true);
    } catch (e) { box.textContent = e.message; }
  }
  $("#net-add-go").onclick = async () => { if (await act("/api/network/other", { add: $("#net-add").value })) $("#net-add").value = ""; };
  $("#net-add").addEventListener("keydown", e => { if (e.key === "Enter") $("#net-add-go").click(); });
  $("#net-others").addEventListener("click", e => { const b = e.target.closest("[data-net-remove]"); if (b) act("/api/network/other", { remove: b.dataset.netRemove }); });
  $("#net-parts").addEventListener("click", e => {
    const b = e.target.closest("[data-net-share]");
    if (b) { b.disabled = true; act("/api/network/share", { key: b.dataset.netShare, on: b.dataset.on === "1" }).then(() => setTimeout(() => load(true), 1500)); }
  });
  $("#net-result").addEventListener("click", e => {
    const b = e.target.closest("[data-net-addnet]");
    if (b) { act("/api/network/other", { add: b.dataset.netAddnet }); b.closest(".row").remove(); }
  });
  $("#net-check-go").onclick = async () => {
    const b = $("#net-check-go");
    b.disabled = true; b.textContent = "Checking…";
    $("#net-result").innerHTML = "";
    try { renderCheck(await api("/api/network/check", { host: $("#net-check").value })); }
    catch (e) { $("#net-result").innerHTML = `<p class="net-sum bad">${esc(e.message)}</p>`; }
    b.disabled = false; b.textContent = "Check";
  };
  $("#net-check").addEventListener("keydown", e => { if (e.key === "Enter") $("#net-check-go").click(); });
  $("#net-fw-check").onclick = () => fw(false);
  $("#net-fw-fix").onclick = () => fw(true);
  return { load };
})();

// --- Settings > Performance -------------------------------------------------------
// Asks for /api/perf every 2 s while watched (and only then: leaving Settings
// stops it); the app samples nothing otherwise. "Record 2 minutes" samples
// every second in the app itself and saves data/shell/perf/perf-<time>.json.

var Perf = (() => {   // (var: show() can run before this line)
  let on = false, timer = 0, P = null;
  const n = (v, d = 1) => v == null ? "–" : Number(v).toFixed(d);
  const cls = (v, hot, bad) => v == null ? "" : v >= bad ? "bad" : v >= hot ? "hot" : "";
  function watch(want) {
    if (REMOTE) return;
    if (want === on) return;
    on = want;
    clearTimeout(timer);
    $("#perf-watch").textContent = on ? "Stop watching" : "Watch live";
    $("#perf-body").hidden = !on && !P;
    if (on) load();
  }
  async function load() {
    clearTimeout(timer);
    try { P = await api("/api/perf"); render(); } catch (e) { $("#perf-status").textContent = e.message; }
    if (on || (P && P.recording && P.recording.on)) timer = setTimeout(load, P && P.recording && P.recording.on ? 1000 : 2000);
  }
  function table(head, rows) {
    return `<table><tr>${head.map(h => `<th>${h}</th>`).join("")}</tr>${rows.join("")}</table>`;
  }
  function render() {
    if (!P) return;
    $("#perf-body").hidden = false;
    const r = P.recording || {};
    const rec = $("#perf-record");
    rec.disabled = !!r.on;
    rec.textContent = r.on ? `Recording… ${r.left} s` : "Record 2 minutes";
    const ram = P.ram ? ` · memory in use ${P.ram.used_pct}% of ${Math.round(P.ram.total_mb / 1024)} GB` : "";
    $("#perf-status").innerHTML = (P.psutil ? `${P.cpus} CPU threads · whole PC ${n(P.cpu_total_pct, 0)}% busy${ram}`
      : `Programs' CPU and memory need psutil, which this build hasn't got: the rest is shown.`)
      + (r.file ? `<br>Last recording: <span class="mono">${esc(r.file)}</span>` : "");
    // Programs: % of one core (100 = one CPU thread flat out) and of the whole PC.
    const rows = [];
    for (const g of P.programs || []) {
      rows.push(`<tr><td><b>${esc(g.label)}</b>${g.count > 1 ? ` <span class="mut">(${g.count})</span>` : ""}</td>
        <td class="${cls(g.cpu, 50, 90)}">${n(g.cpu)}</td><td>${n(g.cpu == null ? null : g.cpu / P.cpus)}</td><td>${n(g.ram_mb, 0)}</td></tr>`);
      if (g.count > 1) for (const e of g.processes.slice(0, 6))
        rows.push(`<tr class="sub"><td>${esc(e.name)} <span class="mono">${e.pid}</span></td><td>${n(e.cpu)}</td><td></td><td>${n(e.ram_mb, 0)}</td></tr>`);
    }
    $("#perf-programs").innerHTML = P.psutil
      ? table(["Program", "CPU % of a core", "% of the PC", "Memory MB"], rows) + `<p>CPU is since the last look (the first look has none yet).</p>`
      : `<p>Not available without psutil.</p>`;
    $("#perf-stalls").innerHTML = table(["Program", "Typical ms", "95% under ms", "Worst ms", "Probe"],
      (P.stalls || []).map(s => `<tr><td>${esc(s.program)}</td><td>${n(s.p50)}</td><td class="${cls(s.p95, 20, 50)}">${n(s.p95)}</td>
        <td class="${cls(s.max, 50, 100)}">${n(s.max)}</td><td>${s.running ? "on" : "starting"}</td></tr>`));
    const val = (P.timers || {})["val.reader"] || {};
    const names = { capture: "Capture (whole frame)", "select.check": "Agent select check", read_frame: "Read frame",
      ocr: "Text recognition", "ocr.remembered": "Text remembered (no recognition)", kill_feed: "Kill feed", main_loop: "Main loop (one look)",
      "alive.capture": "Health bars: capture", alive_loop: "Health bars loop", "spectate.capture_whole": "Spectate: whole frame",
      "spectate.capture_area": "Spectate: one area", spectate_loop: "Spectate loop (one look)" };
    const keys = Object.keys(val);
    $("#perf-timers").innerHTML = keys.length ? table(["Stage", "Count", "Per s", "Average ms", "95% under ms", "Worst ms", "ms per s"],
      keys.map(k => { const t = val[k]; return `<tr><td>${esc(names[k] || k)}</td><td>${t.count}</td><td>${n(t.per_s)}</td><td>${n(t.avg)}</td>
        <td class="${cls(t.p95, 50, 100)}">${n(t.p95)}</td><td class="${cls(t.max, 80, 200)}">${n(t.max)}</td><td>${n(t.avg == null ? null : t.avg * t.per_s, 0)}</td></tr>`; }))
      : `<p>Nothing read in the last minute (the VALORANT HUD isn't reading a match).</p>`;
    $("#perf-pages").innerHTML = (P.pages || []).length ? table(["Page", "Shown by", "FPS", "Frames over 50 ms", "Worst ms", "Size"],
      P.pages.map(f => `<tr><td>${esc(f.part === "val" ? "VALORANT " : "GFX ")}${esc(f.page)}${f.hidden ? " <span class=\"mut\">(hidden)</span>" : ""}</td>
        <td class="mono">${esc(f.client)}</td><td class="${cls(f.fps ? 60 - f.fps : null, 15, 30)}">${n(f.fps)}</td>
        <td class="${cls(f.long_frames, 1, 10)}">${f.long_frames} in ${n(f.seconds, 0)} s</td><td>${n(f.worst_ms, 0)}</td><td>${f.width}x${f.height}</td></tr>`))
      : `<p>No overlay page has reported yet (they start within a few seconds of this opening, while they're showing).</p>`;
    const th = [];
    for (const [prog, list] of Object.entries(P.threads || {}))
      for (const t of list.slice(0, 8)) if (t.cpu) th.push([prog, t]);
    th.sort((a, b) => b[1].cpu - a[1].cpu);
    $("#perf-threads").innerHTML = th.length ? table(["Thread", "Program", "CPU % of a core"],
      th.slice(0, 15).map(([prog, t]) => `<tr><td>${esc(t.name)}</td><td>${esc(prog)}</td><td class="${cls(t.cpu, 30, 70)}">${n(t.cpu)}</td></tr>`))
      : `<p>${P.psutil ? "Busy threads show from the second look on." : "Not available without psutil."}</p>`;
    const nat = (P.native || []).filter(x => x.version || Object.keys(x.paths || {}).length);
    $("#perf-native").innerHTML = nat.length ? table(["Program", "Module", "Used for"],
      nat.map(x => `<tr><td>${esc(x.program)}</td><td>${x.version ? "v" + esc(x.version) : "not installed"}</td><td>${
        Object.entries(x.paths || {}).map(([f, how]) => `${esc(f)}: ${esc(how)}`).join("<br>") || "nothing read yet"}</td></tr>`))
      : "<p>Not in use yet (shows once a reader has run).</p>";
  }
  $("#perf-watch").onclick = () => watch(!on);
  $("#perf-record").onclick = async () => {
    try { await api("/api/perf/record", {}); } catch (e) { return alertBox(e.message); }
    load();
  };
  $("#perf-folder").onclick = () => post("/api/open-folder", { which: "perf" });
  return { watch };
})();
