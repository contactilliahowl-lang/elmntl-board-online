/* ELMNTL Grab - Behance: adds a download button to every media block
   (images, GIFs, Behance videos, Vimeo / YouTube embeds) inside a project; pictures also get Copy.
   Cover art is never touched: only project modules get buttons. */

(() => {
  const browser = globalThis.browser ?? globalThis.chrome;
  if (window.__elmntlBehance) return;
  window.__elmntlBehance = true;

  const VIDEO_HOSTS = /(player\.vimeo\.com|vimeo\.com\/video|youtube\.com\/embed|youtube-nocookie\.com\/embed|youtu\.be|ccv\.adobe\.io|adobe\.com\/.*\/player\/ccv|dailymotion\.com\/embed|wistia\.(com|net)|streamable\.com|loom\.com\/embed)/i;
  const MODULE_IMG = /\/project_modules\/([^/]+)\/([^/?#\s]+)/;
  // best first; the helper tries them in order and keeps the first that exists
  const IMG_SIZES = ["source", "max_3840", "2800_opt_1", "2800", "fs", "1400_opt_1", "1400", "max_1200",
                     "max_3840_webp", "2800_webp", "fs_webp", "1400_webp", "max_1200_webp", "disp"];

  const jobs = new Map(); // job id -> button element

  const isProject = () => /\/gallery\/\d+/.test(location.pathname);

  function projectTitle() {
    // document.title follows the open project (also in feed previews); the page's h1 may be the feed's
    let t = document.title.replace(/\s*::\s*Behance.*$/i, "").trim();
    if (!t || /^behance$/i.test(t)) {
      const h = document.querySelector('[class*="Project"] h1, h1[class*="title" i]');
      t = (h && h.textContent.trim()) || "";
    }
    return t.slice(0, 90) || "Behance project";
  }

  // skip media that isn't rendered (previews pre-render neighbouring projects off-screen)
  function rendered(el) {
    if (!el.isConnected) return false;
    const r = el.getBoundingClientRect();
    if (r.width === 0 && r.height === 0) return false;
    const cs = getComputedStyle(el);
    return cs.visibility !== "hidden" && cs.display !== "none";
  }

  function moduleRoot(el) {
    return el.closest(".project-module-container, [class*='Project-projectModules'], [class*='projectModules']");
  }

  /* ---------- find media ---------- */

  function imageUrls(img) {
    const urls = [];
    const add = (u) => { if (u && MODULE_IMG.test(u)) urls.push(u.trim().split(/\s+/)[0]); };
    add(img.currentSrc); add(img.src); add(img.dataset && img.dataset.src);
    (img.srcset || "").split(",").forEach(add);
    const pic = img.closest("picture");
    if (pic) pic.querySelectorAll("source").forEach(s => (s.srcset || "").split(",").forEach(add));
    return urls;
  }

  function imageCandidates(img) {
    const urls = imageUrls(img);
    if (!urls.length) return null;
    const m = urls[0].match(MODULE_IMG);
    const origin = urls[0].slice(0, urls[0].indexOf("/project_modules/"));
    const file = m[2];
    const out = IMG_SIZES.map(s => `${origin}/project_modules/${s}/${file}`);
    urls.forEach(u => { if (!out.includes(u)) out.push(u); });
    return out;
  }

  function collectMedia() {
    const found = [];
    // images (single + grid modules) - only project module images, never /projects/ covers
    document.querySelectorAll(".project-module img, .js-project-module img").forEach(img => {
      if (!moduleRoot(img)) return;
      if (img.closest(".project-module__actions, .elmntl-dl")) return;
      if (!rendered(img)) return;
      const r = img.getBoundingClientRect();
      if (r.width && r.width < 120) return;
      const cands = imageCandidates(img);
      if (!cands) return;
      const host = (img.closest("picture") || img).parentElement;
      found.push({ el: img, host, kind: "image", candidates: cands });
    });
    // embedded players + Behance video modules
    document.querySelectorAll(".project-module iframe, .js-project-module iframe").forEach(f => {
      if (!moduleRoot(f)) return;
      const src = f.src || f.dataset.src || "";
      if (!VIDEO_HOSTS.test(src) || !rendered(f)) return;
      found.push({ el: f, host: f.parentElement, kind: "video", url: src });
    });
    document.querySelectorAll(".project-module video, .js-project-module video").forEach(v => {
      if (!moduleRoot(v)) return;
      const src = v.currentSrc || v.src || (v.querySelector("source") || {}).src || "";
      if (!src || src.startsWith("blob:")) return;
      found.push({ el: v, host: v.parentElement, kind: "video", url: src });
    });
    // page order -> stable numbering (Project - 01, 02, ...)
    found.sort((a, b) => (a.el.compareDocumentPosition(b.el) & Node.DOCUMENT_POSITION_FOLLOWING) ? -1 : 1);
    found.forEach((m, i) => { m.index = i + 1; });
    return found;
  }

  const payload = (m) => m.kind === "image"
    ? { kind: "image", index: m.index, candidates: m.candidates, referer: location.href }
    : { kind: "video", index: m.index, url: m.url, referer: location.href };

  /* ---------- UI ---------- */

  const SVG_NS = "http://www.w3.org/2000/svg";
  const PATHS = {
    down: ["M12 4v11m0 0l-4.5-4.5M12 15l4.5-4.5M5 19.5h14", "2.2"],
    board: ["M7 17L17 7M8.5 7H17v8.5", "2.2"],
    copy: ["M9.5 9h9a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1zM15.5 5.5V5a1 1 0 0 0-1-1h-9a1 1 0 0 0-1 1v9a1 1 0 0 0 1 1h.5", "2"],
    check: ["M5 12.5l4.5 4.5L19 7.5", "2.4"]
  };
  function icon(name) {
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("viewBox", "0 0 24 24"); svg.setAttribute("width", "16"); svg.setAttribute("height", "16");
    svg.setAttribute("aria-hidden", "true");
    const p = document.createElementNS(SVG_NS, "path");
    p.setAttribute("d", PATHS[name][0]); p.setAttribute("fill", "none"); p.setAttribute("stroke", "currentColor");
    p.setAttribute("stroke-width", PATHS[name][1]); p.setAttribute("stroke-linecap", "round"); p.setAttribute("stroke-linejoin", "round");
    svg.appendChild(p);
    return svg;
  }
  function span(cls, text) { const s = document.createElement("span"); s.className = cls; s.textContent = text; return s; }
  // set a button's content: icon name and/or text label, or a small status text
  function setMain(btn, { ic, label, pct }) {
    const main = btn.querySelector(".elmntl-main");
    main.replaceChildren();
    if (ic) main.appendChild(icon(ic));
    if (label) main.appendChild(span("elmntl-label", label));
    if (pct != null) main.appendChild(span("elmntl-pct", pct));
  }

  async function send(media, quality, btn) {
    btn.dataset.state = "running";
    btn.dataset.sent = quality;
    setMain(btn, { pct: "…" });
    try {
      const r = await browser.runtime.sendMessage({ cmd: "media", page: location.href, title: projectTitle(), media, quality });
      if (r && r.ok) { jobs.set(r.id, btn); return; }
      fail(btn, (r && r.error) || "Couldn't start");
    } catch (e) { fail(btn, e.message); }
  }

  function fail(btn, msg) {
    btn.dataset.state = "error";
    btn.title = msg;
    setMain(btn, { pct: "!" });
  }

  /* Copy: the picture goes on the clipboard as PNG. The extension fetches it (the page may not
     read other sites' pictures); the clipboard is written right in the click, with the picture
     still on its way, because browsers only allow it straight after a click. */
  function b64Blob(b64) {
    const bin = atob(b64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return new Blob([bytes], { type: "image/png" });
  }
  function copyImage(candidates, btn) {
    btn.dataset.state = "running";
    setMain(btn, { pct: "…" });
    const png = browser.runtime.sendMessage({ cmd: "copyImage", candidates }).then(r => {
      if (!r || !r.ok) throw new Error((r && r.error) || "Couldn't copy");
      return b64Blob(r.data);
    });
    const back = (ms) => setTimeout(() => {
      if (btn.dataset.state === "running") return;
      delete btn.dataset.state; btn.title = ""; setMain(btn, { ic: "down" });
    }, ms);
    let written;
    try { written = navigator.clipboard.write([new ClipboardItem({ "image/png": png })]); }
    catch (e) { written = Promise.reject(e); }
    written.then(() => {
      btn.dataset.state = "done";
      btn.title = "Copied: paste it anywhere";
      setMain(btn, { ic: "check", label: "Copied" });
      back(2500);
    }, async (e) => {
      // the picture's own reason first; else the clipboard was refused
      const why = await png.then(() => null, (x) => x.message);
      fail(btn, why ? `${why}. Use download or send instead.` : "The page didn't allow the clipboard. Click the page once and try again.");
      setMain(btn, { pct: "!", label: "Can't copy" });
      back(6000);
    });
  }

  /* All clicks on our buttons are caught on window in the capture phase - before Behance's
     preview modal (or anything else on the page) can swallow, cancel or re-route them. */
  const HANDLERS = new WeakMap();
  const ourButton = (e) => {
    const t = e.target && e.target.nodeType === 1 ? e.target : e.target && e.target.parentElement;
    return t && t.closest ? t.closest(".elmntl-dl button") : null;
  };
  ["pointerdown", "mousedown", "pointerup", "mouseup", "touchstart", "touchend", "dblclick", "auxclick"].forEach(type =>
    window.addEventListener(type, (e) => { if (ourButton(e)) e.stopImmediatePropagation(); }, true));
  window.addEventListener("click", (e) => {
    const b = ourButton(e);
    if (!b) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const box = b.closest(".elmntl-dl");
    const fn = HANDLERS.get(box);
    if (fn && box.dataset.state !== "running") fn(b.dataset.quality, box);
  }, true);

  function makeButton(onClick, label, canCopy) {
    const box = document.createElement("div");
    box.className = "elmntl-dl";
    const main = document.createElement("button");
    main.type = "button"; main.className = "elmntl-main"; main.dataset.quality = "full"; main.title = "Download original quality";
    const half = document.createElement("button");
    half.type = "button"; half.className = "elmntl-half"; half.dataset.quality = "half"; half.title = "Download half quality"; half.textContent = "½";
    const board = document.createElement("button");
    board.type = "button"; board.className = "elmntl-board"; board.dataset.quality = "board"; board.title = "Send to ELMNTL Board";
    board.appendChild(icon("board"));
    box.append(main, half);
    if (canCopy) {
      const copy = document.createElement("button");
      copy.type = "button"; copy.className = "elmntl-copy"; copy.dataset.quality = "copy"; copy.title = "Copy the picture";
      copy.appendChild(icon("copy"));
      box.append(copy);
    }
    box.append(board);
    setMain(box, { ic: "down", label });
    HANDLERS.set(box, onClick);
    return box;
  }

  function decorate() {
    if (!isProject()) { removeAllButton(); return; }
    const media = collectMedia();
    for (const m of media) {
      if (m.el.dataset.elmntl === "1" && m.host.querySelector(":scope > .elmntl-dl")) continue;
      m.el.dataset.elmntl = "1";
      const host = m.host;
      if (getComputedStyle(host).position === "static") host.classList.add("elmntl-host");
      host.classList.add("elmntl-hover");
      const btn = makeButton((q, b) => {
        const fresh = collectMedia().find(x => x.el === m.el) || m;
        if (q === "copy") copyImage(fresh.candidates, b);
        else send([payload(fresh)], q, b);
      }, undefined, m.kind === "image");
      if (m.kind === "video") btn.classList.add("elmntl-left");
      host.appendChild(btn);
    }
    updateAllButton(media.length);
  }

  /* "download all" pill for the whole project */
  let allBtn = null;
  function updateAllButton(n) {
    if (n < 2) { removeAllButton(); return; }
    if (!allBtn) {
      allBtn = makeButton((q, btn) => send(collectMedia().map(payload), q, btn), "");
      allBtn.classList.add("elmntl-all");
      document.body.appendChild(allBtn);
    }
    const lbl = allBtn.querySelector(".elmntl-main");
    if (!allBtn.dataset.state && allBtn.dataset.n !== String(n)) {
      allBtn.dataset.n = String(n);
      setMain(allBtn, { ic: "down", label: `All media · ${n}` });
      lbl.title = `Download all ${n} media from this project (original quality)`;
    }
  }
  function removeAllButton() { if (allBtn) { allBtn.remove(); allBtn = null; } }

  /* job progress from the extension */
  browser.runtime.onMessage.addListener((msg) => {
    if (msg.event !== "job") return;
    const btn = jobs.get(msg.id);
    if (!btn) return;
    btn.dataset.state = msg.state;
    if (msg.state === "running") {
      setMain(btn, { pct: msg.percent ? Math.round(msg.percent) + "%" : "…" });
    } else if (msg.state === "done") {
      setMain(btn, { ic: "check", label: btn.classList.contains("elmntl-all") ? (btn.dataset.sent === "board" ? "On the board" : "Saved") : "" });
      btn.title = msg.text || "Saved";
      jobs.delete(msg.id);
    } else {
      fail(btn, msg.text || "Failed");
      jobs.delete(msg.id);
    }
  });

  /* Behance is a single-page app: rescan as modules load and as you move between projects */
  let timer = null;
  const schedule = () => { clearTimeout(timer); timer = setTimeout(decorate, 350); };
  const ours = (n) => n.nodeType === 1 && (n.classList.contains("elmntl-dl") || n.closest(".elmntl-dl"));
  new MutationObserver((list) => {
    // ignore only our own insertions; if the page removed one of our buttons, rescan and put it back
    if (list.every(r => ours(r.target) || (r.removedNodes.length === 0 && [...r.addedNodes].every(ours)))) return;
    schedule();
  }).observe(document.documentElement, { childList: true, subtree: true });
  let lastPath = location.pathname;
  setInterval(() => { if (location.pathname !== lastPath) { lastPath = location.pathname; removeAllButton(); schedule(); } }, 700);
  decorate();
})();
