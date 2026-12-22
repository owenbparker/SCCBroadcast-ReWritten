// The game as the server has it (/api/stream), with its clocks run here in
// between: Live.on(fn) is called with each new state. A timer is {ms, dir: 1
// up / -1 down / 0 stopped, most: it stops after running this long}.
window.Live = (() => {
  "use strict";
  let state = null, at = 0;
  const fns = [];
  function take(s) { state = s; at = performance.now(); for (const f of fns) f(s); }
  function connect() {
    const es = new EventSource("/api/stream");
    es.onmessage = e => { document.body.classList.remove("offline"); take(JSON.parse(e.data)); };
    es.onerror = () => {
      document.body.classList.add("offline");
      if (es.readyState === EventSource.CLOSED) setTimeout(connect, 1000);
    };
  }
  const ms = t => t ? Math.max(0, t.ms + t.dir * Math.min(performance.now() - at, t.most)) : 0;
  const timer = name => ms(state && state.game.timers[name]);
  // 4:12; with tenths, 45.3 in the last minute (sport.rs clock_text)
  const text = (n, tenths) => {
    n = Math.floor(n);
    return n >= 60000 || !tenths ? `${Math.floor(n / 60000)}:${String(Math.floor(n / 1000) % 60).padStart(2, "0")}`
      : `${Math.floor(n / 1000)}.${Math.floor(n / 100) % 10}`;
  };
  // The game clock's words: "" where the server has none (a shootout), and a
  // clock that counts up stays at 45:00 while the added time runs beside it.
  const end = () => state.game.timers.end;
  const clock = () => !state || !state.game.clock ? "" : end() ? text(Math.min(timer("clock"), end().ms)) : text(timer("clock"), true);
  const added = () => state && state.game.clock && end() && timer("clock") > end().ms ? text(timer("clock") - end().ms) : "";
  const get = path => path.split(".").reduce((v, k) => v == null ? v : v[k], state.game);
  return {
    on: f => { fns.push(f); if (state) f(state); }, take, connect, ms, timer, text, clock, added, get,
    state: () => state,
    secs: name => String(Math.ceil(timer(name) / 1000)),
    logo: t => t.logo ? "/" + t.logo.split("/").map(encodeURIComponent).join("/") : "",
    colour: (t, side) => t.color && CSS.supports("color", t.color) ? t.color : side === "left" ? "#0b5d3b" : "#7a1f2b",
  };
})();
