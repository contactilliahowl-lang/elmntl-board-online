/* Chrome build: the WebExtension 'browser' namespace maps to 'chrome' (MV3 APIs return promises) */
const browser = globalThis.browser ?? globalThis.chrome;

/* ELMNTL Grab - popup */

const $ = (id) => document.getElementById(id);
const send = (msg) => browser.runtime.sendMessage(msg);

let quality = "full";
let settings = {};

const PLATFORMS = [
  ["youtu", "YouTube"], ["tiktok", "TikTok"], ["instagram", "Instagram"], ["twitter", "X"],
  ["x.com", "X"], ["pinterest", "Pinterest"], ["pin.it", "Pinterest"], ["vimeo", "Vimeo"],
  ["reddit", "Reddit"], ["artstation", "ArtStation"], ["behance", "Behance"], ["facebook", "Facebook"],
  ["threads", "Threads"], ["bsky", "Bluesky"], ["tumblr", "Tumblr"], ["twitch", "Twitch"],
  ["dribbble", "Dribbble"], ["deviantart", "DeviantArt"]
];

function platformOf(url) {
  try {
    const u = new URL(url);
    if (!/^https?:$/.test(u.protocol)) return null;
    const host = u.hostname.replace(/^www\./, "");
    for (const [frag, name] of PLATFORMS) if (host.includes(frag)) return name;
    return host;
  } catch (e) { return null; }
}

const isKnown = (url) => {
  const p = platformOf(url);
  return p && PLATFORMS.some(([, n]) => n === p);
};

/* ---------------- UI pieces ---------------- */

function setQuality(q) {
  quality = q;
  document.querySelectorAll(".seg button").forEach(b => b.setAttribute("aria-checked", String(b.dataset.q === q)));
  browser.storage.local.set({ quality: q });
}

function updateDetected() {
  const p = platformOf($("url").value.trim());
  $("goBtn").disabled = !p;
}

function renderHelper(helper) {
  const el = $("helper");
  el.classList.toggle("ok", helper.ok === true);
  el.classList.toggle("bad", helper.ok === false);
  $("helperText").textContent = helper.ok === true ? "ready" : helper.ok === false ? "no helper" : "checking…";
  $("setup").classList.toggle("hidden", helper.ok !== false);
  $("setupErr").textContent = helper.ok === false && helper.error ? helper.error : "";
  const i = helper.info;
  $("versions").textContent = i ? `yt-dlp ${i.ytdlp || "?"} · gdl ${(i.gallerydl || "?").replace(/^gallery-dl\s*/, "")}${i.ffmpeg ? "" : " · no ffmpeg"}` : "";
  $("updateBtn").classList.toggle("hidden", helper.ok !== true);
  if (i && !settings.folder) setFolderLabel(i.defaultFolder);
}

function setFolderLabel(path) {
  // direction: rtl in CSS keeps the end of long paths visible; the LRM keeps punctuation in place
  $("folder").textContent = "‎" + (path || "Downloads/ELMNTL Grabs") + "‎";
  $("folder").title = path || "";
}

function renderJobs(jobs) {
  const ul = $("jobs");
  ul.innerHTML = "";
  $("empty").classList.toggle("hidden", jobs.length > 0);
  $("clearBtn").classList.toggle("hidden", !jobs.some(j => j.state !== "running"));

  for (const j of jobs) {
    const li = document.createElement("li");
    li.className = `job ${j.state}` + (j.state === "running" && !j.percent ? " indeterminate" : "");

    const top = document.createElement("div");
    top.className = "job-top";
    const tag = document.createElement("span"); tag.className = "tag"; tag.textContent = j.platform;
    const q = document.createElement("span"); q.className = "tag q"; q.textContent = j.quality === "half" ? "½" : j.quality === "board" ? "board" : "full";
    const url = document.createElement("span"); url.className = "job-url"; url.textContent = j.url.replace(/^https?:\/\/(www\.)?/, ""); url.title = j.url;
    top.append(tag, q, url);

    const bar = document.createElement("div"); bar.className = "bar";
    const fill = document.createElement("i"); fill.style.width = `${j.percent || 0}%`; bar.append(fill);

    const bottom = document.createElement("div"); bottom.className = "job-bottom";
    const text = document.createElement("span"); text.className = "job-text"; text.textContent = j.text || ""; text.title = j.text || "";
    bottom.append(text);

    const action = (label, fn) => {
      const b = document.createElement("button"); b.className = "link"; b.type = "button"; b.textContent = label;
      b.addEventListener("click", fn); bottom.append(b);
    };
    if (j.state === "running") action("Cancel", () => send({ cmd: "cancel", id: j.id }));
    if (j.state === "done" && j.files && j.files.length) action("Show", () => send({ cmd: "reveal", path: j.files[0] }));
    if (j.state === "error" || j.state === "cancelled") action("Retry", () => send({ cmd: "retry", id: j.id }));

    li.append(top, bar, bottom);
    ul.append(li);
  }
}

/* ---------------- actions ---------------- */

async function go() {
  const url = $("url").value.trim();
  $("msg").textContent = "";
  const r = await send({ cmd: "download", url, quality });
  if (!r || !r.ok) { $("msg").textContent = (r && r.error) || "Couldn't start"; return; }
  $("url").value = "";
  updateDetected();
}

async function readClipboardUrl() {
  try {
    const t = (await navigator.clipboard.readText()).trim();
    return /^https?:\/\/\S+$/i.test(t) ? t : null;
  } catch (e) { return null; }
}

async function currentTabUrl() {
  try {
    const [tab] = await browser.tabs.query({ active: true, currentWindow: true });
    return tab && /^https?:\/\//.test(tab.url || "") ? tab.url : null;
  } catch (e) { return null; }
}

async function pickMode() {
  $("msg").textContent = "";
  const r = await send({ cmd: "pickMode" });
  if (r && r.ok) window.close();
  else $("msg").textContent = (r && r.error) || "Couldn't start pick mode";
}

/* ---------------- init ---------------- */

async function init() {
  const state = await send({ cmd: "getState" });
  settings = state.settings;
  setQuality(settings.quality || "full");
  $("cookies").checked = settings.useCookies !== false;
  setFolderLabel(settings.folder);
  renderJobs(state.jobs);
  renderHelper(state.helper);

  // prefill: a post open in this tab wins, otherwise a link in the clipboard
  const tabUrl = await currentTabUrl();
  const clip = await readClipboardUrl();
  let prefill = null;
  if (tabUrl && isKnown(tabUrl) && new URL(tabUrl).pathname.length > 1) prefill = tabUrl;
  else if (clip) prefill = clip;
  else if (tabUrl && isKnown(tabUrl)) prefill = tabUrl;
  if (prefill) $("url").value = prefill;
  updateDetected();
  $("url").focus();
  $("url").select();

  send({ cmd: "ping" }).then(renderHelper);
}

document.querySelectorAll(".seg button").forEach(b => b.addEventListener("click", () => setQuality(b.dataset.q)));
$("url").addEventListener("input", updateDetected);
$("url").addEventListener("keydown", (e) => { if (e.key === "Enter" && !$("goBtn").disabled) go(); });
$("goBtn").addEventListener("click", go);
$("pickBtn").addEventListener("click", pickMode);
$("clearBtn").addEventListener("click", () => send({ cmd: "clear" }));
$("openFolder").addEventListener("click", () => send({ cmd: "openFolder" }));
$("changeFolder").addEventListener("click", () => send({ cmd: "pickFolder" })); // popup may close when the dialog opens - that's fine
$("cookies").addEventListener("change", (e) => browser.storage.local.set({ useCookies: e.target.checked }));
$("updateBtn").addEventListener("click", (e) => { e.target.textContent = "Updating…"; send({ cmd: "update" }); });
$("recheckBtn").addEventListener("click", () => { $("helperText").textContent = "checking…"; send({ cmd: "ping" }).then(renderHelper); });

browser.runtime.onMessage.addListener((msg) => {
  if (msg.event === "state") { renderJobs(msg.jobs); renderHelper(msg.helper); }
});
browser.storage.onChanged.addListener((ch) => {
  if (ch.folder) { settings.folder = ch.folder.newValue; setFolderLabel(settings.folder); }
});

init();
