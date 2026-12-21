// The game as the server has it (/api/stream), with the clocks run here in
// between: Live.on(fn) is called with each new state, Live.clock() / .shot()
// give the milliseconds left right now.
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
  const gone = () => state && state.game.running ? Math.min(performance.now() - at, state.game.clock_ms) : 0;
  const clock = () => state ? Math.max(0, state.game.clock_ms - gone()) : 0;
  const shot = () => state ? Math.max(0, state.game.shot_ms - gone()) : 0;
  // 4:12, and 45.3 in the last minute (game.rs clock_text)
  const text = ms => {
    ms = Math.floor(ms);
    return ms >= 60000 ? `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`
      : `${Math.floor(ms / 1000)}.${Math.floor(ms / 100) % 10}`;
  };
  return {
    on: f => { fns.push(f); if (state) f(state); }, take, connect, clock, shot, text,
    state: () => state,
    shotText: () => !state || state.game.shot_blank ? "" : String(Math.ceil(shot() / 1000)),
    logo: t => t.logo ? "/" + t.logo.split("/").map(encodeURIComponent).join("/") : "",
    colour: (c, or) => c && CSS.supports("color", c) ? c : or,
  };
})();
