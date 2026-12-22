// The control panel: shared bits (the engine's state, talking to it, tabs)
// and the Control page (Preview / Program, the take bar, the rundown and the
// selected graphic's fields). Composer is in composer.js, the other pages in pages.js.
"use strict";

// --- helpers ---------------------------------------------------------------
function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v == null || v === false) continue;
    if (k === "class") e.className = v;
    else if (k === "style" && typeof v === "object") Object.assign(e.style, v);
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k in e && typeof v !== "string") e[k] = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const kid of kids.flat()) if (kid != null && kid !== false) e.append(kid instanceof Node ? kid : String(kid));
  return e;
}
const $ = s => document.querySelector(s);

// The pairing code: an engine can ask other PCs for it before they change
// anything. Every change this page sends carries it (kept per engine in this
// browser); the first time the engine asks, a box asks for it.
const Pairing = (() => {
  const STORE = "scc-pairing-code";
  const raw = window.fetch.bind(window);
  let asking = null;
  let given = new URLSearchParams(location.search).get("key") || "";   // (SCC Broadcast Engine on a HUD PC passes it)
  const stored = () => { try { return localStorage.getItem(STORE) || ""; } catch (e) { return ""; } };
  const get = () => (given || stored()).replace(/\D/g, "");
  const set = v => { given = ""; try { v ? localStorage.setItem(STORE, v) : localStorage.removeItem(STORE); } catch (e) { /* (private window) */ } };
  function ask(why) {
    if (asking) return asking;
    asking = new Promise(resolve => {
      const input = h("input", { inputmode: "numeric", autocomplete: "off", maxlength: 6, placeholder: "6 digits",
        style: { fontSize: "22px", letterSpacing: "4px", width: "9em" } });
      const done = v => { back.remove(); asking = null; resolve(v); };
      const go = () => done(input.value.replace(/\D/g, "") || null);
      input.addEventListener("keydown", e => { if (e.key === "Enter") go(); if (e.key === "Escape") done(null); });
      const back = h("div", { class: "dialog-back" },
        h("div", { class: "dialog panel" },
          h("div", { class: "pad" },
            h("h3", {}, "Pairing code"),
            h("p", { class: "muted small" }, why || "This engine asks other PCs for its pairing code before they change anything."),
            h("p", { class: "muted small" }, "On the engine's own PC it's under Outputs > Network."),
            h("label", {}, "Code", input)),
          h("div", { class: "dialog-btns" }, h("span", { style: { flex: 1 } }),
            h("button", { type: "button", onclick: () => done(null) }, "Cancel"),
            h("button", { type: "button", class: "primary", onclick: go }, "Use code"))));
      document.body.append(back);
      input.focus();
    });
    return asking;
  }
  const sameOrigin = input => {
    const url = typeof input === "string" ? input : (input && input.url) || "";
    return !/^[a-z]+:/i.test(url) || url.startsWith(location.origin + "/");
  };
  window.fetch = async (input, init) => {
    const method = String((init && init.method) || (input && input.method) || "GET").toUpperCase();
    if (method === "GET" || method === "HEAD" || !sameOrigin(input)) return raw(input, init);
    const send = code => {
      const headers = new Headers((init && init.headers) || {});
      if (code) headers.set("X-SCC-Key", code);
      return raw(input, { ...(init || {}), headers });
    };
    let r = await send(get());
    for (let tries = 0; r.status === 401 && tries < 3; tries++) {
      const answer = await r.clone().json().catch(() => ({}));
      if (answer.code !== "key_needed") break;
      const code = await ask(tries ? "That code wasn't right. Check it on the engine's PC (Outputs > Network)." : "");
      if (!code) break;
      set(code);
      r = await send(code);
    }
    return r;
  };
  return { get, set, ask };
})();
const esc =s => String(s == null ? "" : s).replace(/[&<>"]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
let toastTimer;
function toast(msg, error, ms) {
  const t = $("#toast");
  t.textContent = msg;
  t.className = "toast" + (error ? " error" : "");
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), ms || (error ? 6000 : 2200));
}
async function api(path, body) {
  const r = await fetch(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body || {}) });
  const data = await r.json().catch(() => ({}));
  if (!r.ok || data.error) { toast(data.error || `${path} failed (${r.status})`, true); throw new Error(data.error || r.status); }
  return data;
}
function debounce(fn, ms) {
  let t;
  return (...args) => { clearTimeout(t); t = setTimeout(() => fn(...args), ms); };
}
function copy(text, what) {
  const done = () => toast(`Copied ${what || text}`);
  if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(text).then(done, () => fallback());
  else fallback();
  function fallback() {
    const t = h("textarea", { style: { position: "fixed", opacity: 0 } }, text);
    document.body.appendChild(t); t.select();
    try { document.execCommand("copy"); done(); } catch (e) { toast("Couldn't copy", true); }
    t.remove();
  }
}
const fmtBytes = n => n > 1e9 ? (n / 1e9).toFixed(1) + " GB" : n > 1e6 ? (n / 1e6).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1e3)) + " KB";

// A small, still picture of a graphic (cached until it or its values change).
const thumbCache = new Map();
function thumb(comp, values, width) {
  const key = comp.id + ":" + width;
  const sig = JSON.stringify([comp.layers, values]);
  let entry = thumbCache.get(key);
  if (!entry || entry.sig !== sig) {
    const box = h("div", { class: "thumb", style: { width: width + "px", height: Math.round(width * 9 / 16) + "px" } });
    const stage = h("div", { class: "gfx-stage", style: { transform: `scale(${width / GFX.W})` } });
    stage.appendChild(GFX.buildComp(comp, values || {}, { still: true, muted: true }));
    box.appendChild(stage);
    if (entry) GFX.destroy(entry.box);
    entry = { sig, box };
    thumbCache.set(key, entry);
  }
  return entry.box;
}

// --- the engine's state ----------------------------------------------------
const App = {
  state: null,
  assets: [],
  assetsRev: null,
  listeners: [],
  tab: null,
  on(fn) { this.listeners.push(fn); },
  comps() { return this.state ? this.state.project.compositions : []; },
  comp(id) { return this.comps().find(c => c.id === id); },
  fields(comp) {
    // The graphic's fields, once each, in layer order (top first).
    const seen = new Map();
    for (const l of [...(comp.layers || [])].reverse()) if (l.field && !seen.has(l.field)) seen.set(l.field, l);
    return [...seen.values()];
  },
  async loadAssets() {
    const r = await fetch("/api/assets").then(r => r.json());
    this.assets = r.assets;
    this.assetsRev = r.rev;
    this.emit("assets");
  },
  emit(what) { for (const fn of this.listeners) { try { fn(this.state, what); } catch (e) { console.error(e); } } },
  apply(msg) {
    // (each message has only what changed: the rest is as it was)
    const state = this.state = Object.assign({}, this.state, msg);
    if (msg.fonts) GFX.loadFonts(state.fonts);
    if (msg.data) {
      GFX.setClock(state.data.now);
      GFX.setData(state.data.tables);
    }
    if (state.assets_rev !== this.assetsRev) this.loadAssets();
    this.emit("state");
  },
};
window.App = App;

function connect() {
  const es = new EventSource("/api/stream");
  es.onmessage = e => App.apply(JSON.parse(e.data));
}
fetch("/api/state").then(r => r.json()).then(s => App.apply(s)).finally(connect);

// --- tabs and header -------------------------------------------------------
const pages = {};
function showTab(name) {
  if (!pages[name] && name !== "control") name = "control";
  App.tab = name;
  for (const b of document.querySelectorAll("#tabs button[data-tab]")) b.classList.toggle("on", b.dataset.tab === name);
  // (Assets, Data, Transitions and Outputs are under Extras: it shows which one is open)
  const extra = document.querySelector(`#extras-menu button[data-tab="${name}"]`);
  $("#extras-btn").classList.toggle("on", !!extra);
  $("#extras-btn").firstChild.textContent = extra ? extra.textContent + " " : "Extras ";
  extrasMenu(false);
  for (const p of document.querySelectorAll(".page")) p.hidden = p.id !== "page-" + name;
  try { localStorage.setItem("gfx-tab", name); } catch (e) { /* private window */ }
  if (pages[name] && pages[name].shown) pages[name].shown();
  if (location.hash !== "#" + name) history.replaceState(null, "", "#" + name);
}
document.querySelectorAll("#tabs button[data-tab]").forEach(b => b.addEventListener("click", () => showTab(b.dataset.tab)));
pages.appearance = { shown() { if (window.Appearance) Appearance.render($("#appearance-box")); } };
function extrasMenu(open) {
  $("#extras-menu").hidden = !open;
  $("#extras-btn").setAttribute("aria-expanded", String(open));
}
$("#extras-btn").addEventListener("click", e => { e.stopPropagation(); extrasMenu($("#extras-menu").hidden); });
document.addEventListener("click", e => { if (!e.target.closest("#extras")) extrasMenu(false); });
document.addEventListener("keydown", e => { if (e.key === "Escape") extrasMenu(false); });
addEventListener("load", () => {
  let start = location.hash.slice(1);
  if (!start) { try { start = localStorage.getItem("gfx-tab") || "control"; } catch (e) { start = "control"; } }
  showTab(start);
});

const projectName = $("#project-name");
projectName.addEventListener("change", () => api("/api/project", { name: projectName.value }));
App.on(s => {
  if (document.activeElement !== projectName) projectName.value = s.project.name;
  document.title = `${s.project.name} · GFX Engine`;
  const net = $("#net");
  const addr = s.app.addresses[0];
  net.className = "pill" + (s.app.network ? " on" : "");
  net.textContent = s.app.network ? `${addr || "localhost"}:${s.app.port}` : "This PC only";
  $("#version").textContent = s.app.version === "dev" ? "dev" : s.app.version;
  const up = s.update, btn = $("#update");
  btn.hidden = !(up.available && up.can_install) && up.status !== "downloading" && up.status !== "installing";
  btn.disabled = up.status === "downloading" || up.status === "installing";
  btn.textContent = up.status === "downloading" ? `Downloading ${up.progress}%` : up.status === "installing" ? "Installing…" : `Update to ${up.latest}`;
  if (up.busy && up.available) btn.title = `${up.busy}: update once it's over`;
  // "Go back to vX": the version the last update replaced, kept beside the app.
  const back = $("#update-back");
  back.hidden = !(up.previous && up.can_install) || btn.disabled;
  back.textContent = `↩ Go back to ${up.previous || ""}`;
  back.dataset.version = up.previous || "";
  if (up.channel === "test") $("#version").textContent += " (test builds)";
});
$("#update").addEventListener("click", () => api("/api/update/install"));
$("#update-back").addEventListener("click", e => {
  if (confirm(`Go back to ${e.currentTarget.dataset.version}?\n\nThis puts back the version you had before the last update. The engine closes and reopens (about 10 seconds): Program goes blank in OBS until it's back. Your workspace and settings are kept.`))
    api("/api/update/rollback");
});

// --- CONTROL ----------------------------------------------------------------
(function control() {
  const pvw = $("#mon-pvw"), pgm = $("#mon-pgm");
  pvw.src = "/output?bus=preview&monitor=1&bg=checker";
  pgm.src = "/output?bus=program&monitor=1&bg=checker";
  $("#pgm-open").href = "/output?bg=checker";
  let selected = null;
  try { selected = localStorage.getItem("gfx-sel"); } catch (e) { /* */ }
  let transition = null;
  try { transition = localStorage.getItem("gfx-tr"); } catch (e) { /* */ }

  function chosen(s) {
    const enabled = s.project.transitions.filter(t => t.enabled !== false);
    const t = enabled.find(t => t.id === transition) || enabled.find(t => t.id === s.project.default_transition) || enabled[0];
    return t ? t.id : "cut";
  }

  // The take bar.
  function renderChips(s) {
    const box = $("#tr-chips");
    const enabled = s.project.transitions.filter(t => t.enabled !== false);
    const cur = chosen(s);
    const sig = JSON.stringify([enabled.map(t => [t.id, t.name]), cur]);
    if (box.dataset.sig === sig) return;
    box.dataset.sig = sig;
    box.replaceChildren(...enabled.map((t, i) => h("button", {
      class: t.id === cur ? "on" : "", title: `${t.name} (${i + 1})`,
      onclick: () => { transition = t.id; try { localStorage.setItem("gfx-tr", t.id); } catch (e) { /* */ } renderChips(App.state); },
    }, t.name, h("span", { class: "k" }, i < 9 ? String(i + 1) : ""))));
  }
  async function take(tid) {
    const btn = $("#take");
    btn.classList.add("busy");
    try { await api("/api/take", { transition: tid || chosen(App.state) }); } finally { setTimeout(() => btn.classList.remove("busy"), 400); }
  }
  // How long after a stinger TAKE the graphics play their animations.
  const delay = $("#stinger-delay");
  delay.addEventListener("change", () => {
    const ms = Math.max(0, Math.round(+delay.value || 0));
    delay.value = ms || "";
    api("/api/project", { stinger_anim_delay: ms });
  });
  App.on(s => {
    $("#stinger-delay-row").hidden = !s.project.transitions.some(t => t.type === "stinger" && t.enabled !== false);
    if (document.activeElement !== delay) delay.value = s.project.stinger_anim_delay || "";
  });
  $("#take").addEventListener("click", () => take());
  $("#cut").addEventListener("click", () => take("cut"));
  $("#pgm-clear").addEventListener("click", () => api("/api/clear", { bus: "program", transition: chosen(App.state) }));
  $("#pvw-clear").addEventListener("click", () => api("/api/clear", { bus: "preview" }));
  addEventListener("keydown", e => {
    if (App.tab !== "control" || /INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName) || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.code === "Space") { e.preventDefault(); take(); }
    else if (e.key === "Enter") { e.preventDefault(); take("cut"); }
    else if (/^[1-9]$/.test(e.key)) {
      const t = App.state.project.transitions.filter(t => t.enabled !== false)[+e.key - 1];
      if (t) { transition = t.id; renderChips(App.state); }
    }
  });

  // The rundown.
  const KIND_TITLES = [["board", "Full-page boards"], ["lower third", "Lower thirds"], ["overlay", "Overlays"]];
  const filter = $("#rundown-filter");
  filter.addEventListener("input", () => renderRundown(App.state, true));
  let dragId = null;
  function renderRundown(s, force) {
    const list = $("#rundown");
    const q = filter.value.trim().toLowerCase();
    const comps = s.project.compositions.filter(c => !q || c.name.toLowerCase().includes(q));
    const pv = s.live.preview, pg = s.live.program;
    if (!selected || !App.comp(selected)) selected = comps[0] && comps[0].id;
    const sig = JSON.stringify([comps.map(c => [c.id, c.name, c.kind, c.layers]), pv.on, pg.on, pv.values, selected]);
    if (!force && list.dataset.sig === sig) return;
    list.dataset.sig = sig;
    // Where the operator is now: read before building, because the cached thumbnails move
    // into the new rows and the old list shrinks under the scroll (it jumped up on every PVW / TAKE).
    const top = list.scrollTop;
    if (!comps.length) {
      list.replaceChildren(h("div", { class: "empty" }, q ? "Nothing matches." : "No graphics yet. Make one in Composer, or add a Photoshop file in Assets."));
      return;
    }
    // Full-page boards, lower thirds, overlays: one board and one lower third on air at a time.
    const rows = [];
    for (const [kind, title] of KIND_TITLES) {
      const these = comps.filter(c => (c.kind || "overlay") === kind && !c.hud);
      if (!these.length) continue;
      rows.push(h("div", { class: "rd-group" }, title), ...these.map(row));
    }
    // A connected game HUD's own pages (VALORANT's agent select...), live from the HUD.
    const huds = comps.filter(c => c.hud);
    if (huds.length) rows.push(h("div", { class: "rd-group" }, "Game HUD"), ...huds.map(row));
    list.replaceChildren(...rows);
    list.scrollTop = top;
  }
  // Rebuild a list and keep it scrolled where it was (or back to the top when keep is false).
  function keepScroll(el, fn, keep = true) {
    const top = keep ? el.scrollTop : 0;
    fn();
    el.scrollTop = top;
  }
  function row(c) {
    const pv = App.state.live.preview, pg = App.state.live.program;
    const onPvw = pv.on.includes(c.id), onPgm = pg.on.includes(c.id);
    const nFields = App.fields(c).length;
    return h("div", {
      class: `rd${onPvw ? " on-pvw" : ""}${onPgm ? " on-pgm" : ""}${c.id === selected ? " sel" : ""}`, draggable: true,
      onclick: () => select(c.id),
      ondblclick: () => api("/api/cue", { id: c.id, on: !onPvw }),
      ondragstart: e => { dragId = c.id; e.dataTransfer.effectAllowed = "move"; },
      ondragover: e => { e.preventDefault(); },
      ondrop: e => {
        e.preventDefault();
        if (!dragId || dragId === c.id) return;
        const ids = App.comps().map(x => x.id).filter(x => x !== dragId);
        ids.splice(ids.indexOf(c.id), 0, dragId);
        api("/api/comp/order", { ids });
      },
    },
      h("div", { class: "bar" }),
      thumb(c, pv.values[c.id], 112),
      h("div", { style: { minWidth: 0 } }, h("div", { class: "name" }, c.name),
        h("div", { class: "sub" }, `${nFields} field${nFields === 1 ? "" : "s"}`, onPgm ? " · ON AIR" : onPvw ? " · on preview" : "")),
      h("div", { class: "btns" },
        h("button", { class: "pvw-btn" + (onPvw ? " on" : ""), title: "On / off Preview (double-click the row)",
          onclick: e => { e.stopPropagation(); api("/api/cue", { id: c.id, on: !onPvw }); } }, "PVW"),
        h("button", { class: "in-btn" + (onPgm ? " on" : ""), title: onPgm ? "Take it off air (its Out animation)" : "Straight on air (its In animation): a board or lower third replaces the one on air, the rest stays",
          onclick: e => { e.stopPropagation(); api("/api/program", { id: c.id, on: !onPgm }); } }, onPgm ? "OUT" : "IN")));
  }
  function select(id) {
    selected = id;
    try { localStorage.setItem("gfx-sel", id); } catch (e) { /* */ }
    renderRundown(App.state, true);
    renderFields(App.state, true);
  }
  window.selectGraphic = select;

  // The selected graphic's fields (they change Preview as you type).
  const sendValues = {};
  function push(id, field, value) {
    (sendValues[id] = sendValues[id] || {})[field] = value;
    pushSoon();
  }
  const pushSoon = debounce(() => {
    for (const [id, values] of Object.entries(sendValues)) { api("/api/values", { id, values, bus: "preview" }); delete sendValues[id]; }
  }, 150);
  $("#fields-send").addEventListener("click", () => { if (selected) api("/api/send", { id: selected }); });

  const GLOBAL_PICTURES = [["{{Global!Left logo}}", "Left team's logo"], ["{{Global!Right logo}}", "Right team's logo"],
    ["{{Global!Tournament logo}}", "Tournament logo (1:1)"], ["{{Global!Tournament logo wide}}", "Tournament logo (wide)"], ["{{Sponsors}}", "Sponsors (in turn)"]];
  function assetOptions(kind, current) {
    const kinds = kind === "image" ? ["image"] : kind === "video" ? ["video", "image"] : kind === "lottie" ? ["lottie"] : [kind];
    const opts = App.assets.filter(a => kinds.includes(a.kind));
    const out = [h("option", { value: "" }, "(as designed)")];
    if (kind === "image") {
      out.push(h("optgroup", { label: "Global configuration" },
        ...GLOBAL_PICTURES.map(([t, label]) => h("option", { value: t, selected: t === current }, label))));
    }
    out.push(...opts.map(a => h("option", { value: a.path, selected: a.path === current }, a.path.replace(/^(assets|library)\//, ""))));
    return out;
  }

  function renderFields(s, force) {
    const box = $("#fields");
    const comp = App.comp(selected);
    $("#fields-title").textContent = comp ? comp.name : "Fields";
    if (!comp) { box.replaceChildren(h("div", { class: "empty" }, "Pick a graphic.")); return; }
    const fields = App.fields(comp);
    const pvVals = s.live.preview.values[comp.id] || {};
    const pgVals = s.live.program.values[comp.id] || {};
    const onAir = s.live.program.on.includes(comp.id);
    const differs = onAir && fields.some(l => (pvVals[l.field] ?? "") !== (pgVals[l.field] ?? ""));
    $("#fields-send").classList.toggle("differs", differs);
    $("#fields-send").disabled = !fields.length;
    const bracket = comp.layers.some(l => l.type === "bracket");
    const sched = comp.layers.some(l => /\{\{\s*Schedule!/i.test(l.show || ""));
    const standing = comp.layers.some(l => /\{\{\s*Standings!/i.test(l.show || ""));
    const clock = comp.layers.some(l => /\{\{\s*clock\s*\}\}/i.test(l.text || ""));
    const timer = comp.layers.some(l => /\{\{\s*timer\s*\}\}/i.test(l.text || ""));
    const roster = comp.layers.some(l => /\{\{\s*(Roster|Opponent)!/i.test((l.text || "") + (l.src || "")));
    const desk = comp.layers.some(l => /\{\{\s*Desk!/i.test((l.text || "") + (l.src || "") + (l.recolor || "") + (l.color || "")));
    const opponent = comp.layers.some(l => /\{\{\s*Opponent!/i.test((l.text || "") + (l.src || "")));
    const mvp = comp.layers.some(l => /\{\{\s*Stats!MVP/i.test((l.text || "") + (l.src || "")));
    const caster = comp.layers.some(l => /Global!Caster/i.test(l.move || ""));
    const textColours = comp.layers.some(l => /\{\{\s*Global!Text (primary|secondary)\s*\}\}/i.test(l.color || ""));
    const pics = comp.layers.some(l => /\{\{\s*Stats!.*(headshot|champion)\}\}/i.test(l.src || ""));
    // (a graphic with a team's colour in it: Primary or Secondary for each team)
    const teamCol = comp.layers.some(l => l.type === "gameflow" || /\{\{\s*(Global|Desk)\s*!\s*(Left|Right) colou?r\s*\}\}/i.test(JSON.stringify(l)));
    const uses = re => comp.layers.some(l => re.test((l.text || "") + (l.src || "") + (l.show || "")));
    const bugLoop = uses(/\{\{\s*Global!Bug loop\s*\}\}/i);
    // (the tournament logo: the 1:1 one or the wide one, per graphic)
    const tlogos = comp.layers.filter(l => /\{\{\s*Global!Tournament logo(\s+wide)?\s*\}\}/i.test(l.src || ""));
    const tlogo = !tlogos.length ? "" : tlogos.every(l => /Tournament logo\s+wide/i.test(l.src)) ? "wide" : "square";
    const eafc = uses(/\{\{\s*EA FC HUD!/i);   // (the EAFC overlay's player cams: HALF TIME)
    // (the EAFC overlay's one-player-a-side names and cam boxes have their own controls, not the Head Chicklet's picker)
    const spot = uses(/\{\{\s*Spotlight!(?!(Left|Right) solo|Cam |Pitch )/i), camSide = uses(/\{\{\s*Spotlight!Cam /i), h2h = uses(/\{\{\s*Head to head!/i), past = uses(/\{\{\s*Results!/i);
    // (Player stats has its own setting: its picture is the MVP's)
    const picsPage = comp.layers.some(l => /\{\{\s*Stats!MVP (headshot|champion)\}\}/i.test(l.src || "")) ? "player" : "team";
    // (whose numbers: this game's, or an average of saved games; Player Stats and Team Stats each have their own)
    const statsPages = [uses(/\{\{\s*Stats!(?!MVP|Row \d title|Stat \d title|Game|Status|From|Updated)/i) ? "team" : "", mvp ? "player" : ""].filter(Boolean);
    const extras = () => [comp.hud ? hudField(s, comp) : null, caster ? casterField(s) : null, roster ? rosterField(s, opponent, past) : null, desk ? deskField(s) : null, spot ? spotlightField(s) : null, camSide ? camSideField(s) : null, eafc ? eafcField(s) : null, bugLoop ? bugLoopField(s) : null, tlogo ? tlogoField(s, comp, tlogo) : null, h2h ? h2hField(s) : null, statsPages.map(p => statsFromField(s, p)), mvp ? mvpField(s) : null, pics ? picturesField(s, picsPage) : null, teamCol ? teamColourField(s, comp) : null, clock ? clockField(s) : null, timer ? timerField(s) : null, bracket ? sizeField(s) : null, sched ? countField(s) : null, standing ? standingsField(s) : null, textColours ? textColoursField(s) : null].flat().filter(Boolean);
    const sig = JSON.stringify([comp.id, fields.map(f => [f.field, f.type]), App.assetsRev, bracket, sched, standing, clock, timer, roster, mvp, statsPages, caster, pics, picsPage, teamCol, textColours, spot, camSide, h2h, past, bugLoop, desk, tlogo,
      Object.keys(s.data.feeds || {}), (s.data.tables.Global || []).map(r => r[0]),
      comp.hud ? JSON.stringify(s.data.feeds[comp.hud.split("/")[0]] && s.data.feeds[comp.hud.split("/")[0]].unreachable) : "",
      eafc ? JSON.stringify([s.data.tables["EA FC HUD"] || [], (s.data.feeds || {})["EA FC HUD"] || null].map(x => x && x.age !== undefined ? x.from : x)) : ""]);
    if (!force && box.dataset.sig === sig) {
      markSize(box, s);
      // Same fields: only bring in values changed elsewhere (not the one being typed in).
      for (const l of fields) {
        const input = box.querySelector(`[data-field="${CSS.escape(l.field)}"]`);
        const v = pvVals[l.field] ?? "";
        if (input && document.activeElement !== input && input.value !== String(v) && !(l.field in (sendValues[comp.id] || {}))) {
          if (input.type === "color") input.value = v || l.fill || "#000000"; else input.value = v;
        }
        const res = box.querySelector(`[data-resolved="${CSS.escape(l.field)}"]`);
        if (res) updateResolved(res, l, input ? input.value : "");
        const liveTag = box.querySelector(`[data-live="${CSS.escape(l.field)}"]`);
        if (liveTag) liveTag.textContent = onAir && (pvVals[l.field] ?? "") !== (pgVals[l.field] ?? "") ? "≠ ON AIR" : "";
      }
      return;
    }
    box.dataset.sig = sig;
    // Same graphic rebuilt (a take, a new asset...): stay where you were. Another graphic starts at the top.
    const same = box.dataset.comp === comp.id;
    box.dataset.comp = comp.id;
    if (!fields.length) {
      keepScroll(box, () => box.replaceChildren(...(bracket || sched || clock || timer || roster || desk || mvp || caster || pics || textColours || spot || h2h || bugLoop || tlogo || comp.hud ? extras() : [h("div", { class: "empty" }, "This graphic has no fields. In Composer, pick a layer and give it a field name to change it from here.")])), same);
      return;
    }
    keepScroll(box, () => { box.replaceChildren(...fields.map(l => {
      const v = pvVals[l.field];
      let input;
      if (l.type === "text") {
        input = h("textarea", { "data-field": l.field, placeholder: l.text, rows: Math.min(4, Math.max(1, String(v ?? "").split("\n").length)),
          oninput: e => { push(comp.id, l.field, e.target.value); updateResolved(res, l, e.target.value); } });
        input.value = v ?? "";
      } else if (l.type === "rect") {
        input = h("input", { type: "color", "data-field": l.field, value: v || l.fill || "#000000",
          oninput: e => push(comp.id, l.field, e.target.value) });
      } else {
        input = h("select", { "data-field": l.field, onchange: e => push(comp.id, l.field, e.target.value || null) }, assetOptions(l.type, v));
      }
      const res = h("div", { class: "resolved", "data-resolved": l.field });
      updateResolved(res, l, v ?? "");
      // Text or a colour can follow the global configuration (or a game HUD's data).
      const link = l.type === "image" ? null : h("select", { class: "small link", title: "Use the global configuration (or a connected game HUD)",
        onchange: e => {
          if (!e.target.value) return;
          input.value = e.target.value; push(comp.id, l.field, e.target.value); updateResolved(res, l, e.target.value);
          e.target.value = "";
        } }, linkOptions(s, l.type));
      return h("div", { class: "field" },
        h("label", {}, l.field, h("span", { class: "kind" }, l.type), h("span", { class: "live", "data-live": l.field },
          onAir && (pvVals[l.field] ?? "") !== (pgVals[l.field] ?? "") ? "≠ ON AIR" : "")),
        h("div", { class: "row-gap" }, input, link,
          h("button", { class: "ghost small", title: "Back to the design's own", onclick: () => { input.value = ""; push(comp.id, l.field, null); updateResolved(res, l, ""); } }, "↺")),
        res);
    })); box.prepend(...extras()); }, same);
  }
  // A knockout bracket: how many teams (the tournament's, in Global; changes it on air too).
  function sizeField(s) {
    const set = (k, v) => {
      const t = JSON.parse(JSON.stringify(App.state.global.tournament));
      t.top[k] = v;
      api("/api/global", { global: { tournament: t } });
    };
    const el = h("div", { class: "field bracket-size" },
      h("label", {}, "Teams in the bracket", h("span", { class: "kind" }, "tournament")),
      h("select", { "data-k": "size", onchange: e => set("size", +e.target.value) }, ...[8, 16].map(n => h("option", { value: n }, `${n} teams`))),
      h("label", {}, "Format"),
      h("select", { "data-k": "format", onchange: e => set("format", e.target.value) },
        h("option", { value: "single" }, "Single elimination"), h("option", { value: "double" }, "Double elimination")),
      h("div", { class: "resolved" }, "The teams and scores are in the Tournament tab. This changes the bracket on air too."));
    markSize(el, s);
    return el;
  }
  // The Schedule: how many upcoming matches it lists (changes it on air too).
  function countField(s) {
    const set = count => {
      const sc = JSON.parse(JSON.stringify(App.state.global.schedule));
      sc.count = count;
      api("/api/global", { global: { schedule: sc } });
    };
    const el = h("div", { class: "field bracket-size" },
      h("label", {}, "Matches shown", h("span", { class: "kind" }, "schedule")),
      h("select", { "data-k": "count", onchange: e => set(+e.target.value) }, ...[1, 2, 3].map(n => h("option", { value: n }, n === 1 ? "1 match" : `${n} matches`))),
      h("div", { class: "resolved" }, "The matches are in the Upcoming Schedule tab. This changes the graphic on air too."));
    markSize(el, s);
    return el;
  }
  // The Standings: what its boxes show (changes it on air too).
  const STAT_NAMES = { record: "Record (W-L)", wins: "Wins", losses: "Losses", points: "Points", winpct: "Win %", diff: "Map difference (+/-)" };
  function standingsField(s) {
    const set = (k, v) => {
      const st = JSON.parse(JSON.stringify(App.state.global.standings));
      st[k] = v;
      if (st.stat2 === st.stat) st.stat2 = "";
      api("/api/global", { global: { standings: st } });
    };
    const opts = none => [...(none ? [h("option", { value: "" }, "Nothing")] : []), ...Object.entries(STAT_NAMES).map(([k, n]) => h("option", { value: k }, n))];
    const el = h("div", { class: "field bracket-size" },
      h("label", {}, "The box shows", h("span", { class: "kind" }, "standings")),
      h("select", { "data-k": "st-stat", onchange: e => set("stat", e.target.value) }, ...opts(false)),
      h("label", {}, "A second box shows"),
      h("select", { "data-k": "st-stat2", onchange: e => set("stat2", e.target.value) }, ...opts(true)),
      h("div", { class: "resolved" }, "The teams and their results are in the Tournament tab. This changes the graphic on air too."));
    markSize(el, s);
    return el;
  }
  // The player graphics: whose players (the left or right team's roster, from the Teams tab).
  // An Opponent lineup graphic shows the other team from the one picked here.
  // Or any team in the Teams tab ("team:" + its name and game), when it isn't one of Global's.
  function rosterField(s, opponent, past) {
    const el = h("div", { class: "field roster-field", "data-opponent": opponent ? "1" : "", "data-results": past ? "1" : "" },
      h("label", {}, opponent ? "Opponent of" : past ? "Team" : "Players from", h("span", { class: "kind" }, "teams")),
      h("select", { "data-k": "roster", onchange: e => {
        const v = e.target.value, t = teamPicked(v);
        api("/api/global", { global: t ? { roster: "team", roster_team: t } : { roster: v } });
      } }),
      ...(past ? [h("label", {}, "Results", h("span", { class: "kind" }, "global")),
        h("div", { class: "row-gap" },
          h("div", { class: "seg", "data-k": "results-src" },
            h("button", { "data-v": "manual", onclick: () => api("/api/global", { global: { results_src: "manual" } }) }, "Fill in data manually"),
            h("button", { "data-v": "recent", onclick: () => api("/api/global", { global: { results_src: "recent" } }) }, "Recent match data")),
          h("button", { class: "small", title: "For a game that didn't save itself: keeps this match's stats on this PC and downloads them as CSV + JSON", onclick: () => window.saveMatchStats() }, "Save stats and export data")),
        window_("res", ch => api("/api/global", { global: { stats_from: { results: ch } } }))] : []),
      h("div", { class: "resolved", "data-k": "roster-note" }));
    markSize(el, s);
    return el;
  }
  // Team pickers list the home school's teams (St. Clair College) first; the rest keep their order.
  // Only the order shown in the list changes, never the saved team list.
  window.stClairFirst = (list, nameOf = t => t.name) => {
    const home = t => /\b(st\.?|saint)\s*clair\b/i.test(String(nameOf(t) || ""));
    return [...list.filter(home), ...list.filter(t => !home(t))];
  };
  // A team from the Teams tab, as a select's value: "team:" + [name, game].
  const teamValue = t => t && t.name ? "team:" + JSON.stringify([t.name, t.game || ""]) : "";
  const teamPicked = v => { if (!String(v).startsWith("team:")) return null; const [name, game] = JSON.parse(v.slice(5)); return { name, game }; };
  // The Teams tab's teams as [value, label] options (the game after the name when it has one), St. Clair teams first.
  const teamOptions = s => window.stClairFirst((s.data.tables.Teams || []).slice(1).filter(r => r[0]), r => r[0])
    .map(r => [teamValue({ name: r[0], game: r[4] }), `${r[0]}${r[4] ? ` (${r[4]})` : ""}`]);
  // Options, some in groups: [value, label] or [group label, [[value, label]...]]; rebuilt only when they change.
  function fillGroups(sel, groups, value) {
    const sig = JSON.stringify(groups);
    if (sel.dataset.sig !== sig) {
      sel.dataset.sig = sig;
      sel.replaceChildren(...groups.map(g => Array.isArray(g[1])
        ? h("optgroup", { label: g[0] }, ...g[1].map(([v, t]) => h("option", { value: v }, t)))
        : h("option", { value: g[0] }, g[1])));
    }
    if (document.activeElement !== sel) sel.value = value;
  }
  // The CEN Desk Front TV board: its two teams and its game, Global's unless
  // one from the Teams tab (or another game) is picked here.
  const DESK_GAMES = [["valorant", "VALORANT"], ["lol", "League of Legends"], ["cod", "Call of Duty"], ["rl", "Rocket League"],
    ["overwatch", "Overwatch"], ["smash", "Super Smash Bros. Ultimate"], ["r6", "Rainbow Six Siege"]];
  function deskField(s) {
    const set = change => api("/api/global", { global: { desk: change } });
    const team = side => h("label", { class: "swatch" }, side === "left" ? "Team Left" : "Team Right",
      h("select", { "data-k": "desk-" + side, onchange: e => set({ [side]: teamPicked(e.target.value) || { name: "", game: "" } }) }));
    const el = h("div", { class: "field caster-field desk-field" },
      h("label", {}, "Teams and game", h("span", { class: "kind" }, "board")),
      h("div", { class: "row-gap" }, team("left"), team("right"),
        h("label", { class: "swatch" }, "Game", h("select", { "data-k": "desk-game", onchange: e => set({ game: e.target.value }) }))),
      h("div", { class: "resolved", "data-k": "desk-note" }));
    markSize(el, s);
    return el;
  }
  // The caster lower third: how many boxes, and its colours (Global's, so
  // they change on air too).
  function casterField(s) {
    const set = change => api("/api/global", { global: { caster: change } });
    const el = h("div", { class: "field caster-field" },
      h("label", {}, "Caster boxes", h("span", { class: "kind" }, "global")),
      h("div", { class: "row-gap" },
        h("select", { "data-k": "caster-count", onchange: e => set({ count: +e.target.value }) },
          ...[1, 2, 3, 4].map(n => h("option", { value: n }, n === 1 ? "1 box" : `${n} boxes`))),
        h("label", { class: "swatch" }, "Primary colour",
          h("input", { type: "color", "data-k": "caster-primary", title: "The box", onchange: e => set({ primary: e.target.value }) })),
        h("label", { class: "swatch" }, "Secondary colour",
          h("input", { type: "color", "data-k": "caster-secondary", title: "The box's edge and its shadow", onchange: e => set({ secondary: e.target.value }) })),
        h("label", { class: "swatch" }, "Font colour",
          h("input", { type: "color", "data-k": "caster-text", title: "The name and handle", onchange: e => set({ text: e.target.value }) }))),
      h("div", { class: "resolved" }, "Primary is the box; secondary is the box's edge and its shadow; font is the name and handle. Each box's name and handle are below."));
    markSize(el, s);
    return el;
  }
  // The graphics' text colours (Global's, so every graphic's text set to them
  // changes, on air too).
  function textColoursField(s) {
    // (sent at most every 0.1 s while a colour is dragged)
    let wait = null, next = {};
    const set = change => {
      Object.assign(next, change);
      if (!wait) wait = setTimeout(() => { api("/api/global", { global: { text: next } }); next = {}; wait = null; }, 100);
    };
    const el = h("div", { class: "field caster-field text-colours" },
      h("label", {}, "Text colours", h("span", { class: "kind" }, "global")),
      h("div", { class: "row-gap" },
        h("label", { class: "swatch" }, "Primary colour",
          h("input", { type: "color", "data-k": "text-primary", title: "Most of the text: names, scores, titles", oninput: e => set({ primary: e.target.value }) })),
        h("label", { class: "swatch" }, "Secondary colour",
          h("input", { type: "color", "data-k": "text-secondary", title: "The lines picked out: the stage, LOCAL TIME...", oninput: e => set({ secondary: e.target.value }) })),
        h("button", { class: "ghost small", title: "White and gold, as the graphics were made", onclick: () => set({ primary: "#ffffff", secondary: "#ffc52a" }) }, "Reset")),
      h("div", { class: "resolved" }, "Every graphic's text follows these: primary is most of it, secondary the lines picked out in gold (a gold secondary takes Global's primary colour, like the bars and lines). In Composer, a text layer can follow either."));
    markSize(el, s);
    return el;
  }
  // A game HUD's own page (VALORANT's agent select...), shown live from the HUD.
  function hudField(s, comp) {
    const hud = comp.hud.split("/")[0], feed = (s.data.feeds || {})[hud];
    const note = !feed ? `Shows when the ${hud} is connected (its GFX Engine page).`
      : feed.unreachable ? `The ${hud} is on another PC: tick "Let other PCs on the network read the HUD" in it, so this can show here.`
      : `Live from the ${hud} (${feed.from}). Take it like any other graphic.`;
    return h("div", { class: "field" }, h("label", {}, "Game HUD", h("span", { class: "kind" }, hud)),
      h("div", { class: "resolved" }, note));
  }
  // The tournament logo this graphic shows: the 1:1 one, or the wide (dynamic)
  // one for a wide spot. Saved in the graphic, so it keeps it.
  function tlogoField(s, comp, kind) {
    const g = s.global || {};
    const both = g.tournament_logo && g.tournament_logo_wide;
    const note = !g.tournament_logo && !g.tournament_logo_wide ? "No tournament logo yet: add one in Global (or on the Tournament page)."
      : both ? "1:1 for square spots; Wide for logos with text beside them. Fitted inside the box, never stretched."
      : `Only the ${g.tournament_logo ? "1:1" : "wide"} logo is set, so both show it. Add the other in Global.`;
    const sel = h("select", { "data-k": "tlogo", onchange: async e => {
      const r = await api("/api/comp/tlogo", { id: comp.id, kind: e.target.value });
      if (r && r.comp) { const i = App.state.project.compositions.findIndex(c => c.id === comp.id); if (i >= 0) App.state.project.compositions[i] = r.comp; }
      toast(e.target.value === "wide" ? "Shows the wide tournament logo" : "Shows the 1:1 tournament logo");
    } }, h("option", { value: "square" }, "1:1 (square)"), h("option", { value: "wide" }, "Wide (dynamic)"));
    sel.value = kind;
    const el = h("div", { class: "field tlogo-field" },
      h("label", {}, "Tournament logo", h("span", { class: "kind" }, "global")), sel, h("div", { class: "resolved" }, note));
    markSize(el, s);
    return el;
  }
  // The stats pages: each team's players shown with their headshot or their
  // champion / agent. Team stats and Player stats each have their own (in
  // Global, so it changes on air too).
  function picturesField(s, page) {
    const set = (side, v) => api("/api/global", { global: { pictures: { [page]: { [side]: v } } } });
    const pick = side => h("label", { class: "swatch" }, side === "left" ? "Left team" : "Right team",
      h("select", { "data-k": "pic-" + side, onchange: e => set(side, e.target.value) },
        h("option", { value: "headshot" }, "Headshots"), h("option", { value: "champion" }, "Champions / agents / heroes")));
    const el = h("div", { class: "field caster-field", "data-page": page },
      h("label", {}, "Player pictures", h("span", { class: "kind" }, page === "player" ? "player stats" : "team stats")),
      h("div", { class: "row-gap" }, pick("left"), pick("right")),
      h("div", { class: "resolved" }, "Headshots come from the Teams tab; champions (League), agents (VALORANT) and heroes (Overwatch) from the game. Only " + (page === "player" ? "Player stats" : "Team stats") + " follows this."));
    markSize(el, s);
    return el;
  }
  // A graphic with the teams' colours in it: each team's Colour (primary) or
  // its Secondary colour (both from the Teams tab), for this graphic only.
  function teamColourField(s, comp) {
    const set = (side, v) => api("/api/global", { global: { team_colours: { [comp.id]: { [side]: v } } } });
    const pick = side => h("label", { class: "swatch" }, h("span", { class: "tcol-dot", "data-k": "tcol-dot-" + side }),
      h("span", { "data-k": "tcol-name-" + side }, side === "left" ? "Left team" : "Right team"),
      h("select", { "data-k": "tcol-" + side, onchange: e => set(side, e.target.value) },
        h("option", { value: "primary" }, "Primary colour"), h("option", { value: "secondary" }, "Secondary colour")));
    const el = h("div", { class: "field caster-field team-colour-field", "data-comp": comp.id },
      h("label", {}, "Team colours", h("span", { class: "kind" }, "this graphic")),
      h("div", { class: "row-gap" }, pick("left"), pick("right")),
      h("div", { class: "resolved" }, "Each team's Colour or Secondary colour from the Teams tab (no secondary colour: the Colour). Only this graphic follows this."));
    markSize(el, s);
    return el;
  }
  // Which saved games a graphic uses: the last 1-10 maps or series, against
  // anyone or only this match's opponent. `set` gets what was changed.
  function window_(k, set, counts) {
    const seg = (name, opts) => h("div", { class: "seg", "data-k": `${k}-${name}` },
      ...opts.map(([v, t]) => h("button", { "data-v": v, onclick: () => set({ [name]: v }) }, t)));
    return h("div", { class: "row-gap stats-window", "data-k": `${k}-window` },
      h("span", { class: "muted small", "data-k": `${k}-last` }, "Last"),
      h("select", { "data-k": `${k}-count`, title: "How many: fewer saved than this, and it uses the ones there are", onchange: e => set({ count: +e.target.value }) },
        ...(counts || [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(n => [n, n])).map(([v, t]) => h("option", { value: v }, t))),
      seg("unit", [["maps", "Maps"], ["series", "Series"]]),
      h("span", { class: "muted small" }, "against"),
      seg("opp", [["any", "Any team"], ["this", "This opponent"]]));
  }
  // (games without maps call them games)
  const mapsWord = s => /league|rocket|smash|ea sports/i.test(`${(s.global.left || {}).game || ""}`) ? "Games" : "Maps";
  function markWindow(el, s, k, w, shown) {
    const box = el.querySelector(`[data-k=${k}-window]`);
    if (!box) return;
    box.hidden = !shown;
    const sel = box.querySelector(`[data-k=${k}-count]`);
    if (sel && document.activeElement !== sel) sel.value = String(w.count);
    for (const name of ["unit", "opp"])
      for (const b of box.querySelectorAll(`[data-k=${k}-${name}] button`)) b.classList.toggle("on", b.dataset.v === w[name]);
    box.querySelector("[data-v=maps]").textContent = mapsWord(s);
  }
  // Team Stats and Player Stats: this game's numbers, or the averages of saved games.
  function statsFromField(s, page) {
    const set = ch => api("/api/global", { global: { stats_from: { [page]: ch } } });
    const el = h("div", { class: "field stats-from-field", "data-stats-page": page },
      h("label", {}, page === "player" ? "Player's stats from" : "Teams' stats from", h("span", { class: "kind" }, page === "player" ? "individual stats" : "team stats")),
      h("div", { class: "seg", "data-k": `sf-${page}-src` },
        h("button", { "data-v": "game", onclick: () => set({ src: "game" }) }, "This game"),
        h("button", { "data-v": "recent", onclick: () => set({ src: "recent" }) }, "Average of saved games")),
      window_(`sf-${page}`, set),
      h("div", { class: "resolved", "data-k": `sf-${page}-note` }));
    markSize(el, s);
    return el;
  }
  // The Player stats page: the top player in the game (most of stat 1), or one picked.
  function mvpField(s) {
    const el = h("div", { class: "field mvp-field" },
      h("label", {}, "Player", h("span", { class: "kind" }, "game")),
      h("select", { "data-k": "mvp", onchange: e => api("/api/global", { global: { player_stats: e.target.value } }) }),
      h("div", { class: "resolved", "data-k": "mvp-note" }));
    markSize(el, s);
    return el;
  }
  // The Head Chicklet's player: anyone on either team in Global (their roster in the Teams tab).
  function spotlightField(s) {
    const el = h("div", { class: "field spotlight-field" },
      h("label", {}, "Player", h("span", { class: "kind" }, "teams")),
      h("select", { "data-k": "spotlight", onchange: e => api("/api/global", { global: { spotlight: e.target.value } }) }),
      h("div", { class: "resolved", "data-k": "spotlight-note" }));
    markSize(el, s);
    return el;
  }
  // The EAFC overlay's camera border: the left or the right player's name.
  function camSideField(s) {
    const el = h("div", { class: "field cam-side-field" },
      h("label", {}, "Camera player", h("span", { class: "kind" }, "global")),
      h("select", { "data-k": "cam-side", onchange: e => {
        const o = e.target.selectedOptions[0];
        api("/api/global", { global: { cam_player: o.dataset.name || "", cam_side: o.dataset.side || "left" } });
      } }),
      h("div", { class: "resolved", "data-k": "cam-side-note" }));
    markSize(el, s);
    return el;
  }
  // The EAFC overlay's player cams (the EA FC HUD): HALF TIME swaps the two
  // cam boxes and the names under them (the score bug stays), straight on the HUD.
  function eafcField(s) {
    const feed = (s.data.feeds || {})["EA FC HUD"];
    const f = Object.fromEntries(((s.data.tables || {})["EA FC HUD"] || []).slice(1));
    const half = !!f.half && f.half !== "0";
    const end = box => {
      const team = f[`cam_${box}_team`] || (box === "left" ? "Left team" : "Right team");
      return `${team}: ${f[`cam_${box}_has`] ? "cam on" : "no cam (box hidden)"}`;
    };
    const hudBase = () => {
      const host = /^(127\.|localhost$|::1$)/.test(feed.from) ? location.hostname : feed.from;
      return `http://${host}:8789`;
    };
    const press = async () => {
      try {
        const r = await fetch(hudBase() + "/api/half", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ on: !half }) });
        const d = await r.json();
        if (d.error) throw new Error(d.error);
      } catch (e) { alert("Couldn't reach the EA FC HUD: " + e.message); }
    };
    const el = h("div", { class: "field eafc-field" },
      h("label", {}, "Player cams", h("span", { class: "kind" }, "EA FC HUD")),
      feed ? h("div", { class: "row-gap" },
        h("button", { class: half ? "primary" : "", "data-k": "eafc-half", onclick: press,
          title: "The teams have changed ends: the cams and the names under them swap sides (press again to swap back). The score bug stays." },
          half ? "HALF TIME ✓" : "HALF TIME"),
        h("span", { class: "muted small" }, half ? "2nd half" : "1st half")) : null,
      h("div", { class: "resolved" }, !feed ? "Shows the players' cams once the EA FC HUD is on and connected to this engine (Games > EA SPORTS FC)."
        : `Left box: ${end("left")}. Right box: ${end("right")}.`));
    markSize(el, s);
    return el;
  }
  // The Back in bug's background: the live background loop, or the design's own picture (Global's).
  const zoomSave = debounce(v => api("/api/global", { global: { bug_loop_zoom: v } }), 120);
  function bugLoopField(s) {
    const el = h("div", { class: "field bug-loop-field" },
      h("label", {}, "Background", h("span", { class: "kind" }, "global")),
      h("div", { class: "seg", "data-k": "bug-loop" },
        h("button", { "data-v": "1", onclick: () => api("/api/global", { global: { bug_loop: true } }) }, "BG loop"),
        h("button", { "data-v": "", onclick: () => api("/api/global", { global: { bug_loop: false } }) }, "Design's picture")),
      h("div", { class: "row-gap bug-zoom" }, h("span", { class: "muted small" }, "Zoom"),
        h("input", { type: "range", min: 100, max: 400, step: 5, "data-k": "bug-zoom", value: s.global.bug_loop_zoom || 100,
          oninput: e => { el.querySelector("[data-k=bug-zoom-v]").textContent = e.target.value + "%"; zoomSave(+e.target.value); } }),
        h("span", { class: "small", "data-k": "bug-zoom-v" }, (s.global.bug_loop_zoom || 100) + "%"),
        h("button", { class: "ghost small", title: "Back to 100%", onclick: () => { zoomSave(100); } }, "Reset")),
      h("div", { class: "resolved" }, "Behind VS and the tabs. Zoom makes the loop bigger. The boxes behind the logos take each team's colour from Global."));
    markSize(el, s);
    return el;
  }
  // The Head to Head board's two players: each team's top player by the game's stats, or one picked.
  // Their numbers: "Recent match data" (this game, or the last N saved matches) or "Fill in data manually".
  function h2hField(s) {
    const set = (side, v) => api("/api/global", { global: { h2h: { [side]: v } } });
    const manual = () => JSON.parse(JSON.stringify((App.state.global.h2h || {}).manual || { titles: ["", "", "", ""], left: ["", "", "", ""], right: ["", "", "", ""] }));
    const saveManual = debounce(m => set("manual", m), 350);
    const cell = (k, i, ph) => h("input", { "data-k": `h2h-m-${k}-${i}`, placeholder: ph, oninput: e => {
      const m = manual(); m[k][i] = e.target.value; App.state.global.h2h.manual = m; saveManual(m); } });
    const el = h("div", { class: "field h2h-field" },
      h("label", {}, "Players", h("span", { class: "kind" }, "teams")),
      h("div", { class: "row-gap" },
        h("select", { "data-k": "h2h-left", onchange: e => set("left", e.target.value) }),
        h("span", { class: "muted small" }, "vs"),
        h("select", { "data-k": "h2h-right", onchange: e => set("right", e.target.value) })),
      h("label", {}, "Data", h("span", { class: "kind" }, "global")),
      h("div", { class: "seg", "data-k": "h2h-mode" },
        h("button", { "data-v": "manual", onclick: () => set("mode", "manual") }, "Fill in data manually"),
        h("button", { "data-v": "recent", onclick: () => set("mode", "recent") }, "Recent match data")),
      h("div", { "data-k": "h2h-recent" },
        h("div", { class: "seg", "data-k": "h2h-src" },
          h("button", { "data-v": "game", onclick: () => set("count", 0) }, "This game"),
          h("button", { "data-v": "recent", onclick: () => { if (!+((App.state.global.h2h || {}).count)) set("count", 5); } }, "Average of saved games")),
        window_("h2h", ch => api("/api/global", { global: { h2h: ch } }), [...[1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(n => [n, n]), [15, 15], [20, 20], [30, 30], [-1, "All"]])),
      h("div", { class: "h2h-manual", "data-k": "h2h-manual" },
        h("span", { class: "muted small" }, "Title"), h("span", { class: "muted small", "data-k": "h2h-m-lname" }, "Left"), h("span", { class: "muted small", "data-k": "h2h-m-rname" }, "Right"),
        ...[0, 1, 2, 3].flatMap(i => [cell("titles", i, ""), cell("left", i, "0"), cell("right", i, "0")])),
      h("div", { class: "resolved", "data-k": "h2h-note" }));
    markSize(el, s);
    return el;
  }
  // The clock: the time of day, or a countdown for Starting Soon or Be Right Back
  // (Global's, so every clock changes, on air too).
  function clockField(s) {
    const set = change => api("/api/global", { global: { clock: Object.assign({}, App.state.global.clock, change) } });
    const el = h("div", { class: "field clock-field" },
      h("label", {}, "Clock", h("span", { class: "kind" }, "global")),
      h("div", { class: "row-gap" },
        h("select", { "data-k": "clock-mode", onchange: e => set({ mode: e.target.value }) },
          h("option", { value: "time" }, "Current time"), h("option", { value: "soon" }, "Starting Soon"), h("option", { value: "brb" }, "Be Right Back")),
        h("input", { type: "time", "data-k": "clock-until", title: "Counts down to this time", onchange: e => set({ until: e.target.value }) })),
      h("div", { class: "resolved", "data-k": "clock-note" }));
    markSize(el, s);
    return el;
  }
  // The timer ({{timer}}): Global's, so it runs on Preview and Program alike.
  function timerField(s) {
    const act = body => api("/api/timer", body);
    const el = h("div", { class: "field timer-field" },
      h("label", {}, "Timer", h("span", { class: "kind" }, "global")),
      h("div", { class: "row-gap" },
        h("span", { class: "timer-now", "data-k": "timer-now" }, GFX.timerText()),
        h("button", { "data-k": "timer-go", onclick: () => act({ action: "toggle" }) }, "Start"),
        h("button", { class: "ghost", onclick: () => act({ action: "reset" }) }, "Reset")),
      h("div", { class: "row-gap" },
        h("input", { type: "text", "data-k": "timer-from", placeholder: "0:00", title: "Starts from this time (m:ss)",
          onchange: e => act({ action: "set", secs: e.target.value }) }),
        h("select", { "data-k": "timer-down", onchange: e => act({ action: "set", down: e.target.value === "down" }) },
          h("option", { value: "up" }, "Counts up"), h("option", { value: "down" }, "Counts down"))),
      h("div", { class: "resolved" }, "Type the time it starts from (m:ss). Reset goes back to it. It runs on air too."));
    markSize(el, s);
    return el;
  }
  const mss = secs => { const t = Math.round(secs); return `${Math.floor(t / 60)}:${String(t % 60).padStart(2, "0")}`; };
  setInterval(() => document.querySelectorAll(".timer-field").forEach(el => {
    const tm = App.state.global.timer || {};
    // (a countdown that reached 0 has stopped)
    const running = !!tm.started && !(tm.down && GFX.timerSecs() <= 0);
    const go = el.querySelector("[data-k=timer-go]");
    el.querySelector("[data-k=timer-now]").textContent = GFX.timerText();
    go.textContent = running ? "Pause" : "Start";
    go.classList.toggle("on", running);
  }), 250);
  function markSize(el, s) {
    const ro = el.querySelector("[data-k=roster]");
    if (ro) {
      const label = side => { const t = s.global[side]; return `${side === "left" ? "Left" : "Right"} team: ${t.name || "(none)"}${t.game ? ` (${t.game})` : ""}`; };
      const picked = s.global.roster === "team" ? teamValue(s.global.roster_team) : "";
      const teams = teamOptions(s);
      if (picked && !teams.some(o => o[0] === picked)) teams.push([picked, `${s.global.roster_team.name} (not in the Teams tab)`]);
      fillGroups(ro, [["Global", [["left", label("left")], ["right", label("right")]]], ...(teams.length ? [["Teams tab", teams]] : [])],
        picked || s.global.roster || "left");
      const opp = !!ro.closest(".roster-field").dataset.opponent;
      const rows = Object.fromEntries((s.data.tables[opp ? "Opponent" : "Roster"] || []).slice(1));
      el.querySelector("[data-k=roster-note]").textContent = (opp ? `Shows the ${rows.Side === "left" ? "left" : "right"} team${rows.Team ? ` (${rows.Team})` : ""}. ` : "") + (rows.Team
        ? `${rows.Players} player${rows.Players === "1" ? "" : "s"} on ${rows.Team}'s roster in the Teams tab.`
        : "That team isn't in the Teams tab, so the names come from the game's stats.");
    }
    if (ro && s.global.roster === "team" && !ro.closest(".roster-field").dataset.opponent)
      el.querySelector("[data-k=roster-note]").textContent += " Picked from the Teams tab (not Global's teams): pick a Global team to follow Global again.";
    const dk = s.global.desk || { left: {}, right: {}, game: "" };
    for (const side of ["left", "right"]) {
      const sel = el.querySelector(`[data-k=desk-${side}]`);
      if (!sel) continue;
      const g = s.global[side] || {}, picked = teamValue(dk[side]);
      const teams = teamOptions(s);
      if (picked && !teams.some(o => o[0] === picked)) teams.push([picked, `${dk[side].name} (not in the Teams tab)`]);
      fillGroups(sel, [["", `Global (${g.name || "none"})`], ...(teams.length ? [["Teams tab", teams]] : [])], picked);
    }
    const dg = el.querySelector("[data-k=desk-game]");
    if (dg) {
      const gl = Object.fromEntries((s.data.tables.Global || []).slice(1))["Game logo"] || "";
      const now = (DESK_GAMES.find(([k]) => gl.includes(`games/${k === "rl" ? "rocketleague" : k}.`)) || [])[1];
      fillGroups(dg, [["", `Global${now ? ` (${now})` : gl ? " (its own logo)" : " (none)"}`], ["Games", DESK_GAMES]], dk.game || "");
      el.querySelector("[data-k=desk-note]").textContent = "Global follows the Global page (its teams, and its game logo, else the game being played). " +
        "A team from the Teams tab shows its name, colour and logo here only; another team than Global's starts at 0.";
    }
    if (ro && ro.closest(".roster-field").dataset.results) {
      const res = Object.fromEntries((s.data.tables.Results || []).slice(1));
      const recent = s.global.results_src === "recent";
      markWindow(el, s, "res", ((s.global.stats_from || {}).results) || { count: 5, unit: "series", opp: "any" }, recent);
      for (const b of el.querySelectorAll("[data-k=results-src] button")) b.classList.toggle("on", b.dataset.v === (recent ? "recent" : "manual"));
      el.querySelector("[data-k=roster-note]").textContent += recent
        ? ` ${res.Count || 0} result${res.Count === "1" ? "" : "s"} of ${res.Team || "this team"}'s saved games (the latest 4 show, newest first). Each game saves itself when it ends.`
        : ` ${res.Count || 0} past result${res.Count === "1" ? "" : "s"} for ${res.Team || "this team"} typed in on the Tournament page (the latest 4 show).`;
    }
    const camSel = el.querySelector("[data-k=cam-side]");
    if (camSel) {
      // Both players by name: the pick stays with that player when the sides swap.
      const t = Object.fromEntries((s.data.tables.Spotlight || []).slice(1));
      const names = { left: t["Left solo"] || "", right: t["Right solo"] || "" };
      const opts = ["left", "right"].map(side => [side, names[side] || `${side === "left" ? "Left" : "Right"} player`, names[side]]);
      const sig = JSON.stringify(opts);
      if (camSel.dataset.sig !== sig) {
        camSel.dataset.sig = sig;
        camSel.replaceChildren(...opts.map(([side, label, name]) => h("option", { value: side, "data-side": side, "data-name": name }, `${label} (${side})`)));
      }
      if (document.activeElement !== camSel) camSel.value = t["Cam side"] === "right" ? "right" : "left";
    }
    const camNote = el.querySelector("[data-k=cam-side-note]");
    if (camNote) {
      const t = Object.fromEntries((s.data.tables.Spotlight || []).slice(1));
      camNote.textContent = t["Cam name"] ? `Shows ${t["Cam name"]}, and stays with them when the sides swap. Names are player 1 of each team's roster in the Teams tab (else the team's name in Global).`
        : "Names are player 1 of each team's roster in the Teams tab (else the team's name in Global).";
    }
    for (const b of el.querySelectorAll("[data-k=bug-loop] button"))
      b.classList.toggle("on", (s.global.bug_loop !== false ? "1" : "") === b.dataset.v);
    const bz = el.querySelector("[data-k=bug-zoom]");
    if (bz && document.activeElement !== bz) { bz.value = s.global.bug_loop_zoom || 100; el.querySelector("[data-k=bug-zoom-v]").textContent = bz.value + "%"; }
    const sp = Object.fromEntries((s.data.tables.Spotlight || []).slice(1));
    const players = side => { const S = side === "left" ? "Left" : "Right", out = [];
      for (let n = 1; n <= 10 && (`${S} player ${n}` in sp); n++) out.push([n, sp[`${S} player ${n}`]]);
      return out; };
    const teamName = side => (s.global[side] || {}).short || (s.global[side] || {}).name || (side === "left" ? "Left" : "Right");
    const fill = (sel, opts, value) => {
      const sig = JSON.stringify(opts);
      if (sel.dataset.sig !== sig) { sel.dataset.sig = sig; sel.replaceChildren(...opts.map(([v, t]) => h("option", { value: v }, t))); }
      if (document.activeElement !== sel) sel.value = opts.some(o => o[0] === value) ? value : opts[0][0];
    };
    const spot = el.querySelector("[data-k=spotlight]");
    if (spot) {
      const opts = [];
      for (const side of ["left", "right"]) for (const [n, name] of players(side)) opts.push([`${side} ${n}`, `${teamName(side)}: ${name || `Player ${n} (empty)`}`]);
      if (!opts.length) opts.push(["left 1", "(no players: add the teams' rosters in the Teams tab)"]);
      fill(spot, opts, s.global.spotlight || "left 1");
      el.querySelector("[data-k=spotlight-note]").textContent = sp.Name
        ? `Shows ${sp.Name}${sp.Headshot ? "" : " (no headshot in the Teams tab: their team's logo instead)"}, with "${sp.Line}" under the name.`
        : "Pick a player. Names and headshots come from the teams' rosters in the Teams tab.";
    }
    const hh = Object.fromEntries((s.data.tables["Head to head"] || []).slice(1));
    for (const side of ["left", "right"]) {
      const sel = el.querySelector(`[data-k=h2h-${side}]`);
      if (!sel) continue;
      const S = side === "left" ? "Left" : "Right";
      const pick = ((s.global.h2h || {})[side]) || "auto";
      const opts = [["auto", `${teamName(side)}: top player${pick === "auto" && hh[`${S} name`] ? ` (${hh[`${S} name`]})` : ""}`]];
      for (const [n, name] of players(side)) if (name) opts.push([String(n), `${teamName(side)}: ${name}`]);
      fill(sel, opts, pick);
    }
    if (el.querySelector("[data-k=h2h-note]")) {
      const hg = s.global.h2h || {}, mode = hg.mode === "manual" ? "manual" : "recent", count = +hg.count || 0;
      const saved = (s.data.matches || {}).count || 0;
      for (const b of el.querySelectorAll("[data-k=h2h-mode] button")) b.classList.toggle("on", b.dataset.v === mode);
      el.querySelector("[data-k=h2h-recent]").hidden = mode !== "recent";
      el.querySelector("[data-k=h2h-manual]").hidden = mode !== "manual";
      for (const b of el.querySelectorAll("[data-k=h2h-src] button")) b.classList.toggle("on", b.dataset.v === (count ? "recent" : "game"));
      const cs = el.querySelector("[data-k=h2h-count]");
      if (count && ![...cs.options].some(o => +o.value === count)) cs.append(h("option", { value: count }, count));   // (a number typed in before)
      markWindow(el, s, "h2h", { count, unit: hg.unit || "series", opp: hg.opp || "any" }, count !== 0);
      const m = hg.manual || {};
      for (const k of ["titles", "left", "right"]) for (let i = 0; i < 4; i++) {
        const inp = el.querySelector(`[data-k=h2h-m-${k}-${i}]`);
        if (inp && document.activeElement !== inp) inp.value = ((m[k] || [])[i]) || "";
        if (k === "titles" && inp) inp.placeholder = hh[`Row ${i + 1} title`] || "";
      }
      el.querySelector("[data-k=h2h-m-lname]").textContent = hh["Left name"] || teamName("left");
      el.querySelector("[data-k=h2h-m-rname]").textContent = hh["Right name"] || teamName("right");
      const titles = [1, 2, 3, 4].map(i => hh[`Row ${i} title`]).filter(Boolean).join(", ");
      const rec = hh.Meetings && hh.Meetings !== "0" ? ` Saved meetings: ${hh["Left series wins"]}-${hh["Right series wins"]}.` : "";
      el.querySelector("[data-k=h2h-note]").textContent = mode === "manual"
        ? "Type each player's four numbers (and a title to change a row's). Empty boxes show 0."
        : count !== 0
          ? (saved ? `Each player's ${titles}, averaged per ${mapsWord(s).slice(0, -1).toLowerCase()}: ${hh.Source || ""} (${hh["Left name"] || "left"} played ${hh["Left games"] || 0}, ${hh["Right name"] || "right"} ${hh["Right games"] || 0}).${rec}`
                   : "No saved games on this PC yet: each game saves itself when it ends.")
          : hh.Status
            ? `Their ${titles} from the game's stats. The top player is the one with the most ${hh["Row 4 title"] || "ACS"}.${rec}`
            : `No game's stats yet: connect a game HUD (${titles} show as 0 until then).`;
    }
    const cs = s.global.caster || { count: 1, primary: "#c2bdff", secondary: "#001a1a" };
    for (const [k, v] of [["caster-count", String(cs.count)], ["caster-primary", cs.primary], ["caster-secondary", cs.secondary],
                          ["caster-text", cs.text || cs.secondary],
                          ["text-primary", (s.global.text || {}).primary || "#ffffff"], ["text-secondary", (s.global.text || {}).secondary || "#ffc52a"]]) {
      const inp = el.querySelector(`[data-k=${k}]`);
      if (inp && document.activeElement !== inp) inp.value = v;
    }
    const tcf = el.matches && el.matches(".team-colour-field") ? el : el.querySelector(".team-colour-field");
    if (tcf) {
      const picked = (s.global.team_colours || {})[tcf.dataset.comp] || {};
      const G = Object.fromEntries((s.data.tables.Global || []).slice(1));
      for (const side of ["left", "right"]) {
        const sel = tcf.querySelector(`[data-k=tcol-${side}]`), S = side === "left" ? "Left" : "Right";
        if (sel && document.activeElement !== sel) sel.value = picked[side] === "secondary" ? "secondary" : "primary";
        const nm = tcf.querySelector(`[data-k=tcol-name-${side}]`);
        if (nm) nm.textContent = (s.global[side] || {}).name || `${S} team`;
        const dot = tcf.querySelector(`[data-k=tcol-dot-${side}]`);
        if (dot && sel) dot.style.background = (sel.value === "secondary" ? G[S + " secondary color"] : G[S + " color"]) || "transparent";
      }
    }
    for (const side of ["left", "right"]) {
      const sel = el.querySelector(`[data-k=pic-${side}]`);
      const page = (el.querySelector("[data-page]") || el).dataset.page || "team";
      if (sel && document.activeElement !== sel) sel.value = (((s.global.pictures || {})[page] || {})[side]) || "headshot";
    }
    for (const page of ["team", "player"]) {
      const note = el.querySelector(`[data-k=sf-${page}-note]`);
      if (!note) continue;
      const w = ((s.global.stats_from || {})[page]) || { src: "game", unit: "maps", count: 5, opp: "any" }, recent = w.src === "recent";
      for (const b of el.querySelectorAll(`[data-k=sf-${page}-src] button`)) b.classList.toggle("on", b.dataset.v === w.src);
      markWindow(el, s, `sf-${page}`, w, recent);
      const st = Object.fromEntries((s.data.tables.Stats || []).slice(1));
      const label = st[page === "player" ? "Player stats from" : "Team stats from"] || "";
      const each = `averages per ${mapsWord(s).slice(0, -1).toLowerCase()}`;
      note.textContent = !recent ? "The game being played, and its final numbers until the next one starts."
        : label === "NO SAVED GAMES" ? `No saved games ${w.opp === "this" ? "between these two teams" : "of these teams"} in this game yet.`
        : page === "player" ? `${label}: ${st["MVP name"] || st.MVP || "nobody"} played ${st["MVP games"] || 0}. The numbers are ${each}.`
        : `${label}: ${st["Left name"] || "left"} has ${st["Left games"] || 0}, ${st["Right name"] || "right"} has ${st["Right games"] || 0}. The numbers are ${each}.`;
    }
    const mv = el.querySelector("[data-k=mvp]");
    if (mv) {
      const st = Object.fromEntries((s.data.tables.Stats || []).slice(1));
      const t1 = st["Stat 1 title"] || "KILLS", title = t1.length <= 3 || t1.includes("/") ? t1 : t1.toLowerCase();   // (ACS, K/D/A stay as they are)
      const opts = [["auto", `Top player (most ${title})`]];
      for (const side of ["Left", "Right"]) {
        for (let n = 1; n <= 10 && (`${side} player ${n}` in st); n++) {
          // (the players of the games its own numbers come from)
          const name = st[`MVP choice ${side.toLowerCase()} ${n}`], same = st["Team stats from"] === st["Player stats from"];
          if (name) opts.push([`${side.toLowerCase()} ${n}`, `${name} (${st[`${side} name`] || side})${same ? `: ${st[`${side} player ${n} stat 1`] || 0} ${title}` : ""}`]);
        }
      }
      const pick = s.global.player_stats || "auto";
      if (!opts.some(o => o[0] === pick)) opts.push([pick, "(the player picked, not in this game)"]);
      const sig = JSON.stringify(opts);
      if (mv.dataset.sig !== sig) { mv.dataset.sig = sig; mv.replaceChildren(...opts.map(([v, t]) => h("option", { value: v }, t))); }
      if (document.activeElement !== mv) mv.value = pick;
      el.querySelector("[data-k=mvp-note]").textContent = !st.Status
        ? "No game's stats yet: connect a game HUD. The top player is picked automatically, or pick one here."
        : `Showing ${st["MVP name"] || st.MVP || "nobody"}${st["MVP headshot"] ? "" : " (no headshot in the Teams tab)"}. Their name, flag and headshot come from their team's roster in the Teams tab.`;
    }
    const c = s.global.clock || { mode: "time", until: "" };
    const mode = el.querySelector("[data-k=clock-mode]"), until = el.querySelector("[data-k=clock-until]");
    if (mode && document.activeElement !== mode) mode.value = c.mode;
    if (until) {
      until.hidden = c.mode === "time";
      if (document.activeElement !== until) until.value = c.until || "";
      el.querySelector("[data-k=clock-note]").textContent = c.mode === "time" ? `Shows the time of day, with LOCAL TIME under it.`
        : `Counts down to ${c.until || "(pick a time)"}, with ${c.mode === "soon" ? "STARTING SOON" : "BE RIGHT BACK"} under it.`;
    }
    const tm = s.global.timer || { secs: 0, from: 0, down: false, started: 0 };
    if (el.querySelector("[data-k=timer-go]")) {
      const from = el.querySelector("[data-k=timer-from]"), dn = el.querySelector("[data-k=timer-down]");
      if (document.activeElement !== from) from.value = mss(tm.from);
      if (document.activeElement !== dn) dn.value = tm.down ? "down" : "up";
    }
    const size = ((s.global.tournament || {}).top || {}).size || 8;
    const sel = el.querySelector("[data-k=size]");
    if (sel && document.activeElement !== sel) sel.value = String(size);
    const fsel = el.querySelector("[data-k=format]");
    if (fsel && document.activeElement !== fsel) fsel.value = ((s.global.tournament || {}).top || {}).format === "double" ? "double" : "single";
    const st = s.global.standings || {};
    for (const k of ["stat", "stat2"]) {
      const sel = el.querySelector(`[data-k=st-${k}]`);
      if (sel && document.activeElement !== sel) sel.value = st[k] || "";
    }
    const cnt = el.querySelector("[data-k=count]");
    if (cnt && document.activeElement !== cnt) cnt.value = String((s.global.schedule || {}).count || 3);
  }
  function linkOptions(s, type) {
    const out = [h("option", { value: "" }, "⛓")];
    const tables = s.data.tables || {};
    const names = ["Global", ...Object.keys(s.data.feeds || {})];
    for (const n of names) {
      let rows = (tables[n] || []).slice(1);
      if (type === "rect") rows = rows.filter(r => /colou?r/i.test(r[0]));
      if (!rows.length) continue;
      out.push(h("optgroup", { label: n === "Global" ? "Global configuration" : n },
        ...rows.map(r => h("option", { value: `{{${n}!${r[0]}}}` }, `${r[0]}${r[1] ? " — " + String(r[1]).slice(0, 30) : ""}`))));
    }
    return out;
  }
  function updateResolved(el, layer, value) {
    if (layer.type !== "text") { el.textContent = /\{\{/.test(value || "") ? `${value} → ${GFX.resolve(value)}` : ""; return; }
    const raw = value || layer.text;
    el.textContent = /\{\{/.test(raw) ? "→ " + GFX.resolve(raw) : value ? "" : "Shows: " + layer.text;
  }
  setInterval(() => { if (App.state && App.tab === "control") renderFields(App.state); }, 1000);

  App.on((s, what) => {
    renderChips(s);
    renderRundown(s, what === "assets");
    renderFields(s, what === "assets");
    const names = ids => ids.map(id => (App.comp(id) || {}).name).filter(Boolean).join(", ") || "—";
    $("#pvw-list").textContent = names(s.live.preview.on);
    $("#pgm-list").textContent = names(s.live.program.on);
  });
  pages.control = { shown() { if (App.state) { renderRundown(App.state, true); renderFields(App.state, true); } } };
})();

// SCC Broadcast Engine: the top bar opens a tab by changing the address's #tab,
// and the first one shows as soon as the page is ready (not after every picture has loaded).
addEventListener("hashchange", () => { const t = location.hash.slice(1); if (t && t !== App.tab) showTab(t); });
document.addEventListener("DOMContentLoaded", () => { const t = location.hash.slice(1); if (t && !App.tab) showTab(t); });
