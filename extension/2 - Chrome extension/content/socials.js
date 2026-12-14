/* ELMNTL Grab - Instagram, X and Pinterest: the same three buttons as on Behance (download,
   half quality, send to ELMNTL Board) over the media of a post while the mouse is on it.
   They float above the page (fixed, in <body>) instead of going into the site's own layout,
   which these apps rebuild all the time; a button downloads the whole post by its link. */

(() => {
  const browser = globalThis.browser ?? globalThis.chrome;
  if (window.__elmntlSocials) return;
  window.__elmntlSocials = true;

  const MIN_SIDE = 140; // avatars, icons and emoji stay without buttons
  const host = location.hostname.replace(/^www\./, "");
  const site = /instagram\.com$/.test(host) ? "instagram"
    : /(^|\.)(x|twitter)\.com$/.test(host) ? "x"
    : /pinterest\./.test(host) ? "pinterest" : null;
  if (!site) return;

  /* ---------- the post a picture or video belongs to ---------- */

  const abs = (href) => { try { return new URL(href, location.origin); } catch (e) { return null; } };
  const here = () => new URL(location.href);

  function instagramPost(el) {
    const tidy = (u) => {
      const m = u && u.pathname.match(/^\/(?:[^/]+\/)?(p|reel|reels|tv)\/([\w-]+)/);
      return m ? `${location.origin}/${m[1] === "reels" ? "reel" : m[1]}/${m[2]}/` : null;
    };
    const a = el.closest('a[href*="/p/"], a[href*="/reel/"], a[href*="/reels/"], a[href*="/tv/"]');
    if (a) return tidy(abs(a.getAttribute("href")));
    const box = el.closest("article") || el.closest('[role="dialog"]');
    if (box) {
      const link = box.querySelector('a[href*="/p/"] time, a[href*="/reel/"] time')?.closest("a")
        || box.querySelector('a[href*="/p/"], a[href*="/reel/"]');
      if (link) return tidy(abs(link.getAttribute("href")));
    }
    return el.closest('main, [role="dialog"]') ? tidy(here()) : null;
  }

  function xPost(el) {
    const tidy = (u) => {
      const m = u && u.pathname.match(/^\/([\w]+)\/status\/(\d+)/);
      return m ? `https://x.com/${m[1]}/status/${m[2]}` : null;
    };
    const media = el.closest('[data-testid="tweetPhoto"], [data-testid="videoPlayer"], [data-testid="videoComponent"], [data-testid="card.layoutLarge.media"]');
    const modal = el.closest('[aria-modal="true"]');
    if (!media && !modal) return null;
    const a = el.closest('a[href*="/status/"]');
    if (a) return tidy(abs(a.getAttribute("href")));
    const tweet = el.closest('article[data-testid="tweet"], article');
    const t = tweet && tweet.querySelector('a[href*="/status/"] time');
    if (t) return tidy(abs(t.closest("a").getAttribute("href")));
    return tidy(here());
  }

  function pinterestPost(el) {
    const tidy = (u) => {
      const m = u && u.pathname.match(/^\/pin\/([\w-]+)/);
      return m ? `${location.origin}/pin/${m[1]}/` : null;
    };
    const a = el.closest('a[href*="/pin/"]');
    if (a) return tidy(abs(a.getAttribute("href")));
    return tidy(here());
  }

  const postOf = { instagram: instagramPost, x: xPost, pinterest: pinterestPost }[site];

  /* ---------- the buttons ---------- */

  const SVG_NS = "http://www.w3.org/2000/svg";
  const PATHS = {
    down: ["M12 4v11m0 0l-4.5-4.5M12 15l4.5-4.5M5 19.5h14", "2.2"],
    board: ["M7 17L17 7M8.5 7H17v8.5", "2.2"],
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
  function setMain(box, { ic, label, pct }) {
    const main = box.querySelector(".elmntl-main");
    main.replaceChildren();
    if (ic) main.appendChild(icon(ic));
    if (label) main.appendChild(span("elmntl-label", label));
    if (pct != null) main.appendChild(span("elmntl-pct", pct));
  }

  const boxes = new Map();   // media element -> its buttons
  const jobs = new Map();    // job id -> buttons
  let shown = null;          // the media element the mouse is on

  function makeBox(el) {
    const box = document.createElement("div");
    box.className = "elmntl-dl elmntl-float";
    const main = document.createElement("button");
    main.type = "button"; main.className = "elmntl-main"; main.dataset.quality = "full"; main.title = "Download the post in original quality";
    const half = document.createElement("button");
    half.type = "button"; half.className = "elmntl-half"; half.dataset.quality = "half"; half.title = "Download half quality"; half.textContent = "½";
    const board = document.createElement("button");
    board.type = "button"; board.className = "elmntl-board"; board.dataset.quality = "board"; board.title = "Send to ELMNTL Board";
    board.appendChild(icon("board"));
    box.append(main, half, board);
    setMain(box, { ic: "down" });
    document.body.appendChild(box);
    boxes.set(el, box);
    return box;
  }

  function place(el, box) {
    const r = el.getBoundingClientRect();
    const top = Math.max(r.top, 0) + 12;
    box.style.top = `${Math.min(top, window.innerHeight - 44)}px`;
    box.style.left = `${Math.max(r.right - 12 - box.offsetWidth, r.left + 12)}px`;
  }

  // keep the busy ones (and the one under the mouse) on their media; drop the rest
  function refresh() {
    for (const [el, box] of boxes) {
      const busy = box.dataset.state;
      const r = el.getBoundingClientRect();
      const visible = el.isConnected && r.bottom > 0 && r.top < window.innerHeight;
      if (el === shown || (busy && visible)) {
        box.classList.add("elmntl-on");
        place(el, box);
      } else if (!busy || !el.isConnected) {
        box.remove();
        boxes.delete(el);
      } else {
        box.classList.remove("elmntl-on");
      }
    }
  }

  function eligible(el) {
    if (!el || !(el instanceof HTMLImageElement || el instanceof HTMLVideoElement)) return false;
    const r = el.getBoundingClientRect();
    return r.width >= MIN_SIDE && r.height >= MIN_SIDE;
  }

  // the picture under the mouse, also beneath the see-through layers these sites put over them
  let lastX = -1, lastY = -1, frame = 0;
  function look() {
    frame = 0;
    const stack = document.elementsFromPoint(lastX, lastY);
    if (stack[0] && stack[0].closest && stack[0].closest(".elmntl-float")) return; // on our buttons
    const el = stack.find(eligible) || null;
    const next = el && postOf(el) ? el : null;
    if (next !== shown) {
      shown = next;
      if (shown && !boxes.has(shown)) makeBox(shown);
    }
    refresh();
  }
  window.addEventListener("pointermove", (e) => {
    lastX = e.clientX; lastY = e.clientY;
    if (!frame) frame = requestAnimationFrame(look);
  }, { passive: true });
  window.addEventListener("scroll", () => { if (!frame) frame = requestAnimationFrame(look); }, { passive: true, capture: true });
  window.addEventListener("resize", () => refresh());
  document.addEventListener("pointerleave", () => { shown = null; refresh(); });

  /* ---------- clicks: caught before the site sees them (it would open the post) ---------- */

  const ourButton = (e) => {
    const t = e.target && e.target.nodeType === 1 ? e.target : e.target && e.target.parentElement;
    return t && t.closest ? t.closest(".elmntl-float button") : null;
  };
  ["pointerdown", "mousedown", "pointerup", "mouseup", "touchstart", "touchend", "dblclick", "auxclick"].forEach(type =>
    window.addEventListener(type, (e) => { if (ourButton(e)) e.stopImmediatePropagation(); }, true));
  window.addEventListener("click", (e) => {
    const b = ourButton(e);
    if (!b) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    const box = b.closest(".elmntl-float");
    if (box.dataset.state === "running") return;
    const el = [...boxes].find(([, x]) => x === box)?.[0];
    const url = el && postOf(el);
    if (url) send(url, b.dataset.quality, box);
  }, true);

  async function send(url, quality, box) {
    box.dataset.state = "running";
    box.dataset.sent = quality;
    setMain(box, { pct: "…" });
    try {
      const r = await browser.runtime.sendMessage({ cmd: "post", url, quality });
      if (r && r.ok) { jobs.set(r.id, box); return; }
      fail(box, (r && r.error) || "Couldn't start");
    } catch (e) { fail(box, e.message); }
  }

  function fail(box, msg) {
    box.dataset.state = "error";
    box.title = msg;
    setMain(box, { pct: "!" });
    later(box);
  }

  // a finished one shows its tick a while, then goes like the others
  function later(box) {
    setTimeout(() => { if (box.dataset.state !== "running") { delete box.dataset.state; box.title = ""; setMain(box, { ic: "down" }); refresh(); } }, 6000);
  }

  browser.runtime.onMessage.addListener((msg) => {
    if (msg.event !== "job") return;
    const box = jobs.get(msg.id);
    if (!box) return;
    box.dataset.state = msg.state;
    if (msg.state === "running") {
      setMain(box, { pct: msg.percent ? Math.round(msg.percent) + "%" : "…" });
    } else if (msg.state === "done") {
      setMain(box, { ic: "check" });
      box.title = msg.text || "Saved";
      jobs.delete(msg.id);
      later(box);
    } else {
      fail(box, msg.text || "Failed");
      jobs.delete(msg.id);
    }
    refresh();
  });
})();
