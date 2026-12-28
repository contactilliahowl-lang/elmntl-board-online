/* Chrome build: the WebExtension 'browser' namespace maps to 'chrome' (MV3 APIs return promises) */
const browser = globalThis.browser ?? globalThis.chrome;

/* ELMNTL Grab (Chrome) - background service worker: owns the connection to the native helper,
   so downloads keep running after the popup closes. An open native port keeps the worker alive. */

const HOST = "works.elmntl.grab";
const MAX_HISTORY = 25;

let port = null;
let helper = { ok: null, info: null, error: null };
let jobs = [];               // newest first
const pending = new Map();   // request id -> resolve
let idleTimer = null;

const uid = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 7);

/* ---------------- settings & persistence ---------------- */

async function getSettings() {
  const s = await browser.storage.local.get({ folder: "", useCookies: true, quality: "full" });
  return s;
}

async function saveJobs() {
  const keep = jobs.slice(0, MAX_HISTORY).map(({ _sent, ...j }) => j);
  await browser.storage.local.set({ jobs: keep });
}

async function loadJobs() {
  const { jobs: saved } = await browser.storage.local.get({ jobs: [] });
  // anything that was running when the browser closed is gone
  jobs = saved.map(j => j.state === "running" ? { ...j, state: "error", text: "Interrupted (browser closed)" } : j);
}

/* ---------------- native port ---------------- */

function getPort() {
  if (port) return port;
  try {
    port = browser.runtime.connectNative(HOST);
  } catch (e) {
    helper = { ok: false, info: null, error: String(e) };
    port = null;
    return null;
  }
  port.onMessage.addListener(onHostMessage);
  port.onDisconnect.addListener(p => {
    const le = browser.runtime.lastError;
    const err = (p && p.error && p.error.message) || (le && le.message) || "Helper stopped";
    port = null;
    let changed = false;
    for (const j of jobs) {
      if (j.state === "running") { j.state = "error"; j.text = err; changed = true; }
    }
    for (const [, resolve] of pending) resolve({ type: "error", message: err });
    pending.clear();
    if (helper.ok !== true || changed) helper = { ok: false, info: null, error: err };
    if (changed) saveJobs();
    broadcast();
  });
  return port;
}

function post(msg) {
  const p = getPort();
  if (!p) throw new Error(helper.error || "Helper not installed");
  p.postMessage(msg);
  scheduleIdle();
}

function request(msg, timeoutMs = 20000) {
  return new Promise(resolve => {
    const id = msg.id || uid();
    pending.set(id, resolve);
    try { post({ ...msg, id }); }
    catch (e) { pending.delete(id); resolve({ type: "error", message: e.message }); return; }
    if (timeoutMs) setTimeout(() => {
      if (pending.has(id)) { pending.delete(id); resolve({ type: "error", message: "Helper did not answer" }); }
    }, timeoutMs);
  });
}

// close the helper process when nothing is happening for a while
function scheduleIdle() {
  clearTimeout(idleTimer);
  idleTimer = setTimeout(() => {
    const busy = jobs.some(j => j.state === "running") || pending.size > 0;
    if (!busy && port) { try { port.disconnect(); } catch (e) {} port = null; }
    else if (busy) scheduleIdle();
  }, 120000);
}

function onHostMessage(msg) {
  if (pending.has(msg.id) && ["pong", "folder_picked", "updated"].includes(msg.type)) {
    const resolve = pending.get(msg.id);
    pending.delete(msg.id);
    resolve(msg);
  }
  if (msg.type === "pong") helper = { ok: true, info: msg, error: null };

  const job = jobs.find(j => j.id === msg.id);
  if (!job) { broadcast(); return; }

  switch (msg.type) {
    case "status":
      job.text = msg.text; break;
    case "progress":
      job.percent = msg.percent; job.text = msg.text ? `${msg.percent.toFixed(0)}%  ·  ${msg.text}` : `${msg.percent.toFixed(0)}%`;
      break;
    case "done":
      job.state = "done"; job.percent = 100; job.files = msg.files || []; job.folder = msg.folder;
      job.platform = msg.platform || job.platform;
      if (msg.board) { job.text = "Sent to the board"; saveJobs(); break; } // the board downloads and shows it
      job.text = `${job.files.length} file${job.files.length === 1 ? "" : "s"} saved` + (msg.warning ? ` · ${msg.warning}` : "");
      notify(`Saved from ${job.platform}`, job.text);
      saveJobs(); break;
    case "error":
      if (job.state !== "cancelled") {
        job.state = "error"; job.text = msg.message || "Failed";
        if (/Unknown action board/.test(job.text)) job.text = "Update ELMNTL Board, open it once and restart the browser";
        notify(`Couldn't grab from ${job.platform}`, job.text);
      }
      saveJobs(); break;
  }
  updateBadge();
  broadcast();
}

/* ---------------- logins ----------------
   Sites like Instagram and X only serve media to logged-in users. The browser's own cookie jar
   is read here (works in Chrome, Helium, Edge, Brave... with no OS-level cookie access needed)
   and handed to the local helper for this one download; the helper deletes them afterwards. */

function baseDomain(host) {
  if (/^[\d.]+$/.test(host) || host.includes(":")) return host; // IP addresses stay as they are
  const parts = host.replace(/^www\./, "").split(".");
  const two = parts.slice(-2).join(".");
  // keep three labels for things like pinterest.co.uk / bbc.co.uk
  return /^(co|com|org|net|ac|gov)\.[a-z]{2}$/.test(two) && parts.length > 2 ? parts.slice(-3).join(".") : two;
}

const SISTER_DOMAINS = { "x.com": ["twitter.com"], "twitter.com": ["x.com"], "instagram.com": ["facebook.com"],
                         "threads.net": ["instagram.com"], "threads.com": ["instagram.com"], "youtu.be": ["youtube.com"],
                         "pin.it": ["pinterest.com"], "redd.it": ["reddit.com"], "fb.watch": ["facebook.com"] };

async function cookiesFor(urls) {
  const s = await getSettings();
  if (!s.useCookies || !browser.cookies) return null;
  const domains = new Set();
  for (const u of urls) {
    try {
      const d = baseDomain(new URL(u).hostname);
      domains.add(d);
      (SISTER_DOMAINS[d] || []).forEach(x => domains.add(x));
    } catch (e) {}
  }
  const out = [];
  for (const domain of domains) {
    try {
      const list = await browser.cookies.getAll({ domain });
      for (const c of list) out.push({ domain: c.domain, hostOnly: c.hostOnly, path: c.path, secure: c.secure,
                                       expires: Math.round(c.expirationDate || 0), name: c.name, value: c.value });
    } catch (e) {}
  }
  return out.length ? out : null;
}

/* ---------------- jobs ---------------- */

const PLATFORM_NAMES = [
  ["youtu", "YouTube"], ["tiktok", "TikTok"], ["instagram", "Instagram"], ["twitter", "X"],
  ["x.com", "X"], ["pinterest", "Pinterest"], ["pin.it", "Pinterest"], ["vimeo", "Vimeo"],
  ["reddit", "Reddit"], ["artstation", "ArtStation"], ["behance", "Behance"], ["facebook", "Facebook"],
  ["threads", "Threads"], ["bsky", "Bluesky"], ["tumblr", "Tumblr"], ["twitch", "Twitch"],
  ["dribbble", "Dribbble"], ["deviantart", "DeviantArt"]
];

function platformOf(url) {
  let host = "";
  try { host = new URL(url).hostname.replace(/^www\./, ""); } catch (e) {}
  for (const [frag, name] of PLATFORM_NAMES) if (host.includes(frag)) return name;
  return host || "Link";
}

// (Instagram, X, Pinterest buttons: only their own posts.)
const POST_LINK = /^https:\/\/(www\.)?(instagram\.com\/(p|reel|tv)\/[\w-]+\/?|(x|twitter)\.com\/\w+\/status\/\d+|([a-z]{2,3}\.)?pinterest\.[a-z.]{2,6}\/pin\/[\w-]+\/?)$/i;

async function startDownload(url, quality, tabId = null) {
  url = (url || "").trim();
  if (!/^https?:\/\//i.test(url)) return { ok: false, error: "That doesn't look like a link" };
  const s = await getSettings();
  // "board": downloaded here (with the browser's logins), then handed to ELMNTL Board
  const board = quality === "board";
  if (board) quality = "full";
  const job = {
    id: uid(), url, quality: quality || s.quality, platform: platformOf(url),
    state: "running", percent: 0, text: "Starting…", files: [], folder: "", createdAt: Date.now(), tabId, board
  };
  jobs.unshift(job);
  try {
    const cookies = await cookiesFor([url]);
    post({ action: "download", id: job.id, url, quality: job.quality, folder: s.folder, useCookies: s.useCookies,
           browser: "chrome", cookies, board, title: "" });
  } catch (e) {
    job.state = "error"; job.text = e.message;
  }
  updateBadge();
  saveJobs();
  broadcast();
  return { ok: true, id: job.id };
}

async function startMedia(page, title, media, quality, tabId) {
  if (!media || !media.length) return { ok: false, error: "Nothing to download" };
  if (!/^https?:\/\//i.test(String(page || ""))) return { ok: false, error: "Invalid page URL" };
  const safeMedia = media.filter(m => {
    if (!m || typeof m !== "object") return false;
    if (m.url && !/^https?:\/\//i.test(String(m.url))) return false;
    if (m.referer && !/^https?:\/\//i.test(String(m.referer))) return false;
    if (Array.isArray(m.candidates) && !m.candidates.every(u => /^https?:\/\//i.test(String(u)))) return false;
    return true;
  });
  if (!safeMedia.length) return { ok: false, error: "Nothing valid to download" };
  media = safeMedia;
  const s = await getSettings();
  const job = {
    id: uid(), url: page, title, quality: quality || s.quality, platform: platformOf(page),
    state: "running", percent: 0, text: media.length > 1 ? `Starting ${media.length} items…` : "Starting…",
    files: [], folder: "", createdAt: Date.now(), tabId, media
  };
  jobs.unshift(job);
  try {
    if (job.quality === "board") {
      post({ action: "board", id: job.id, url: page, title, media, platform: job.platform });
      updateBadge(); saveJobs(); broadcast();
      return { ok: true, id: job.id };
    }
    const cookies = await cookiesFor([page, ...media.filter(m => m.url).map(m => m.url)]);
    post({ action: "media", id: job.id, url: page, title, media, platform: job.platform,
           quality: job.quality, folder: s.folder, useCookies: s.useCookies, browser: "chrome", cookies });
  } catch (e) {
    job.state = "error"; job.text = e.message;
  }
  updateBadge(); saveJobs(); broadcast();
  return { ok: true, id: job.id };
}

/* ---------------- copy a picture ----------------
   The page's buttons ask for a picture as PNG (the only picture type the clipboard takes).
   Fetched here, not in the page: the extension may read any site (host_permissions), the page
   may not read other sites' pictures. Biggest version first; the first one that loads wins. */

const COPY_MAX_BYTES = 40 * 1024 * 1024;   // one downloaded picture
const COPY_MAX_PIXELS = 50e6;              // bigger ones are scaled down to this
const COPY_MAX_PNG = 48 * 1024 * 1024;     // what goes back to the page (messages stop at 64 MB)

async function readCapped(resp, max) {
  const len = Number(resp.headers.get("content-length") || 0);
  if (len > max) throw new Error("Picture too big");
  const reader = resp.body.getReader();
  const parts = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > max) { try { reader.cancel(); } catch (e) {} throw new Error("Picture too big"); }
    parts.push(value);
  }
  return new Blob(parts);
}

function toBase64(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

async function copyImage(candidates) {
  const list = (Array.isArray(candidates) ? candidates : [])
    .filter(u => typeof u === "string" && u.length < 4096 && /^https?:\/\//i.test(u)).slice(0, 24);
  if (!list.length) return { ok: false, error: "No picture found" };
  let why = "The site doesn't let the picture be read";
  for (const url of list) {
    try {
      const resp = await fetch(url, { credentials: "include", cache: "force-cache" });
      if (!resp.ok) { why = "The site doesn't let the picture be read"; continue; }
      const bmp = await createImageBitmap(await readCapped(resp, COPY_MAX_BYTES));
      const scale = Math.min(1, Math.sqrt(COPY_MAX_PIXELS / (bmp.width * bmp.height)));
      const w = Math.max(1, Math.round(bmp.width * scale)), h = Math.max(1, Math.round(bmp.height * scale));
      const canvas = new OffscreenCanvas(w, h);
      canvas.getContext("2d").drawImage(bmp, 0, 0, w, h);
      bmp.close();
      const png = await canvas.convertToBlob({ type: "image/png" });
      if (png.size > COPY_MAX_PNG) { why = "Picture too big to copy"; continue; }
      return { ok: true, data: toBase64(new Uint8Array(await png.arrayBuffer())), width: w, height: h };
    } catch (e) {
      why = /too big/.test(e.message) ? "Picture too big to copy" : "The site doesn't let the picture be read";
    }
  }
  return { ok: false, error: why };
}

/* ---------------- pick mode (experimental) ----------------
   content/picker.js is put into the page on request (popup button or Alt+Shift+P): any picture
   or video there can be clicked and sent to the board. Its clicks come back here as "pick". */

const EMBED_PLAYERS = /^https:\/\/([\w-]+\.)*(player\.vimeo\.com|vimeo\.com|youtube\.com|youtube-nocookie\.com|youtu\.be|dailymotion\.com|wistia\.(com|net)|streamable\.com|loom\.com)\//i;
const isHttp = (u) => typeof u === "string" && u.length < 4096 && /^https?:\/\//i.test(u);

async function startPickMode(tab) {
  if (!tab || !/^https?:\/\//i.test(tab.url || "")) return { ok: false, error: "Pick mode works on web pages only" };
  try {
    await browser.scripting.executeScript({ target: { tabId: tab.id }, files: ["content/picker.js"] });
    return { ok: true };
  } catch (e) {
    return { ok: false, error: "This page doesn't let extensions in" };
  }
}

async function startPick(msg, tab) {
  const page = tab && tab.url;
  if (!isHttp(page)) return { ok: false, error: "Not a web page" };
  const title = (String(msg.title || "").trim().slice(0, 90)) || platformOf(page);
  if (msg.kind === "image") {
    const candidates = (Array.isArray(msg.candidates) ? msg.candidates : []).filter(isHttp).slice(0, 24);
    if (!candidates.length) return { ok: false, error: "No picture link found" };
    return startMedia(page, title, [{ kind: "image", index: 1, candidates, referer: page }], "board", tab.id);
  }
  if (msg.kind === "video") {
    if (!isHttp(msg.url)) return { ok: false, error: "No video link found" };
    return startMedia(page, title, [{ kind: "video", index: 1, url: msg.url, referer: page }], "board", tab.id);
  }
  if (msg.kind === "link") {
    // streamed videos: the page itself, or a known video player embedded in it
    if (msg.url !== page && !EMBED_PLAYERS.test(String(msg.url))) return { ok: false, error: "Not a video link" };
    return startDownload(msg.url, "board", tab.id);
  }
  return { ok: false, error: "Nothing to send" };
}

function updateBadge() {
  const n = jobs.filter(j => j.state === "running").length;
  browser.action.setBadgeText({ text: n ? String(n) : "" });
  browser.action.setBadgeBackgroundColor({ color: "#A7A0ED" });
  if (browser.action.setBadgeTextColor) browser.action.setBadgeTextColor({ color: "#0A0C10" });
}

function notify(title, message) {
  browser.notifications.create({
    type: "basic", iconUrl: browser.runtime.getURL("icons/icon-96.png"), title, message: message || ""
  }).catch(() => {});
}

function broadcast() {
  browser.runtime.sendMessage({ event: "state", jobs, helper }).catch(() => {});
  // page buttons (Behance) follow their own jobs
  for (const j of jobs) {
    if (j.tabId == null) continue;
    const key = `${j.state}|${Math.round(j.percent || 0)}`;
    if (j._sent === key) continue;
    j._sent = key;
    browser.tabs.sendMessage(j.tabId, { event: "job", id: j.id, state: j.state, percent: j.percent || 0, text: j.text })
      .catch(() => {});
  }
}

/* ---------------- popup API ---------------- */

browser.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || !msg.cmd) return false;
  ready.then(() => handleMessage(msg, sender)).then(sendResponse, (e) => sendResponse({ ok: false, error: String(e && e.message || e) }));
  return true; // keep the channel open for the async answer
});

async function handleMessage(msg, sender) {
  // Content scripts (tabs) may only submit picked page media or read quality preference;
  // privileged native-host commands (openFolder, reveal, pickFolder, update, etc.) are popup-only.
  const fromContentScript = Boolean(sender && sender.tab);
  if (fromContentScript && !["media", "post", "copyImage", "pick", "getQuality"].includes(msg.cmd)) {
    return { ok: false, error: "Unauthorized sender" };
  }
  switch (msg.cmd) {
    case "copyImage":
      return copyImage(msg.candidates);
    case "pick":
      return startPick(msg, sender.tab);
    case "pickMode": {
      const [tab] = await browser.tabs.query({ active: true, lastFocusedWindow: true });
      return startPickMode(tab);
    }
    case "media":
      return startMedia(msg.page, msg.title, msg.media, msg.quality, sender.tab ? sender.tab.id : null);
    case "post": {
      const url = String(msg.url || "");
      if (!POST_LINK.test(url)) return { ok: false, error: "Not a post link" };
      const q = ["full", "half", "board"].includes(msg.quality) ? msg.quality : "full";
      return startDownload(url, q, sender.tab ? sender.tab.id : null);
    }
    case "getQuality":
      return (await getSettings()).quality;
    case "getState":
      return { jobs, helper, settings: await getSettings() };
    case "ping": {
      const r = await request({ action: "ping" }, 30000);
      if (r.type !== "pong") helper = { ok: false, info: null, error: r.message };
      broadcast();
      return helper;
    }
    case "download":
      return startDownload(msg.url, msg.quality);
    case "cancel": {
      const job = jobs.find(j => j.id === msg.id);
      if (job && job.state === "running") {
        job.state = "cancelled"; job.text = "Cancelled";
        try { post({ action: "cancel", id: job.id }); } catch (e) {}
        updateBadge(); saveJobs(); broadcast();
      }
      return true;
    }
    case "retry": {
      const job = jobs.find(j => j.id === msg.id);
      if (job) {
        jobs = jobs.filter(j => j !== job);
        if (job.media) return startMedia(job.url, job.title, job.media, job.quality, job.tabId);
        return startDownload(job.url, job.board ? "board" : job.quality, job.tabId);
      }
      return false;
    }
    case "reveal":
      try { post({ action: "reveal", path: msg.path }); } catch (e) {}
      return true;
    case "openFolder": {
      const s = await getSettings();
      try { post({ action: "open_folder", path: msg.path || s.folder || "" }); } catch (e) {}
      return true;
    }
    case "pickFolder": {
      const s = await getSettings();
      const r = await request({ action: "pick_folder", current: s.folder }, 0);
      if (r.type === "folder_picked" && r.path) {
        await browser.storage.local.set({ folder: r.path });
        notify("Download folder set", r.path);
      }
      return r.path || null;
    }
    case "update": {
      const r = await request({ action: "update" }, 600000);
      if (r.type === "updated") {
        helper.info = { ...(helper.info || {}), ytdlp: r.ytdlp, gallerydl: r.gallerydl };
        notify(r.ok ? "Engines updated" : "Update failed", r.ok ? `yt-dlp ${r.ytdlp} · gallery-dl ${r.gallerydl}` : r.message);
      }
      broadcast();
      return r;
    }
    case "clear":
      jobs = jobs.filter(j => j.state === "running");
      saveJobs(); broadcast();
      return true;
  }
}

/* ---------------- right-click menu ---------------- */

function setupMenus() {
  browser.contextMenus.removeAll().then(() => {
    const contexts = ["link", "image", "video", "page", "selection"];
    browser.contextMenus.create({ id: "grab-root", title: "ELMNTL Grab", contexts });
    browser.contextMenus.create({ id: "grab-full", parentId: "grab-root", title: "Download — original quality", contexts });
    browser.contextMenus.create({ id: "grab-half", parentId: "grab-root", title: "Download — half quality", contexts });
  });
}

browser.contextMenus.onClicked.addListener(async (info) => {
  await ready;
  if (!info.menuItemId.startsWith("grab-") || info.menuItemId === "grab-root") return;
  const quality = info.menuItemId === "grab-half" ? "half" : "full";
  const sel = (info.selectionText || "").trim();
  // prefer the post link over the (compressed) image src
  const url = (/^https?:\/\//.test(sel) && sel) || info.linkUrl || info.pageUrl;
  startDownload(url, quality);
});

/* ---------------- boot ---------------- */

const ready = loadJobs().then(() => { updateBadge(); });
browser.runtime.onInstalled.addListener(setupMenus);
browser.commands.onCommand.addListener((command, tab) => { if (command === "pick-mode") startPickMode(tab); });
browser.runtime.onStartup.addListener(setupMenus);
