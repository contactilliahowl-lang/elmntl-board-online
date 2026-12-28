/* ELMNTL Grab - pick mode (experimental). Put into the page by the popup's "Pick from this page"
   or Alt+Shift+P. Pictures and videos under the mouse get an outline; a click sends that one to
   ELMNTL Board, the same way the arrow buttons do. Esc, a click on the bar, or starting it again
   leaves. Only the top page: pictures inside embedded frames can't be picked. */

(() => {
  const browser = globalThis.browser ?? globalThis.chrome;
  if (window.__elmntlPick) { window.__elmntlPick.stop(); return; }

  const MIN_SIDE = 16;
  const MAX_CANDIDATES = 24;
  const VIDEO_HOSTS = /(player\.vimeo\.com|vimeo\.com\/video|youtube\.com\/embed|youtube-nocookie\.com\/embed|youtu\.be|dailymotion\.com\/embed|wistia\.(com|net)|streamable\.com|loom\.com\/embed)/i;
  const IMAGE_FILE = /\.(jpe?g|png|webp|avif|gif|bmp|tiff?)(\?|#|$)/i;
  const BIG_HINT = /zoom|large|full|orig|hires|hi-res|hd|big|max/i;

  const http = (u) => typeof u === "string" && u.length < 4096 && /^https?:\/\//i.test(u);
  const absUrl = (u) => { try { return new URL(u, document.baseURI).href; } catch (e) { return null; } };

  /* ---------- what is under the mouse ---------- */

  // srcset: "a.jpg 400w, b.jpg 800w" (URLs may hold commas, so not a plain split)
  function parseSrcset(s) {
    const out = [];
    let i = 0;
    s = s || "";
    while (i < s.length) {
      while (i < s.length && /[\s,]/.test(s[i])) i++;
      let j = i;
      while (j < s.length && !/\s/.test(s[j])) j++;
      let url = s.slice(i, j), desc = "";
      i = j;
      if (url.endsWith(",")) url = url.replace(/,+$/, "");
      else {
        let k = i;
        while (k < s.length && s[k] !== ",") k++;
        desc = s.slice(i, k).trim();
        i = k + 1;
      }
      const m = desc.match(/([\d.]+)([wx])/);
      if (url) out.push({ url, w: m ? parseFloat(m[1]) * (m[2] === "x" ? 1000 : 1) : 0 });
    }
    return out;
  }

  // biggest version first: a link to the picture file, "zoom"/"large" attributes, X / Pinterest
  // originals, the widest srcset entry, then what is shown
  function imageOf(img, rect) {
    const out = [];
    const add = (u) => { const a = u && absUrl(u); if (http(a) && !out.includes(a)) out.push(a); };
    const link = img.closest("a[href]");
    if (link && IMAGE_FILE.test(link.getAttribute("href") || "")) add(link.getAttribute("href"));
    const dataAttrs = [...img.attributes].filter(a => a.name.startsWith("data-") && /^(https?:)?\/\/|^\//.test(a.value.trim()) && IMAGE_FILE.test(a.value));
    dataAttrs.filter(a => BIG_HINT.test(a.name)).forEach(a => add(a.value.trim()));
    const sized = [];
    [img.srcset, img.getAttribute("data-srcset")].forEach(s => sized.push(...parseSrcset(s)));
    const pic = img.closest("picture");
    if (pic) pic.querySelectorAll("source").forEach(src => [src.srcset, src.getAttribute("data-srcset")].forEach(s => sized.push(...parseSrcset(s))));
    sized.sort((a, b) => b.w - a.w);
    const shown = absUrl(sized[0] ? sized[0].url : (img.currentSrc || img.src));
    try {
      const a = shown && new URL(shown);
      if (a && /(^|\.)twimg\.com$/.test(a.hostname) && a.pathname.startsWith("/media/")) {
        ["orig", "4096x4096", "large"].forEach(n => { const b = new URL(a); b.searchParams.set("name", n); add(b.href); });
      } else if (a && /(^|\.)pinimg\.com$/.test(a.hostname)) {
        ["originals", "736x"].forEach(n => add(a.href.replace(/\/(\d+x\d*|originals)\//, `/${n}/`)));
      }
    } catch (e) {}
    sized.forEach(x => add(x.url));
    add(img.currentSrc); add(img.src);
    dataAttrs.forEach(a => add(a.value.trim()));
    const candidates = out.slice(0, MAX_CANDIDATES);
    if (!candidates.length) return { kind: "none", rect, label: "This picture only lives in the page: can't be sent" };
    const w = img.naturalWidth, h = img.naturalHeight;
    const most = sized[0] && sized[0].w > w && sized[0].w < 1000 * 1000 ? sized[0].w : 0; // a bigger "800w" exists
    const size = w && h ? ` · ${w}×${h}` + (most && most % 1000 ? ` (up to ${most} wide)` : "") : "";
    return { kind: "image", candidates, rect, label: `Picture${size}` };
  }

  function videoOf(v, rect) {
    const src = v.currentSrc || v.src || (v.querySelector("source[src]") || {}).src || "";
    const size = v.videoWidth ? ` · ${v.videoWidth}×${v.videoHeight}` : "";
    if (http(src)) return { kind: "video", url: src, rect, label: `Video${size}` };
    // streamed in pieces (blob:): the page link goes to the downloader instead
    return { kind: "link", url: location.href, rect, label: `Streamed video${size} · sends the page link` };
  }

  function describe(el) {
    if (el === document.documentElement || el === document.body) return null;
    const r = el.getBoundingClientRect();
    if (r.width < MIN_SIDE || r.height < MIN_SIDE) return null;
    if (el instanceof HTMLImageElement) return imageOf(el, r);
    if (el instanceof HTMLVideoElement) return videoOf(el, r);
    if (el instanceof HTMLIFrameElement) {
      const src = absUrl(el.src || el.getAttribute("data-src") || "");
      return http(src) && VIDEO_HOSTS.test(src) ? { kind: "link", url: src, rect: r, label: "Video player" } : null;
    }
    if (el instanceof HTMLCanvasElement) return { kind: "none", rect: r, label: "Drawn by code: can't be sent" };
    const bg = getComputedStyle(el).backgroundImage;
    if (bg && bg !== "none") {
      const urls = [...bg.matchAll(/url\(\s*(['"]?)(.*?)\1\s*\)/g)].map(m => absUrl(m[2])).filter(http);
      if (urls.length) return { kind: "image", candidates: urls.slice(0, MAX_CANDIDATES), rect: r, label: "Background picture" };
    }
    return null;
  }

  function mediaAt(x, y) {
    for (const el of document.elementsFromPoint(x, y).slice(0, 30)) {
      if (el === host) continue;
      const m = describe(el);
      if (m) return m;
    }
    return null;
  }

  /* ---------- outline, label and bar (in a closed shadow root: the page's styles can't reach it) ---------- */

  const host = document.createElement("elmntl-pick");
  host.style.cssText = "all: initial; position: fixed; inset: 0; z-index: 2147483647; pointer-events: none;";
  const ui = host.attachShadow({ mode: "closed" });
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    * { box-sizing: border-box; }
    .hl { position: fixed; display: none; border: 2px solid #a7a0ed; border-radius: 4px;
          background: rgba(167, 160, 237, .14); box-shadow: 0 0 0 1px rgba(10, 12, 16, .5);
          transition: left .08s, top .08s, width .08s, height .08s; }
    .hl.on { display: block; }
    .hl.none { border-style: dashed; border-color: #8a8f99; background: rgba(138, 143, 153, .12); }
    .hl.flash { background: rgba(167, 160, 237, .45); }
    .tag { position: absolute; left: -2px; top: -30px; white-space: nowrap; padding: 5px 9px; border-radius: 999px;
           background: rgba(10, 12, 16, .9); color: #e4e6ea; font: 500 12px/1 system-ui, "Segoe UI", sans-serif; }
    .tag.below { top: auto; bottom: -30px; }
    .none .tag { color: #b7bbc3; }
    .bar { position: fixed; left: 50%; bottom: 18px; transform: translateX(-50%); pointer-events: auto; cursor: pointer;
           display: flex; align-items: center; gap: 10px; padding: 9px 14px; border-radius: 999px;
           background: rgba(10, 12, 16, .92); box-shadow: 0 6px 24px rgba(0, 0, 0, .4); backdrop-filter: blur(6px);
           color: #b7bbc3; font: 400 12.5px/1 system-ui, "Segoe UI", sans-serif; white-space: nowrap; }
    .bar b { color: #a7a0ed; font-weight: 600; }
    .bar .key { color: #e4e6ea; padding: 3px 6px; border-radius: 5px; background: #151821; font-size: 11px; }
    .toast { position: fixed; left: 50%; bottom: 62px; transform: translateX(-50%); display: none; max-width: 70vw;
             padding: 8px 13px; border-radius: 999px; background: rgba(10, 12, 16, .92); color: #e4e6ea;
             font: 500 12.5px/1.2 system-ui, "Segoe UI", sans-serif; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .toast.on { display: block; }
    .toast.ok { background: rgba(167, 160, 237, .96); color: #0a0c10; }
    .toast.error { background: rgba(120, 24, 24, .94); }
  `);
  ui.adoptedStyleSheets = [sheet];
  const hl = document.createElement("div"); hl.className = "hl";
  const tag = document.createElement("span"); tag.className = "tag"; hl.append(tag);
  const bar = document.createElement("div"); bar.className = "bar"; bar.title = "Leave pick mode";
  const name = document.createElement("b"); name.textContent = "ELMNTL Grab";
  const hint = document.createElement("span"); hint.textContent = "Click a picture or video to send it to the board";
  const key = document.createElement("span"); key.className = "key"; key.textContent = "Esc to leave";
  bar.append(name, hint, key);
  const toastEl = document.createElement("div"); toastEl.className = "toast";
  ui.append(hl, toastEl, bar);
  document.documentElement.appendChild(host);

  // crosshair everywhere while picking (a constructed sheet: page rules can't block it)
  const cursor = new CSSStyleSheet();
  cursor.replaceSync("html.elmntl-picking, html.elmntl-picking * { cursor: crosshair !important; }");
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, cursor];
  document.documentElement.classList.add("elmntl-picking");

  let current = null, lastX = -1, lastY = -1, frame = 0, toastTimer = 0;

  function show() {
    frame = 0;
    current = lastX < 0 ? null : mediaAt(lastX, lastY);
    if (!current) { hl.classList.remove("on"); return; }
    const r = current.rect;
    hl.className = "hl on" + (current.kind === "none" ? " none" : "");
    hl.style.left = `${r.left - 2}px`; hl.style.top = `${r.top - 2}px`;
    hl.style.width = `${r.width + 4}px`; hl.style.height = `${r.height + 4}px`;
    tag.textContent = current.label;
    tag.classList.toggle("below", r.top < 34);
  }
  const later = () => { if (!frame) frame = requestAnimationFrame(show); };

  function toast(text, kind = "", ms = 0) {
    clearTimeout(toastTimer);
    toastEl.textContent = text;
    toastEl.title = text;
    toastEl.className = `toast on ${kind}`;
    if (ms) toastTimer = setTimeout(() => toastEl.classList.remove("on"), ms);
  }

  /* ---------- sending ---------- */

  const jobs = new Set();

  async function pick(m) {
    hl.classList.add("flash");
    setTimeout(() => hl.classList.remove("flash"), 250);
    toast("Sending to the board…");
    try {
      const r = await browser.runtime.sendMessage({ cmd: "pick", kind: m.kind, url: m.url, candidates: m.candidates, title: document.title });
      if (r && r.ok) { jobs.add(r.id); return; }
      toast((r && r.error) || "Couldn't send", "error", 6000);
    } catch (e) { toast(e.message, "error", 6000); }
  }

  function onJob(msg) {
    if (msg.event !== "job" || !jobs.has(msg.id)) return;
    if (msg.state === "running") toast(msg.percent ? `Sending… ${Math.round(msg.percent)}%` : "Sending to the board…");
    else if (msg.state === "done") { jobs.delete(msg.id); toast("On the board", "ok", 2500); }
    else { jobs.delete(msg.id); toast(msg.text || "Couldn't send", "error", 6000); }
  }
  browser.runtime.onMessage.addListener(onJob);

  /* ---------- the page doesn't get the clicks while picking (it would open links) ---------- */

  const onBar = (e) => e.composedPath().includes(host);
  function swallow(e) {
    if (e.button !== undefined && e.button !== 0) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }
  function onClick(e) {
    if (e.button !== 0) return;
    swallow(e);
    if (onBar(e)) { stop(); return; }
    const m = mediaAt(e.clientX, e.clientY);
    if (!m) { toast("Nothing to send here", "error", 2500); return; }
    if (m.kind === "none") { toast(m.label, "error", 4000); return; }
    pick(m);
  }
  function onKey(e) {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopImmediatePropagation();
    stop();
  }
  const onMove = (e) => { lastX = e.clientX; lastY = e.clientY; later(); };
  const onLeave = () => { lastX = lastY = -1; later(); };

  const SWALLOW = ["pointerdown", "mousedown", "pointerup", "mouseup", "dblclick", "dragstart"];
  SWALLOW.forEach(t => window.addEventListener(t, swallow, true));
  window.addEventListener("click", onClick, true);
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("pointermove", onMove, { capture: true, passive: true });
  window.addEventListener("scroll", later, { capture: true, passive: true });
  window.addEventListener("resize", later);
  document.addEventListener("pointerleave", onLeave);

  function stop() {
    SWALLOW.forEach(t => window.removeEventListener(t, swallow, true));
    window.removeEventListener("click", onClick, true);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("pointermove", onMove, { capture: true });
    window.removeEventListener("scroll", later, { capture: true });
    window.removeEventListener("resize", later);
    document.removeEventListener("pointerleave", onLeave);
    browser.runtime.onMessage.removeListener(onJob);
    if (frame) cancelAnimationFrame(frame);
    document.documentElement.classList.remove("elmntl-picking");
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter(s => s !== cursor);
    host.remove();
    delete window.__elmntlPick;
  }

  window.__elmntlPick = { stop };
  toast("Pick mode on", "", 1500);
})();
