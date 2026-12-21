// The control panel's layout, shared by every SCC HUD: a sidebar of pages
// (Overview, HUD Editor, the event setup, the live game) and one page on
// screen at a time, under a breadcrumb.
//
// The page lists its pages in window.SHELL = {app, pages: [{id, label,
// icon, group}]}, and each <section> says which page(s) it's on with
// data-page="live" (or "editor live"). Everything else on the page (its
// controls and their scripts) is left as it is.
(function () {
  "use strict";
  const cfg = window.SHELL;
  if (!cfg) return;
  const ICONS = {
    overview: '<path d="M12 2l9 5v10l-9 5-9-5V7z" fill="currentColor" opacity=".9"/>',
    editor: '<path d="M3 5h7v14H3zM14 5h7v14h-7z" fill="currentColor"/>',
    teams: '<circle cx="9" cy="8" r="3.2" fill="currentColor"/><circle cx="17" cy="9" r="2.6" fill="currentColor" opacity=".8"/><path d="M3 19c0-3.3 2.7-5.5 6-5.5s6 2.2 6 5.5zM14.5 19c.2-2.2-.6-3.8-1.8-4.8 3.5-.9 7.3.8 7.3 4.8z" fill="currentColor"/>',
    tournament: '<path d="M4 4l16 16M20 4L4 20M3 9V3h6M21 9V3h-6" stroke="currentColor" stroke-width="2.2" fill="none" stroke-linecap="round"/>',
    talent: '<circle cx="10" cy="8" r="4" fill="currentColor"/><path d="M2 21c0-4.4 3.6-7 8-7 1.4 0 2.7.3 3.8.8A5 5 0 0013 21z" fill="currentColor"/><circle cx="18" cy="17" r="3" fill="none" stroke="currentColor" stroke-width="2"/>',
    live: '<rect x="2" y="5" width="20" height="14" rx="3" fill="currentColor" opacity=".35"/><rect x="5" y="8" width="14" height="8" rx="1.5" fill="currentColor"/>',
    shortcuts: '<rect x="2" y="5" width="20" height="14" rx="2" fill="none" stroke="currentColor" stroke-width="2"/><path d="M6 10h2M10 10h2M14 10h2M6 14h12" stroke="currentColor" stroke-width="2"/>',
    draft: '<path d="M4 4h16v4H4zM4 10h7v10H4zM13 10h7v10h-7z" fill="currentColor"/>',
    sponsors: '<path d="M12 3l2.6 5.6 6 .7-4.5 4.1 1.2 6L12 16.4 6.7 19.4l1.2-6L3.4 9.3l6-.7z" fill="currentColor"/>',
    cams: '<rect x="2" y="6" width="14" height="12" rx="2" fill="currentColor"/><path d="M16 10l6-3v10l-6-3z" fill="currentColor"/>',
    // owen's gear + wrench + hand settings icon (2026-12-03)
    settings: '<path fill="currentColor" stroke="none" fill-rule="evenodd" d="M12.78 23.99C12.47 23.97 12.21 23.92 11.71 23.81C10.8 23.61 9.99 23.39 8.73 23.03C7.67 22.72 7.16 22.58 6.92 22.53C6.14 22.38 5.34 22.44 4.59 22.69C4.32 22.78 4.03 22.9 3.12 23.31C2.81 23.45 2.73 23.48 2.7 23.45C2.69 23.45 2.18 22.36 1.57 21.05C0.71 19.21 0.45 18.65 0.46 18.63C0.46 18.61 0.49 18.58 0.53 18.56C0.62 18.5 2.68 17.35 3.5 16.9C3.92 16.68 4.08 16.59 4.3 16.5C4.97 16.2 5.61 16.03 6.33 15.96C6.59 15.93 7.15 15.93 7.43 15.96C7.95 16.01 8.46 16.11 8.93 16.27C9.13 16.33 9.8 16.59 10.07 16.7C10.86 17.04 11.56 17.21 12.42 17.29C12.61 17.31 12.9 17.31 14.1 17.34C14.42 17.35 14.91 17.36 15.2 17.37C15.69 17.38 15.73 17.39 15.84 17.41C16.41 17.56 16.77 18.09 16.7 18.65C16.67 18.9 16.56 19.11 16.38 19.29C16.21 19.47 16.05 19.56 15.79 19.63L15.7 19.66L12.96 19.66C10.88 19.67 10.21 19.67 10.18 19.68C10.06 19.73 9.98 19.8 9.95 19.92C9.91 20.07 9.99 20.22 10.14 20.3L10.2 20.32L12.89 20.32C14.79 20.33 15.61 20.32 15.7 20.31C16.35 20.25 16.84 19.93 17.15 19.37C17.19 19.31 17.24 19.2 17.27 19.13C17.3 19.05 17.34 18.97 17.37 18.94C17.4 18.91 17.51 18.84 17.78 18.68C17.98 18.56 18.48 18.26 18.9 18.01C20.89 16.81 21.65 16.36 21.97 16.21C22.17 16.11 22.26 16.09 22.45 16.09C22.67 16.08 22.8 16.1 22.95 16.18C23.17 16.29 23.33 16.46 23.44 16.72C23.53 16.91 23.55 17.14 23.5 17.35C23.47 17.49 23.36 17.71 23.27 17.81C23.19 17.91 23.11 17.97 22.2 18.7C21.04 19.63 20.2 20.29 19.35 20.93C18.73 21.39 18.54 21.51 17.94 21.84C17.77 21.93 17.36 22.17 17.02 22.36C15.1 23.43 14.42 23.76 13.81 23.91C13.49 23.99 13.15 24.01 12.78 23.99ZM17.37 18.1C17.36 18.08 17.34 18.03 17.32 17.99C17.31 17.95 17.27 17.86 17.24 17.78C16.96 17.21 16.54 16.87 15.97 16.76C15.76 16.72 15.37 16.69 14.52 16.68C13.72 16.66 12.78 16.63 12.55 16.62C11.69 16.56 11.25 16.45 10.02 15.96C9.32 15.69 9 15.58 8.62 15.48C8.27 15.39 7.87 15.33 7.48 15.29C7.23 15.26 6.45 15.27 6.22 15.29C5.21 15.41 4.37 15.67 3.44 16.18C3.35 16.23 3.26 16.27 3.25 16.27C3.19 16.27 3.12 16.16 3.13 16.1C3.14 16.08 3.42 15.7 4.01 14.91C4.35 14.47 4.34 14.48 4.34 14.42C4.34 14.37 4.33 14.33 4.29 14.26C4.07 13.81 3.88 13.3 3.76 12.89C3.71 12.7 3.7 12.67 3.66 12.63C3.62 12.59 3.56 12.57 3.3 12.52C2.66 12.39 1.62 12.16 1.57 12.14C1.48 12.12 1.47 12.09 1.44 11.85C1.36 11.13 1.34 10.25 1.4 9.55C1.42 9.27 1.46 8.99 1.47 8.95C1.48 8.93 1.5 8.9 1.52 8.89C1.55 8.87 1.97 8.78 3.02 8.57C3.65 8.44 3.65 8.44 3.69 8.36C3.7 8.33 3.74 8.23 3.77 8.12C3.92 7.61 4.06 7.24 4.31 6.74L4.51 6.35L4.51 6.26C4.51 6.18 4.5 6.15 4.48 6.1C4.46 6.06 4.31 5.83 4.15 5.59C3.67 4.87 3.43 4.5 3.41 4.44C3.36 4.34 3.38 4.3 3.53 4.11C4.05 3.46 4.73 2.77 5.4 2.22C5.62 2.03 5.63 2.03 5.73 2.09C5.76 2.12 5.98 2.26 6.2 2.41C6.43 2.55 6.79 2.79 7 2.93C7.21 3.07 7.41 3.19 7.43 3.2C7.49 3.23 7.54 3.22 7.72 3.11C8.23 2.81 8.91 2.52 9.61 2.32C9.7 2.29 9.8 2.26 9.82 2.24C9.89 2.2 9.91 2.13 9.97 1.86C10.08 1.32 10.32 0.18 10.33 0.15C10.35 0.09 10.38 0.08 10.67 0.06C11.5 -0.01 12.32 -0.02 13.11 0.04C13.55 0.07 13.58 0.08 13.62 0.16C13.63 0.2 13.8 1.01 13.94 1.7C14.04 2.16 14.05 2.19 14.13 2.24C14.15 2.25 14.28 2.3 14.43 2.34C15.06 2.54 15.64 2.79 16.16 3.09C16.28 3.15 16.39 3.21 16.41 3.21C16.43 3.22 16.47 3.21 16.5 3.2C16.52 3.19 16.69 3.09 16.87 2.97C17.63 2.47 18.24 2.08 18.28 2.07C18.34 2.05 18.36 2.07 18.6 2.27C19.27 2.83 19.87 3.44 20.39 4.09C20.59 4.34 20.6 4.36 20.54 4.45C20.52 4.48 20.27 4.88 19.96 5.33C19.66 5.79 19.41 6.18 19.41 6.2C19.4 6.22 19.4 6.26 19.4 6.28C19.41 6.3 19.46 6.41 19.52 6.53C19.78 7.02 20 7.56 20.16 8.12C20.22 8.34 20.25 8.4 20.32 8.43C20.35 8.44 20.61 8.5 20.97 8.58C22.04 8.79 22.36 8.86 22.39 8.87C22.41 8.88 22.43 8.89 22.44 8.91C22.48 8.95 22.53 9.35 22.56 9.83C22.57 10.2 22.56 11.21 22.54 11.5C22.49 12.08 22.48 12.11 22.37 12.14C22.32 12.16 21.24 12.4 20.63 12.52C20.44 12.56 20.31 12.59 20.29 12.6C20.24 12.64 20.22 12.68 20.18 12.83C20.06 13.26 19.88 13.74 19.63 14.24C19.56 14.38 19.55 14.43 19.58 14.5C19.59 14.52 19.68 14.65 19.79 14.79C20.03 15.12 20.6 15.89 20.67 15.99C20.74 16.1 20.74 16.13 20.67 16.17C20.61 16.22 17.51 18.08 17.45 18.11L17.4 18.13L17.37 18.1ZM13.86 15.68C14.41 15.46 14.86 15.21 15.23 14.91C16.32 14.04 17 13.04 17.29 11.89C17.39 11.5 17.43 11.16 17.44 10.72C17.45 10.15 17.4 9.62 17.27 9.09C16.98 7.92 16.3 6.92 15.29 6.16C14.42 5.5 13.49 5.13 12.5 5.03C12.28 5.01 11.84 5.01 11.62 5.03C10.24 5.14 8.96 5.73 8.03 6.7C7.18 7.57 6.66 8.67 6.51 9.89C6.49 10.11 6.48 10.59 6.49 10.81C6.56 11.64 6.79 12.47 7.14 13.13C7.75 14.29 8.75 15.14 10.15 15.7C10.3 15.76 10.34 15.76 10.38 15.74C10.4 15.73 10.4 15.71 10.4 14.72C10.4 13.74 10.4 13.71 10.38 13.67C10.36 13.65 10.29 13.59 10.18 13.52C9.5 13.08 9.08 12.62 8.78 12C8.66 11.75 8.6 11.62 8.54 11.4C8.45 11.07 8.41 10.78 8.4 10.42C8.4 10.16 8.41 10.03 8.46 9.8C8.62 8.84 9.19 7.96 10 7.43C10.13 7.34 10.39 7.2 10.44 7.19C10.48 7.18 10.49 7.19 10.51 7.25C10.51 7.28 10.52 7.88 10.52 8.73L10.52 10.16L10.55 10.22C10.56 10.25 10.59 10.29 10.61 10.31C10.63 10.32 10.8 10.42 11 10.53C11.19 10.65 11.46 10.8 11.6 10.89C11.94 11.09 11.96 11.1 12.06 11.07C12.08 11.06 12.25 10.96 12.44 10.85C12.63 10.73 12.89 10.58 13.02 10.51C13.38 10.3 13.4 10.29 13.44 10.18C13.46 10.13 13.46 9.95 13.46 8.65L13.46 7.17L13.52 7.2C13.74 7.28 13.97 7.42 14.24 7.63C14.9 8.16 15.37 8.96 15.51 9.82C15.55 10.04 15.56 10.19 15.56 10.43C15.56 11.01 15.45 11.5 15.2 12.01C14.9 12.61 14.49 13.05 13.85 13.48C13.74 13.55 13.63 13.63 13.62 13.64C13.57 13.7 13.57 13.67 13.57 14.72C13.58 15.82 13.57 15.78 13.65 15.76C13.67 15.76 13.76 15.72 13.86 15.68Z"/>',
    data: '<path d="M4 6c0-1.7 3.6-3 8-3s8 1.3 8 3-3.6 3-8 3-8-1.3-8-3zM4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3" fill="none" stroke="currentColor" stroke-width="2"/>',
    engine: '<path d="M3 5h18v11H3z" fill="none" stroke="currentColor" stroke-width="2"/><path d="M8 20h8M12 16v4" stroke="currentColor" stroke-width="2"/><path d="M7 12l3-3 2 2 4-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>',
    log: '<path d="M5 4h14v16H5zM8 8h8M8 12h8M8 16h5" fill="none" stroke="currentColor" stroke-width="2"/>',
    appearance: '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><path d="M12 3a9 9 0 010 18z" fill="currentColor"/>',
  };
  const icon = name => `<svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">${ICONS[name] || ICONS.overview}</svg>`;
  const esc = s => String(s).replace(/[&<>"]/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

  document.body.classList.add("shell");
  const header = document.querySelector("header");
  const main = document.querySelector("main");
  // Appearance (the look and highlight colour, appearance.js) is the last page in every HUD.
  if (window.Appearance && main && !cfg.pages.some(p => p.id === "appearance")) {
    cfg.pages.push({ id: "appearance", label: "Appearance", group: "App" });
    const sec = document.createElement("section");
    sec.className = "wide";
    sec.dataset.page = "appearance";
    sec.innerHTML = '<h2>Appearance</h2><div class="appearance-box"></div>';
    main.appendChild(sec);
    window.Appearance.render(sec.querySelector(".appearance-box"));
  }
  const aside = document.querySelector("aside");
  // Everything goes in one content area, one page at a time: the preview,
  // outputs and log first.
  if (aside) { main.prepend(...aside.children); aside.remove(); }
  const layout = document.querySelector(".layout") || main.parentNode;

  // The sidebar.
  const side = document.createElement("nav");
  side.id = "shell-side";
  const brand = `<div class="shell-brand"><img src="${esc(cfg.logo || "assets/app_icon.png")}" alt="">
    <div><b>${esc(cfg.app)}</b><span id="shell-page-name"></span></div></div>`;
  let items = "", group = null;
  for (const p of cfg.pages) {
    if ((p.group || "") !== group) {
      group = p.group || "";
      if (group) items += `<div class="shell-group"><span>${esc(group)}</span></div>`;
    }
    items += `<a class="shell-item" href="#/${p.id}" data-id="${p.id}">${icon(p.icon || p.id)}<span>${esc(p.label)}</span></a>`;
  }
  side.innerHTML = brand + `<div class="shell-items">${items}</div><div class="shell-foot" id="shell-foot"></div>`;
  document.body.insertBefore(side, document.body.firstChild);

  // The top bar: a breadcrumb, then the header's own controls on the right.
  const crumb = document.createElement("div");
  crumb.className = "shell-crumb";
  if (header) {
    const h1 = header.querySelector("h1");
    if (h1) h1.hidden = true;
    for (const img of header.querySelectorAll(":scope > img")) img.hidden = true;
    header.insertBefore(crumb, header.firstChild);
    // "Change client" and the version / update live in the sidebar's foot.
    const foot = document.getElementById("shell-foot");
    for (const el of header.querySelectorAll('a[href="/start"], #switch, .version, #update')) foot.appendChild(el);
  }
  const content = document.createElement("div");
  content.id = "shell-content";
  if (header) content.appendChild(header);
  content.appendChild(layout);
  document.body.appendChild(content);

  function show(id) {
    const page = cfg.pages.find(p => p.id === id) || cfg.pages[0];
    for (const s of main.querySelectorAll(":scope > section")) {
      const on = (s.dataset.page || "").split(/\s+/).includes(page.id);
      s.hidden = !on;
    }
    for (const a of side.querySelectorAll(".shell-item")) a.classList.toggle("on", a.dataset.id === page.id);
    crumb.innerHTML = `<span class="shell-crumb-icon">${icon(page.icon || page.id)}</span><span class="muted">${esc(cfg.app)}</span>` +
      `<span class="sep">/</span><span>${esc(page.label)}</span>`;
    document.getElementById("shell-page-name").textContent = page.label;
    document.body.dataset.page = page.id;
    try { localStorage.setItem("shell-page-" + cfg.app, page.id); } catch (e) { /* private window */ }
    // Previews size themselves to their box: let them, now they're showing.
    requestAnimationFrame(() => window.dispatchEvent(new Event("resize")));
    layout.scrollTop = 0;
  }
  function route() {
    let id = location.hash.replace(/^#\/?/, "");
    if (!id) { try { id = localStorage.getItem("shell-page-" + cfg.app) || ""; } catch (e) { id = ""; } }
    show(id);
  }
  window.addEventListener("hashchange", route);
  route();
  window.shellShow = id => { location.hash = "#/" + id; };
})();
