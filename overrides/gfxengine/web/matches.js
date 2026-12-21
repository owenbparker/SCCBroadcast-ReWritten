// Saved match stats: each game saves itself when it ends (gamelog.rs), for
// Team Stats, Player Stats, Head to Head and Recent Results. The list in
// Global, where a save is put right or left out, and End of stream: the
// show's games as matches.csv, players.csv and matches.json in one folder.
"use strict";

(function savedMatches() {
  let rev = -1, newest = null, shown = null;
  const plural = (n, one) => `${n} ${one}${n === 1 ? "" : "s"}`;
  window.saveMatchStats = async () => {
    try {
      const r = await api("/api/matches/save", {});
      const m = r.saved;
      toast(m.already ? "This game had already saved itself: downloading it"
        : `Saved ${m.team1 || "?"} ${m.score1}-${m.score2} ${m.team2 || "?"}${m.map > 1 ? ` (map ${m.map})` : ""}${m.players ? `, ${m.players} players' stats` : ""}`);
      location.href = `/api/matches/export?id=${encodeURIComponent(m.id)}`;
    } catch (e) { /* (api said why) */ }
  };
  const when = t => new Date(t * 1000).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const edit = (id, change) => api("/api/matches/edit", { id, ...change }).then(() => { if (shown) openShow(); });
  const resultOnly = m => m.game === "smash" || m.game === "eafc";
  // One save: its tick (counts or not), who won, and what's wrong with it.
  function row(m, more) {
    const map = m.map_name || (resultOnly(m) || m.game === "lol" || m.game === "rl" ? `game ${m.map}` : `map ${m.map}`);
    const teams = `${m.team1 || "?"} vs ${m.team2 || "?"}`;
    const won = h("select", { title: "Who won it", onchange: e => edit(m.id, { winner: e.target.value }) },
      h("option", { value: "" }, "Won by…"), h("option", { value: "left" }, `${m.team1 || "Left"} won`), h("option", { value: "right" }, `${m.team2 || "Right"} won`));
    won.value = m.winner || "";
    return h("div", { class: "ms-row" + (m.excluded ? " out" : "") },
      h("input", { type: "checkbox", title: "Counts in averages and results", ...(m.excluded ? {} : { checked: "" }), onchange: e => edit(m.id, { excluded: !e.target.checked }) }),
      h("span", { class: "muted small" }, more ? when(m.saved_at) : new Date(m.saved_at * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })),
      h("span", { class: "ms-game small" }, m.game_name || ""),
      h("b", {}, teams),
      h("span", { class: "muted small" }, [m.stage, `${map}${m.map_score ? ` ${m.map_score}` : ""}`, m.players ? plural(m.players, "player") : resultOnly(m) ? "result" : "no player stats"].filter(Boolean).join(" · ")),
      (m.problems || []).length ? h("span", { class: "small ms-warn" }, m.problems.join(". ")) : null,
      h("div", { class: "spacer" }), won,
      ...(more ? [
        m.players ? h("button", { class: "ghost small", title: "The players are under the wrong teams: swap them", onclick: () => edit(m.id, { swap: true }) }, "⇄") : null,
        h("button", { class: "ghost small", title: "Download this one (CSV + JSON)", onclick: () => { location.href = `/api/matches/export?id=${encodeURIComponent(m.id)}`; } }, "Export"),
        h("button", { class: "ghost small", title: "Delete (a copy is kept: Put back deleted)", onclick: async () => {
          if (!confirm(`Delete the saved game ${teams}? Averages and results stop counting it.`)) return;
          await api("/api/matches/delete", { id: m.id }); } }, "✕")] : []));
  }
  async function load() {
    const box = $("#ms-rows");
    if (!box) return;
    const r = await fetch("/api/matches").then(x => x.json()).catch(() => ({ matches: [] }));
    const list = r.matches || [];
    $("#ms-count").textContent = list.length ? `${list.length} saved` : "";
    $("#ms-export-all").hidden = !list.length;
    box.replaceChildren(...(list.length ? list.slice(0, 60).map(m => row(m, true))
      : [h("div", { class: "muted small" }, "No saved games yet. Each game saves itself when it ends.")]),
      h("div", { class: "row-gap" }, h("button", { class: "ghost small", title: "Puts back every saved game deleted here", onclick: async () => {
        const x = await api("/api/matches/restore", {}); toast(x.restored ? `Put back ${plural(x.restored, "saved game")}` : "Nothing deleted to put back"); } }, "Put back deleted")));
    const show = await fetch("/api/matches/show").then(x => x.json()).catch(() => null);
    if (show && $("#ms-end-note")) $("#ms-end-note").textContent = endNote(show);
  }
  const endNote = show => `${show.games.length ? `${plural(show.games.length, "game")} to export` : "No new games to export"}${show.last_end ? ` since the last End of stream (${when(show.last_end)})` : ""}.`;
  // End of stream: look over the show's games, then export them all.
  async function openShow(done) {
    const show = await fetch("/api/matches/show").then(x => x.json()).catch(() => null);
    if (!show) return toast("Couldn't read the saved games");
    if (!shown) {
      shown = h("dialog", { class: "end-dialog", onclose: () => { shown.remove(); shown = null; } });
      document.body.append(shown);
      shown.showModal();
    }
    const last = show.last || {}, bad = show.games.filter(m => (m.problems || []).length && !m.excluded).length;
    const close = h("button", { onclick: () => shown.close() }, "Close");
    const run = async again => {
      try { await api("/api/matches/end-stream", again ? { again: true } : {}); openShow(true); } catch (e) { /* (api said why) */ }
    };
    const out = last.folder ? [
      h("div", { class: "end-folder" }, h("b", {}, done ? `${plural(last.count, "game")} exported to ` : `Last export (${when(last.at)}, ${plural(last.count, "game")}): `), last.folder),
      h("div", { class: "row-gap" },
        h("button", { class: "small", onclick: () => api("/api/matches/open-folder", {}) }, "Open folder"),
        h("button", { class: "small", title: "The same games as a zip, on this PC", onclick: () => { location.href = `/api/matches/export?ids=${last.ids.map(encodeURIComponent).join(",")}`; } }, "Download"),
        h("button", { class: "small ghost", title: "The same games once more, as they are now, in a new folder", onclick: () => run(true) }, "Export again"))] : [];
    shown.replaceChildren(h("div", {},
      h("h2", {}, done ? "Stats exported" : "End of stream"),
      ...(done ? out : [
        h("div", { class: "muted" }, show.games.length ? `${endNote(show)} Everything stays saved, and the stream isn't touched.` : endNote(show)),
        bad ? h("div", { class: "ms-warn" }, `${plural(bad, "game")} to check. You can export anyway and put it right later.`) : null,
        show.games.length ? h("div", { class: "ms-rows" }, ...show.games.map(m => row(m, false))) : null,
        ...(show.games.length ? [] : out)]),
      h("div", { class: "end-actions" }, close,
        !done && show.games.length ? h("button", { class: "primary end-stream", onclick: () => run(false) }, `Export ${plural(show.games.length, "game")}`) : null)));
  }
  $("#ms-save") && $("#ms-save").addEventListener("click", () => window.saveMatchStats());
  $("#ms-export-all") && $("#ms-export-all").addEventListener("click", () => { location.href = "/api/matches/export"; });
  $("#ms-record") && $("#ms-record").addEventListener("change", e => api("/api/global", { global: { record_stats: e.target.checked } }));
  for (const b of document.querySelectorAll("[data-end-stream]")) b.addEventListener("click", () => openShow());
  App.on(s => {
    const m = (s.data && s.data.matches) || {};
    const rec = $("#ms-record");
    if (rec) rec.checked = s.global.record_stats !== false;
    if (m.rev !== rev) { rev = m.rev; load(); }
    // A game saved itself: said once, not for the ones there when the page opened.
    const id = (m.last || {}).id || "";
    if (newest !== null && id && id !== newest) {
      const l = m.last;
      toast(`Game saved: ${l.team1 || "?"} vs ${l.team2 || "?"}${l.map_name ? `, ${l.map_name}` : ""}${l.map_score ? ` ${l.map_score}` : ""}${l.players ? `, ${plural(l.players, "player")}` : ""}`);
    }
    newest = id;
  });
})();
