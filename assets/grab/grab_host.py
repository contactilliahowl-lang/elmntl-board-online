#!/usr/bin/env python3
"""
ELMNTL Grab - native helper.

The browser extension can't download from Instagram / X / YouTube itself,
so it sends the link here (via Firefox/Zen "native messaging"), and this
script runs yt-dlp (video) and gallery-dl (photos / mixed posts).

Protocol: each message is a 4-byte little-endian length + UTF-8 JSON,
on stdin (from browser) and stdout (to browser). Nothing else may be
printed to stdout.
"""

import json
import os
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
import traceback
from pathlib import Path
from urllib.parse import urlparse

VERSION = "1.8.2"
HERE = Path(__file__).resolve().parent
LOG_FILE = HERE / "grab_host.log"
COOKIE_DIR = HERE / ".cookies"

IS_WIN = sys.platform.startswith("win")
IS_MAC = sys.platform == "darwin"
PY = [sys.executable, "-X", "utf8"]  # (the app's own Python ignores PYTHONUTF8)

# --------------------------------------------------------------------------
# messaging
# --------------------------------------------------------------------------

_out_lock = threading.Lock()


def log(*parts):
    try:
        with open(LOG_FILE, "a", encoding="utf-8") as f:
            f.write(time.strftime("%Y-%m-%d %H:%M:%S ") + " ".join(str(p) for p in parts) + "\n")
    except Exception:
        pass


def send(msg):
    data = json.dumps(msg, ensure_ascii=False).encode("utf-8")
    with _out_lock:
        sys.stdout.buffer.write(struct.pack("<I", len(data)))
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()


def read_message():
    raw_len = sys.stdin.buffer.read(4)
    if len(raw_len) < 4:
        return None
    (length,) = struct.unpack("<I", raw_len)
    data = sys.stdin.buffer.read(length)
    return json.loads(data.decode("utf-8"))


# --------------------------------------------------------------------------
# helpers
# --------------------------------------------------------------------------

PLATFORMS = [
    # (domain fragment, folder name, engine)  engine: "video" = yt-dlp first, "gallery" = gallery-dl first
    ("youtube.com", "YouTube", "video"),
    ("youtu.be", "YouTube", "video"),
    ("tiktok.com", "TikTok", "video"),
    ("vimeo.com", "Vimeo", "video"),
    ("twitch.tv", "Twitch", "video"),
    ("facebook.com", "Facebook", "video"),
    ("fb.watch", "Facebook", "video"),
    ("dailymotion.com", "Dailymotion", "video"),
    ("soundcloud.com", "SoundCloud", "video"),
    ("reddit.com", "Reddit", "video"),
    ("redd.it", "Reddit", "video"),
    ("twitter.com", "X", "gallery"),
    ("x.com", "X", "gallery"),
    ("instagram.com", "Instagram", "gallery"),
    ("pinterest.", "Pinterest", "gallery"),
    ("pin.it", "Pinterest", "gallery"),
    ("artstation.com", "ArtStation", "gallery"),
    ("behance.net", "Behance", "gallery"),
    ("deviantart.com", "DeviantArt", "gallery"),
    ("tumblr.com", "Tumblr", "gallery"),
    ("bsky.app", "Bluesky", "gallery"),
    ("threads.net", "Threads", "gallery"),
    ("threads.com", "Threads", "gallery"),
    ("dribbble.com", "Dribbble", "gallery"),
    ("imgur.com", "Imgur", "gallery"),
    ("flickr.com", "Flickr", "gallery"),
]

IMAGE_EXT = {".jpg", ".jpeg", ".png", ".webp", ".avif", ".bmp", ".tif", ".tiff", ".heic"}
VIDEO_EXT = {".mp4", ".mkv", ".webm", ".mov", ".m4v", ".avi", ".gif"}


def classify(url):
    host = (urlparse(url).hostname or "").lower()
    for frag, name, engine in PLATFORMS:
        if frag in host:
            return name, engine
    # unknown site: try yt-dlp first (supports 1800+ sites), then gallery-dl
    name = host.replace("www.", "").split(".")[0].capitalize() or "Other"
    return name, "video"


def default_root():
    return str(Path.home() / "Downloads" / "ELMNTL Grabs")


def zen_profile():
    """Find the Zen (or Firefox) profile with the most recently used cookies."""
    home = Path.home()
    if IS_WIN:
        appdata = Path(os.environ.get("APPDATA", home / "AppData" / "Roaming"))
        bases = [appdata / "zen" / "Profiles", appdata / "Zen" / "Profiles",
                 appdata / "Mozilla" / "Firefox" / "Profiles"]
    elif IS_MAC:
        sup = home / "Library" / "Application Support"
        bases = [sup / "zen" / "Profiles", sup / "Zen" / "Profiles", sup / "Firefox" / "Profiles"]
    else:
        bases = [home / ".zen", home / ".var/app/app.zen_browser.zen/.zen", home / ".mozilla" / "firefox"]
    best, best_t = None, 0
    for base in bases:
        if not base.is_dir():
            continue
        for prof in base.iterdir():
            c = prof / "cookies.sqlite"
            if c.is_file():
                t = c.stat().st_mtime
                if t > best_t:
                    best, best_t = prof, t
        if best:  # prefer Zen over Firefox if Zen exists
            break
    return str(best) if best else None


def is_http_url(url):
    if not isinstance(url, str):
        return False
    u = url.strip()
    if not u or any(c.isspace() for c in u) or u.startswith("-"):
        return False
    p = urlparse(u)
    return p.scheme in ("http", "https") and bool(p.netloc)


def clean_stale_cookies():
    try:
        if COOKIE_DIR.is_dir():
            for f in COOKIE_DIR.iterdir():
                try:
                    f.unlink()
                except OSError:
                    pass
    except OSError:
        pass


def write_cookie_file(cookies, job_id):
    """Netscape cookies.txt in a private helper folder (deleted after the job and on startup)."""
    import tempfile
    COOKIE_DIR.mkdir(parents=True, exist_ok=True)
    if not IS_WIN:
        try:
            os.chmod(COOKIE_DIR, 0o700)
        except OSError:
            pass
    safe_id = re.sub(r"[^\w-]", "", str(job_id))[:40] or "job"
    fd, path = tempfile.mkstemp(prefix=f"c-{safe_id}-", suffix=".txt", dir=str(COOKIE_DIR))
    if not IS_WIN:
        try:
            os.chmod(path, 0o600)
        except OSError:
            pass
    lines = ["# Netscape HTTP Cookie File"]
    for c in cookies:
        domain = str(c.get("domain") or "")
        if not domain or "\t" in domain or "\n" in domain or "\r" in domain:
            continue
        host_only = c.get("hostOnly", not domain.startswith("."))
        dom = domain.lstrip(".") if host_only else ("." + domain.lstrip("."))
        clean_field = lambda v: str(v or "").replace("\t", " ").replace("\r", "").replace("\n", "")
        lines.append("\t".join([
            dom, "FALSE" if host_only else "TRUE", clean_field(c.get("path") or "/"),
            "TRUE" if c.get("secure") else "FALSE", str(int(c.get("expires") or 0)),
            clean_field(c.get("name")), clean_field(c.get("value"))]))
    with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    return path


def cleanup_cookie_file(job):
    p = job.pop("_cookie_file", None)
    if p:
        try:
            os.remove(p)
        except Exception:
            pass


def cookie_args_for(job):
    """Logins for sites like Instagram/X come from the browser that sent the job."""
    if not job.get("useCookies", True):
        return []
    if job.get("cookies"):  # Chromium builds send the site's cookies with the job
        path = write_cookie_file(job["cookies"], job["id"])
        job["_cookie_file"] = path
        return ["--cookies", path]
    browser = (job.get("browser") or "zen").lower()
    if browser in ("chrome", "chromium", "edge", "brave"):
        return ["--cookies-from-browser", browser]
    prof = zen_profile()
    return ["--cookies-from-browser", f"firefox:{prof}"] if prof else []


COOKIE_TROUBLE = ("cookie", "decrypt", "keyring", "keychain", "dpapi", "safe storage", "database is locked")


def cookie_problem(msg):
    m = str(msg).lower()
    return any(k in m for k in COOKIE_TROUBLE)


def find_ffmpeg():
    own = os.environ.get("ELMNTL_FFMPEG")  # the board app's
    if own and os.path.isabs(own) and os.path.isfile(own):
        return own
    exe = shutil.which("ffmpeg") or (IS_MAC and (shutil.which("ffmpeg", path="/opt/homebrew/bin:/usr/local/bin")))
    if exe:
        return exe
    try:
        import imageio_ffmpeg  # bundled fallback installed by the installer
        return imageio_ffmpeg.get_ffmpeg_exe()
    except Exception:
        return None


_JS_ARGS = None


def js_runtime_args():
    """YouTube now requires a JavaScript runtime for most formats; prefer Deno (installed via pip)."""
    global _JS_ARGS
    if _JS_ARGS is not None:
        return _JS_ARGS
    path = shutil.which("deno")
    if not path:
        try:
            import deno  # pip package "deno" ships the official binary
            path = deno.find_deno_bin()
        except Exception:
            path = None
    if path and os.path.exists(path):
        _JS_ARGS = ["--js-runtimes", f"deno:{path}"]
    elif shutil.which("node"):
        _JS_ARGS = ["--js-runtimes", "node"]
    else:
        _JS_ARGS = []
        log("no JavaScript runtime found - YouTube may offer fewer formats")
    return _JS_ARGS


def ensure_js_runtime(job_id):
    """One-time: install Deno (official binary from PyPI) so YouTube offers all formats."""
    global _JS_ARGS
    send({"type": "status", "id": job_id, "text": "Adding YouTube support (one-time, ~1 min)…"})
    try:
        r = run_quiet([*PY, "-m", "pip", "install", "--disable-pip-version-check", "-U", "deno"], timeout=900)
        log("deno install:", r.returncode, r.stdout.decode("utf-8", "replace")[-300:])
    except Exception as e:
        log("deno install failed:", e)
    import importlib
    importlib.invalidate_caches()
    _JS_ARGS = None
    return js_runtime_args()


_IMPERSONATE_TRIED = False


def is_vimeo(url):
    host = (urlparse(url).hostname or "").lower()
    return host == "vimeo.com" or host.endswith(".vimeo.com")


def ensure_impersonation(job_id):
    """One-time: curl_cffi lets yt-dlp look like a real browser. Vimeo's player refuses it otherwise
       (and its page wants a login since late 2026)."""
    global _IMPERSONATE_TRIED
    import importlib.util
    if _IMPERSONATE_TRIED or importlib.util.find_spec("curl_cffi") is not None:
        return
    _IMPERSONATE_TRIED = True
    send({"type": "status", "id": job_id, "text": "Adding Vimeo support (one-time)…"})
    try:
        r = run_quiet([*PY, "-m", "pip", "install", "--disable-pip-version-check", "--only-binary", ":all:",
                       "curl_cffi>=0.10,<0.18"], timeout=600)
        log("curl_cffi install:", r.returncode, r.stdout.decode("utf-8", "replace")[-300:])
    except Exception as e:
        log("curl_cffi install failed:", e)
    importlib.invalidate_caches()


# Asks yt-dlp what a page shows without downloading: pin.it -> the pin -> another site's player.
EMBED_SCRIPT = r"""
import sys, json, yt_dlp
url = sys.argv[2]
with yt_dlp.YoutubeDL({"quiet": True, "no_warnings": True, "noplaylist": True}) as y:
    for _ in range(3):
        info = y.extract_info(url, download=False, process=False)
        if info.get("_type") not in ("url", "url_transparent") or not info.get("url") or info["url"] == url:
            break
        url = info["url"]
        if info["_type"] == "url_transparent":
            break
print(json.dumps({"type": info.get("_type"), "url": url}))
"""


def pinterest_embed(url):
    """A pin that is a video from another site (Vimeo, YouTube...): that site's player link, else None.
       gallery-dl would only get the pin's still picture."""
    host = (urlparse(url).hostname or "").lower()
    if not ("pinterest." in host or host == "pin.it"):
        return None
    try:
        r = run_quiet([*PY, "-c", EMBED_SCRIPT, "--", url], timeout=40)
        out = json.loads(r.stdout.decode("utf-8", "replace")[-4000:].strip().splitlines()[-1])
    except Exception as e:
        log("pin check failed:", e)
        return None
    src = out.get("url") if out.get("type") == "url_transparent" else None
    if not src or not is_http_url(src) or "pinterest." in (urlparse(src).hostname or "").lower():
        return None
    return re.sub(r"^http://", "https://", src)


def child_env():
    env = os.environ.copy()
    if IS_MAC:  # browsers start the helper with a minimal PATH; add Homebrew locations
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:" + env.get("PATH", "/usr/bin:/bin")
    own = os.environ.get("ELMNTL_FFMPEG")
    if own and os.path.isabs(own):  # gallery-dl looks for ffmpeg there
        env["PATH"] = os.path.dirname(own) + os.pathsep + env.get("PATH", "")
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    return env


def popen(args):
    kwargs = dict(stdout=subprocess.PIPE, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                  env=child_env())
    if IS_WIN:
        kwargs["creationflags"] = 0x08000000  # CREATE_NO_WINDOW
    return subprocess.Popen(args, **kwargs)


def run_quiet(args, timeout=120):
    kwargs = dict(capture_output=True, env=child_env(), timeout=timeout, stdin=subprocess.DEVNULL)
    if IS_WIN:
        kwargs["creationflags"] = 0x08000000
    return subprocess.run(args, **kwargs)


def module_version(mod):
    try:
        r = run_quiet([*PY, "-m", mod, "--version"], timeout=30)
        return r.stdout.decode("utf-8", "replace").strip().splitlines()[0]
    except Exception:
        return None


# --------------------------------------------------------------------------
# jobs
# --------------------------------------------------------------------------

JOBS = {}  # id -> Popen (current process) for cancel
CANCELLED = set()


class JobError(Exception):
    pass


def tell_shapes(job_id, shapes):
    """How many files are coming and their shapes (width, height; 0 = not known yet), as soon
    as they're known: the app shows a waiting card for each one."""
    out = []
    for wh in list(shapes)[:100]:
        try:
            w, h = (max(0, min(100000, int(v or 0))) for v in wh)
        except (TypeError, ValueError):
            w, h = 0, 0
        out.append([w, h])
    if out:
        send({"type": "shapes", "id": job_id, "shapes": out})


def as_int(v):
    try:
        return int(v)
    except (TypeError, ValueError):
        return 0


def announce_gallery(job, url, cookie_args):
    """Tell how many pictures / videos the post has and their shapes before they come: gallery-dl
    lists them without downloading (in the background, next to the download). Only media count:
    an Instagram post with music also lists the song, which never reaches the board."""
    if job.get("announced"):
        return
    job["announced"] = True
    job_id = job["id"]

    def run():
        try:
            out = run_quiet([*PY, "-m", "gallery_dl", "-N", "prepare:SHAPE {num} {width} {height} {extension}",
                             *cookie_args, "--", url], timeout=60).stdout.decode("utf-8", "replace")
        except Exception as e:
            log("gallery-dl list failed:", e)
            return
        found = {}
        for line in out.splitlines():
            parts = line.split()
            if len(parts) == 5 and parts[0] == "SHAPE" and "." + parts[4].lower() in IMAGE_EXT | VIDEO_EXT:
                found.setdefault(as_int(parts[1]) or len(found) + 1, (as_int(parts[2]), as_int(parts[3])))
        if found and job_id not in CANCELLED:
            tell_shapes(job_id, [found[k] for k in sorted(found)])

    threading.Thread(target=run, daemon=True).start()


def stream(job_id, proc, on_line):
    JOBS[job_id] = proc
    tail = []
    for raw in iter(proc.stdout.readline, b""):
        line = raw.decode("utf-8", "replace").rstrip("\r\n")
        if not line:
            continue
        tail.append(line)
        tail = tail[-25:]
        try:
            on_line(line)
        except Exception:
            log("on_line error", traceback.format_exc())
    proc.wait()
    JOBS.pop(job_id, None)
    if job_id in CANCELLED:
        raise JobError("Cancelled")
    return proc.returncode, tail


def last_error(tail):
    errs = [l for l in tail if "ERROR" in l or "error" in l.lower()]
    msg = (errs[-1] if errs else (tail[-1] if tail else "Unknown error"))
    msg = re.sub(r"^\[[^\]]+\]\[[^\]]+\]\s*", "", msg)  # strip gallery-dl prefixes
    msg = msg.replace("ERROR: ", "")
    msg = msg.split(" (caused by")[0].split("; please report")[0]
    low = msg.lower()
    if "login" in low or "log in" in low or "cookies" in low or "401" in low:
        msg += "  →  log in to this site in your browser and keep the logins switch on"
    return msg[:300]


LOCKED = ("winerror 5]", "winerror 32]", "access is denied", "being used by another process")


def warn(job, text):
    """Something is missing although files came: shown with the result."""
    log("warning:", text)
    w = job.setdefault("_warnings", [])
    if text not in w:
        w.append(text)


def finished(job, files, folder, platform):
    msg = {"type": "done", "id": job["id"], "files": files, "folder": folder, "platform": platform}
    if job.get("_warnings"):
        msg["warning"] = "; ".join(job["_warnings"])[:240]
    if job.get("board") and files:
        # "Send to board" on Instagram, X, Pinterest: downloaded here with the browser's logins,
        # then the board adds the files (it may not be able to get them itself)
        hand_to_board(job["id"], {"url": job.get("url"), "title": str(job.get("title") or "")[:200],
                                  "files": [str(Path(f).resolve()) for f in files][:200]})
        msg["board"] = True
    send(msg)


def work_folder(root, job_id):
    """A private folder for one download. Finished files are moved out of it, so a file that's
    open somewhere (a clip playing on a board) is never written to."""
    for old in Path(root).glob(".grab-tmp-*"):  # left by a helper that was closed half way
        try:
            if time.time() - old.stat().st_mtime > 86400:
                shutil.rmtree(old, ignore_errors=True)
        except OSError:
            pass
    d = Path(root) / f".grab-tmp-{job_id}"
    d.mkdir(parents=True, exist_ok=True)
    return str(d)


def same_content(a, b):
    import filecmp
    try:
        return filecmp.cmp(str(a), str(b), shallow=False)
    except OSError:
        return False


def move_out(path, folder, half):
    """Move a finished file to its real folder. Never replaces anything: the same file that's
    there already is used as it is, a different one gets "name (2)"."""
    p = Path(path)
    stem = p.stem + "_half" if half and not p.stem.endswith("_half") else p.stem
    target, n = Path(folder) / (stem + p.suffix), 2
    while target.exists():
        if same_content(p, target):
            return str(target)
        target = Path(folder) / f"{stem} ({n}){p.suffix}"
        n += 1
    for wait in (0.3, 0.7, 1.5, 3, None):  # antivirus may still be looking at it
        try:
            shutil.move(str(p), str(target))
            return str(target)
        except PermissionError:
            if wait is None:
                raise
            time.sleep(wait)


def ytdlp_max_height(url, cookie_args):
    """Probe the best available video height (used for 'half')."""
    if not is_http_url(url):
        return None
    args = [*PY, "-m", "yt_dlp", "-J", "--no-playlist", "--no-warnings", *js_runtime_args(), *cookie_args, "--", url]
    try:
        r = run_quiet(args, timeout=90)
        info = json.loads(r.stdout.decode("utf-8", "replace"))
    except Exception:
        return None
    if not isinstance(info, dict):
        return None
    entries = info.get("entries") or [info]
    best = 0
    for e in entries:
        if not e:
            continue
        for f in e.get("formats") or []:
            h = f.get("height") or 0
            if f.get("vcodec") not in (None, "none") and h > best:
                best = h
        best = max(best, e.get("height") or 0)
    return best or None


PROGRESS_RE = re.compile(r"^GRAB\s+([\d.]+)%\s*(.*)$")


LOGIN_HINTS = ("sign in", "confirm you", "age", "login", "log in", "members", "private", "401", "403")


def is_youtube(url):
    host = (urlparse(url).hostname or "").lower()
    return "youtube.com" in host or "youtu.be" in host or "youtube-nocookie.com" in host


def vimeo_player(url):
    m = re.match(r"https?://(?:www\.)?vimeo\.com/(?:channels/[^/]+/|groups/[^/]+/videos/|showcase/\d+/video/)?(\d+)(?:/([0-9a-f]+))?", url)
    return m and f"https://player.vimeo.com/video/{m.group(1)}" + (f"?h={m.group(2)}" if m.group(2) else "")


def ytdlp_smart(job, dest, cookie_args, ffmpeg, url=None, **kw):
    """yt-dlp with fallbacks:
       - YouTube: try WITHOUT logins first (logged-in requests get fewer formats), add logins only if asked
       - "Requested format is not available": retry without logins, then explain how to fix"""
    url = url or job["url"]
    yt = is_youtube(url)
    if yt and not js_runtime_args():
        ensure_js_runtime(job["id"])
    if is_vimeo(url):
        ensure_impersonation(job["id"])
    first = [] if yt else cookie_args
    try:
        return run_ytdlp(job, dest, first, ffmpeg, url=url, **kw)
    except JobError as e:
        msg = str(e).lower()
        if msg == "cancelled":
            raise
        player = vimeo_player(url)
        if player:  # the page wants a login, the player that other sites embed doesn't
            log("vimeo page failed, trying its player:", e)
            try:  # (no logins: with a Vimeo cookie yt-dlp takes the login road, which fails)
                return run_ytdlp(job, dest, [], ffmpeg, url=player, **{"referer": "https://vimeo.com/", **kw})
            except JobError as again:
                log("vimeo player failed too:", again)
                raise again if str(again) == "Cancelled" else e
        if yt and cookie_args and any(k in msg for k in LOGIN_HINTS):
            send({"type": "status", "id": job["id"], "text": "Trying again with your logins…"})
            return run_ytdlp(job, dest, cookie_args, ffmpeg, url=url, **kw)
        if not yt and first and "requested format is not available" in msg:
            send({"type": "status", "id": job["id"], "text": "Trying again without logins…"})
            return run_ytdlp(job, dest, [], ffmpeg, url=url, **kw)
        if "requested format is not available" in msg:
            raise JobError("No downloadable video formats were offered  →  click 'Update engines' at the "
                           "bottom of the popup, then try again")
        raise


def run_ytdlp(job, dest, cookie_args, ffmpeg, url=None, referer=None, outname=None, label="", items=None):
    job_id, half = job["id"], job["quality"] == "half"
    url = (url or job["url"]).strip()
    if not is_http_url(url):
        raise JobError("Invalid URL")
    extra = ["--referer", referer.strip()] if (referer and is_http_url(referer)) else []
    send({"type": "status", "id": job_id, "text": f"{label}Reading video info…"})

    fmt = "bv*+ba/b"
    # highest resolution first; at equal resolution prefer H.264 video + AAC audio (MP4-native)
    sort = ["-S", "res,fps,vcodec:h264,acodec:m4a"]
    target = 0
    h = None
    if half:
        h = ytdlp_max_height(url, cookie_args + extra)
        if job_id in CANCELLED:
            raise JobError("Cancelled")
        target = max(144, (h // 2)) if h else 720
        sort = ["-S", f"res:{target},fps,vcodec:h264,acodec:m4a"]
        send({"type": "status", "id": job_id,
              "text": f"{label}Half quality: {target}p" + (f" (original {h}p)" if h else "")})

    args = [*PY, "-m", "yt_dlp",
            "--no-playlist", "--newline", "--progress", "--no-colors",
            "--progress-template", "download:GRAB %(progress._percent_str)s %(progress._speed_str)s",
            "--print", "after_move:FILE %(filepath)s",
            "--print", "video:SHAPE %(playlist_index|1)s %(n_entries|1)s %(width|0)s %(height|0)s",
            "--no-simulate",
            "-f", fmt, *sort,
            "--merge-output-format", "mp4",
            "-P", dest,
            "-o", (safe_name(outname) + ".%(ext)s") if outname else
                  "%(uploader,channel,creator|Unknown).60B - %(title).90B [%(id)s].%(ext)s",
            "--embed-metadata",
            *js_runtime_args(), *extra, *cookie_args]
    if ffmpeg:
        args += ["--ffmpeg-location", ffmpeg]
    if items:  # only these of a post with several
        args += ["--playlist-items", ",".join(str(i) for i in items)]
    args += ["--", url]

    files = []
    shapes = {}

    def on_line(line):
        m = PROGRESS_RE.match(line.strip())
        if line.startswith("SHAPE "):
            if items is None:
                num, count, w, h = (as_int(v) for v in (line.split() + ["0"] * 4)[1:5])
                shapes[max(num, 1)] = (w, h)
                count = max(count, max(shapes), 1)
                tell_shapes(job_id, [shapes.get(i, (0, 0)) for i in range(1, min(count, 100) + 1)])
        elif m:
            send({"type": "progress", "id": job_id, "percent": float(m.group(1)),
                  "text": (label + m.group(2).strip()).strip()})
        elif line.startswith("FILE "):
            files.append(line[5:].strip())
        elif "[Merger]" in line:
            send({"type": "status", "id": job_id, "text": "Merging video + audio…"})

    send({"type": "status", "id": job_id, "text": f"{label}Downloading…"})
    for wait in (1, 3, None):
        code, tail = stream(job_id, popen(args), on_line)
        files = [f for f in dict.fromkeys(files) if os.path.isfile(f)]
        locked = any(k in line.lower() for line in tail for k in LOCKED)
        if code == 0 or wait is None or not (files or locked):
            break
        # A file was locked for a moment, or only a part came: go on from there.
        log("yt-dlp: trying again after:", last_error(tail))
        if locked and "--embed-metadata" in args:
            args.remove("--embed-metadata")  # (that's what rewrites finished files)
        time.sleep(wait)
        if job_id in CANCELLED:
            raise JobError("Cancelled")
    if code != 0 and not files:
        raise JobError(last_error(tail))
    if code != 0:
        warn(job, f"a part of the post is missing: {last_error(tail)}")

    if ffmpeg:
        out = []
        for f in files:
            ext = Path(f).suffix.lower()
            # Some sites (Instagram, X, TikTok...) only offer one quality, so for "half"
            # anything still above the target gets downscaled (output is H.264 MP4).
            # (when the site didn't report a resolution up front, always halve what arrived)
            if half and (ext in IMAGE_EXT or not h or ((media_height(ffmpeg, f) or 0) > target + 8)):
                f = make_half(f, ffmpeg, job_id)
            elif ext in VIDEO_EXT and ext != ".gif":
                f = ensure_mp4(f, ffmpeg, job_id)
            out.append(f)
        files = out
    return files


def run_gallerydl(job, dest, cookie_args):
    job_id, url = job["id"], job["url"].strip()
    if not is_http_url(url):
        raise JobError("Invalid URL")
    send({"type": "status", "id": job_id, "text": "Fetching original files…"})
    announce_gallery(job, url, cookie_args)
    args = [*PY, "-m", "gallery_dl",
            "-D", dest,
            *cookie_args, "--", url]
    files = []
    errors = []
    count = [0]

    def on_line(line):
        s = line.strip()
        if "][error]" in s:
            errors.append(s)
        if s.startswith("# "):  # already downloaded earlier
            p = s[2:].strip()
            if os.path.isfile(p):
                files.append(p)
            return
        if os.path.isabs(s) and os.path.isfile(s):
            files.append(s)
            count[0] += 1
            send({"type": "status", "id": job_id, "text": f"Saved {count[0]} file(s)…"})

    for wait in (2, None):
        errors.clear()
        code, tail = stream(job_id, popen(args), on_line)
        files = list(dict.fromkeys(files))
        # (the exit code alone says nothing: it's also 4 for complete posts with a Vimeo clip)
        if not errors or not files or wait is None:
            break
        log("gallery-dl: only a part came, trying again:", last_error(errors))
        time.sleep(wait)
        if job_id in CANCELLED:
            raise JobError("Cancelled")
    if not files:
        raise JobError(last_error(tail) if tail else "Nothing found at this link")
    if errors:
        warn(job, f"a part of the post is missing: {last_error(errors)}")
    return files


def run_instagram_public(job, dest, cookie_args, ffmpeg):
    """An Instagram post without a login: yt-dlp knows all its items but only downloads videos,
    so the photos are taken from its list. None = it can't see the post."""
    job_id, half = job["id"], job["quality"] == "half"
    url = job["url"].strip()
    if not is_http_url(url):
        return None
    args = [*PY, "-m", "yt_dlp", "-J", "--ignore-no-formats-error", "--no-warnings", *cookie_args, "--", url]
    try:
        info = json.loads(run_quiet(args, timeout=90).stdout.decode("utf-8", "replace"))
        entries = [e for e in (info.get("entries") or [info])]
    except Exception as e:
        log("instagram list failed:", e)
        return None
    if job_id in CANCELLED:
        raise JobError("Cancelled")
    def shape(e):
        if not e:
            return (0, 0)
        best = max((t for t in e.get("thumbnails") or [] if t.get("width")), key=lambda t: t["width"], default={})
        return (e.get("width") or best.get("width"), e.get("height") or best.get("height"))
    tell_shapes(job_id, [shape(e) for e in entries])
    found, videos, missing = {}, [], 0
    for i, e in enumerate(entries, 1):
        if not e:
            missing += 1
            continue
        if e.get("formats"):
            videos.append(i)
            continue
        urls = [t["url"] for t in reversed(e.get("thumbnails") or []) if t.get("url")]  # best last
        send({"type": "status", "id": job_id, "text": f"Photo {i} of {len(entries)}\u2026"})
        name = safe_name(f"{e.get('uploader') or e.get('channel') or 'Instagram'} - {info.get('id') or ''} {i:02d} [{e.get('id')}]")
        try:
            f = fetch_image(urls, "https://www.instagram.com/", dest, name, job_id)
            found[i] = [make_half(f, ffmpeg, job_id) if half and ffmpeg else f]
        except JobError as err:
            if str(err) == "Cancelled":
                raise
            log("instagram photo failed:", err)
            missing += 1
    if videos:
        got = ytdlp_smart(job, dest, cookie_args, ffmpeg, items=videos if len(entries) > 1 else None)
        for i in videos:
            vid = f"[{entries[i - 1].get('id')}]"
            found[i] = [f for f in got if vid in os.path.basename(f)]
            missing += not found[i]
    files = [f for i in sorted(found) for f in found[i]]  # in the post's order
    if not files:
        return None
    if missing:
        warn(job, f"{missing} of {len(entries)} items are missing: log in to Instagram in the browser and use the extension")
    return files


def fetch_file(url, path, job_id):
    """A plain download with progress."""
    with http_get(url) as resp, open(path, "wb") as out:
        total, got, told = int(resp.headers.get("Content-Length") or 0), 0, 0.0
        while True:
            data = resp.read(1 << 18)
            if not data:
                break
            if job_id in CANCELLED:
                raise JobError("Cancelled")
            out.write(data)
            got += len(data)
            if total and time.time() - told > 0.3:
                told = time.time()
                send({"type": "progress", "id": job_id, "percent": got / total * 100, "text": ""})
    if total and got != total:
        raise OSError(f"only {got} of {total} bytes came")
    return str(path)


def run_x_public(job, dest, ffmpeg):
    """An X post the way other websites show it embedded: no login, and it doesn't depend on
    yt-dlp / gallery-dl. None = the post isn't public."""
    job_id, half = job["id"], job["quality"] == "half"
    m = re.search(r"/status(?:es)?/(\d+)", job["url"])
    if not m:
        return None
    twid = m.group(1)
    try:
        with http_get(f"https://cdn.syndication.twimg.com/tweet-result?id={twid}&token=a") as resp:
            info = json.loads(resp.read().decode("utf-8", "replace"))
    except Exception as e:
        log("x embed failed:", e)
        return None
    media = info.get("mediaDetails") or []
    tell_shapes(job_id, [((it.get("original_info") or {}).get("width"), (it.get("original_info") or {}).get("height"))
                         for it in media])
    files, missing = [], 0
    for i, it in enumerate(media, 1):
        if job_id in CANCELLED:
            raise JobError("Cancelled")
        send({"type": "status", "id": job_id, "text": f"File {i} of {len(media)}\u2026"})
        name = f"{twid}_{i}"
        try:
            if it.get("type") == "photo":
                base, _, ext = it["media_url_https"].rpartition(".")
                urls = [f"{base}?format={ext}&name={size}" for size in ("orig", "4096x4096", "large")]
                f = fetch_image(urls, "https://x.com/", dest, name, job_id)
            else:
                mp4 = [v for v in (it.get("video_info") or {}).get("variants") or [] if v.get("content_type") == "video/mp4"]
                best = max(mp4, key=lambda v: v.get("bitrate") or 0)
                f = fetch_file(best["url"], Path(dest) / (name + ".mp4"), job_id)
                f = ensure_mp4(f, ffmpeg, job_id) if ffmpeg and not half else f
            files.append(make_half(f, ffmpeg, job_id) if half and ffmpeg else f)
        except JobError as e:
            if str(e) == "Cancelled":
                raise
            log("x file failed:", e)
            missing += 1
        except Exception as e:
            log("x file failed:", e)
            missing += 1
    if files and missing:
        warn(job, f"{missing} of {len(media)} files of the post are missing")
    return files or None


def media_height(ffmpeg, path):
    try:
        r = run_quiet([ffmpeg, "-hide_banner", "-protocol_whitelist", "file", "-i", path], timeout=60)
        m = re.search(r"Video:.*?,\s*(\d{2,5})x(\d{2,5})", r.stderr.decode("utf-8", "replace"))
        return int(m.group(2)) if m else None
    except Exception:
        return None


def media_codecs(ffmpeg, path):
    try:
        r = run_quiet([ffmpeg, "-hide_banner", "-protocol_whitelist", "file", "-i", path], timeout=60)
        txt = r.stderr.decode("utf-8", "replace")
    except Exception:
        return None, None
    v = re.search(r"Stream #.*?Video:\s*([a-zA-Z0-9_]+)", txt)
    a = re.search(r"Stream #.*?Audio:\s*([a-zA-Z0-9_]+)", txt)
    return (v.group(1).lower() if v else None), (a.group(1).lower() if a else None)


_NVENC = None


def has_nvenc(ffmpeg):
    global _NVENC
    if _NVENC is None:
        try:
            r = run_quiet([ffmpeg, "-hide_banner", "-encoders"], timeout=30)
            _NVENC = b"h264_nvenc" in r.stdout
        except Exception:
            _NVENC = False
    return _NVENC


def h264_args(ffmpeg, gpu=True):
    if gpu and has_nvenc(ffmpeg):   # NVIDIA GPU: fast, near-lossless
        return ["-c:v", "h264_nvenc", "-preset", "p5", "-rc", "vbr", "-cq", "18", "-b:v", "0", "-profile:v", "high"]
    return ["-c:v", "libx264", "-preset", "veryfast", "-crf", "18"]


def ensure_mp4(path, ffmpeg, job_id):
    """Make every video a standard MP4 (H.264 + AAC) that plays and edits anywhere (Premiere, AE, phones)."""
    p = Path(path)
    vcodec, acodec = media_codecs(ffmpeg, str(p))
    if not vcodec:
        return path
    if p.suffix.lower() == ".mp4" and vcodec == "h264" and acodec in (None, "aac"):
        return path  # already perfect
    out = p.with_name(p.stem + ".converting.mp4")
    copy_video = vcodec == "h264"
    send({"type": "status", "id": job_id,
          "text": "Converting audio to AAC…" if copy_video else "Converting to MP4 (H.264)…"})
    base = [ffmpeg, "-y", "-loglevel", "error", "-protocol_whitelist", "file", "-i", str(p), "-map", "0:v:0", "-map", "0:a:0?",
            "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart", "-map_metadata", "0"]
    attempts = [["-c:v", "copy"]] if copy_video else [h264_args(ffmpeg, gpu=True) + ["-pix_fmt", "yuv420p"],
                                                       h264_args(ffmpeg, gpu=False) + ["-pix_fmt", "yuv420p"]]
    for vargs in attempts:
        r = run_quiet(base + vargs + [str(out)], timeout=7200)
        if r.returncode == 0 and out.is_file() and out.stat().st_size > 0:
            final = p.with_suffix(".mp4")
            try:
                p.unlink()
            except Exception:
                pass
            if final.exists():
                final.unlink()
            out.rename(final)
            return str(final)
        log("mp4 convert attempt failed", vargs[:2], r.stderr.decode("utf-8", "replace")[-300:])
        if out.exists():
            out.unlink()
    return path  # keep the original rather than lose the download


def make_half(path, ffmpeg, job_id):
    """Downscale an image/video file from gallery-dl to 50% (saved as *_half)."""
    p = Path(path)
    ext = p.suffix.lower()
    if ext not in IMAGE_EXT and ext not in VIDEO_EXT:
        return path
    out = p.with_name(p.stem + "_half" + p.suffix)
    if ext == ".gif":
        vf = "scale=trunc(iw/2):trunc(ih/2):flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse"
        args = [ffmpeg, "-y", "-loglevel", "error", "-protocol_whitelist", "file", "-i", str(p), "-filter_complex", vf, str(out)]
    elif ext in IMAGE_EXT:
        args = [ffmpeg, "-y", "-loglevel", "error", "-protocol_whitelist", "file", "-i", str(p),
                "-vf", "scale=trunc(iw/2):trunc(ih/2):flags=lanczos", "-frames:v", "1"]
        if ext in (".jpg", ".jpeg"):
            args += ["-q:v", "2"]
        elif ext == ".webp":
            args += ["-quality", "92"]
        args.append(str(out))
    else:
        out = out.with_suffix(".mp4")

        def vid(gpu):
            return [ffmpeg, "-y", "-loglevel", "error", "-protocol_whitelist", "file", "-i", str(p), "-map", "0:v:0", "-map", "0:a:0?",
                    "-vf", "scale=-2:trunc(ih/4)*2:flags=lanczos", *h264_args(ffmpeg, gpu), "-pix_fmt", "yuv420p",
                    "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart", str(out)]
        args = vid(True)
    send({"type": "status", "id": job_id, "text": f"Making half size: {p.name}"})
    r = run_quiet(args, timeout=7200)
    if r.returncode != 0 and ext in VIDEO_EXT and ext != ".gif":
        r = run_quiet(vid(False), timeout=7200)  # GPU encoder unavailable -> CPU
    if r.returncode == 0 and out.is_file():
        try:
            p.unlink()
        except Exception:
            pass
        return str(out)
    log("half failed", path, r.stderr.decode("utf-8", "replace")[-500:])
    return path


SLOTS = threading.Semaphore(2)  # many at once from one address get refused by the sites


def do_download(job):
    job_id = job["id"]
    while not SLOTS.acquire(timeout=0.5):
        if job_id in CANCELLED:
            CANCELLED.discard(job_id)
            cleanup_cookie_file(job)
            return send({"type": "error", "id": job_id, "message": "Cancelled"})
        send({"type": "status", "id": job_id, "text": "Waiting for the others\u2026"})
    try:
        download_now(job)
    finally:
        SLOTS.release()


def download_now(job):
    job_id = job["id"]
    work = None
    try:
        url = job["url"].strip()
        if not is_http_url(url):
            raise JobError("Invalid URL")
        platform, engine = classify(url)
        root = job.get("folder") or default_root()
        if job.get("board"):  # only the board keeps it (in its file): the board app's own folder
            root = str(board_inbox().parent / "grabs")
        dest = os.path.join(root, platform)
        os.makedirs(dest, exist_ok=True)

        cookie_args = cookie_args_for(job)

        ffmpeg = find_ffmpeg()
        files = []
        final_dest = dest
        dest = work = work_folder(root, job_id)
        try:
            files = grab_or_repair(job, engine, dest, cookie_args, ffmpeg)
        except JobError as e:
            if cookie_args and cookie_problem(e):
                log("cookie read failed, retrying without logins:", e)
                send({"type": "status", "id": job_id, "text": "Couldn't read browser logins - trying without…"})
                files = _grab(job, engine, dest, [], ffmpeg)
            else:
                raise

        files = list(dict.fromkeys(move_out(f, final_dest, job["quality"] == "half") for f in files))
        shutil.rmtree(work, ignore_errors=True)  # (before the answer: the helper may be closed right after it)
        finished(job, files, final_dest, platform)
    except JobError as e:
        send({"type": "error", "id": job_id, "message": str(e)})
    except Exception as e:
        log("crash", traceback.format_exc())
        send({"type": "error", "id": job_id, "message": f"{type(e).__name__}: {e}"})
    finally:
        CANCELLED.discard(job_id)
        cleanup_cookie_file(job)
        if work:
            shutil.rmtree(work, ignore_errors=True)


GONE = ("not found", "notfound", "404", "could not be found", "deleted", "no longer available")


def grab_or_repair(job, *args):
    """Sites change often, and only the newest engines keep up: if a download fails, update
    them (at most once in two days) and try again."""
    job_id = job["id"]
    try:
        return _grab(job, *args)
    except JobError as e:
        msg = str(e).lower()
        if msg == "cancelled" or cookie_problem(e) and "log in" not in msg:
            raise
        log("failed:", e, "| yt-dlp", module_version("yt_dlp"), "| gallery-dl", module_version("gallery_dl"))
        mark = HERE / "engines-updated"
        missing = "no module named" in msg
        recent = mark.is_file() and time.time() - mark.stat().st_mtime < 2 * 86400
        if (recent or any(k in msg for k in GONE)) and not missing or JOBS or job_id in CANCELLED:
            raise explained(e)
        try:
            mark.write_text(time.strftime("%Y-%m-%d %H:%M:%S"))
        except OSError:
            pass
        send({"type": "status", "id": job_id, "text": "Updating the download engines, then trying again\u2026"})
        r = run_quiet([*PY, "-m", "pip", "install", "-U", "--disable-pip-version-check",
                       "yt-dlp[default,curl-cffi]", "gallery-dl"], timeout=600)
        log("engines update:", r.returncode, "| yt-dlp", module_version("yt_dlp"), "| gallery-dl", module_version("gallery_dl"))
        if job_id in CANCELLED:
            raise JobError("Cancelled")
        try:
            return _grab(job, *args)
        except JobError as again:
            raise explained(again)


def explained(e):
    msg = str(e)
    if any(k in msg.lower() for k in GONE):
        return JobError(f"the post is deleted, private or the link is wrong ({msg[:120]})")
    return e


def _grab(job, engine, dest, cookie_args, ffmpeg):
    job_id = job["id"]
    files = []
    if engine == "gallery":
        embed = pinterest_embed(job["url"].strip())
        if embed:  # (a login on Pinterest doesn't count on the other site)
            log("pin shows a video from", urlparse(embed).hostname)
            return ytdlp_smart(job, dest, [], ffmpeg, url=embed, referer="https://www.pinterest.com/")
        first = None
        for cookies in ([cookie_args, []] if cookie_args else [[]]):  # an old login can be refused where none is fine
            try:
                files = run_gallerydl(job, dest, cookies)
                if job["quality"] == "half" and ffmpeg:
                    files = [make_half(f, ffmpeg, job_id) for f in files]
                elif ffmpeg:
                    files = [ensure_mp4(f, ffmpeg, job_id) if Path(f).suffix.lower() in VIDEO_EXT - {".gif"} else f
                             for f in files]
                return files
            except JobError as e:
                if str(e) == "Cancelled":
                    raise
                log("gallery-dl failed", "with logins:" if cookies else "without logins:", e)
                if first is None or cookie_problem(first):
                    first = e
        send({"type": "status", "id": job_id, "text": "Trying another way\u2026"})
        host = (urlparse(job["url"].strip()).hostname or "").lower()
        if "instagram." in host:
            files = run_instagram_public(job, dest, cookie_args, ffmpeg)
            if not files and cookie_args:
                files = run_instagram_public(job, dest, [], ffmpeg)
        elif host in ("x.com", "twitter.com") or host.endswith((".x.com", ".twitter.com")):
            files = run_x_public(job, dest, ffmpeg)
        if files:
            return files
        try:
            files = ytdlp_smart(job, dest, cookie_args, ffmpeg)
        except JobError as e:
            if str(e) == "Cancelled":
                raise
            log("yt-dlp failed too:", e)
            raise first  # the main downloader knows better what's wrong than the backup
        if any(k in str(first).lower() for k in ("log in", "login", "401", "403")):
            warn(job, "without a login only videos can be downloaded here: photos may be missing")
    else:
        try:
            files = ytdlp_smart(job, dest, cookie_args, ffmpeg)
        except JobError as e:
            if str(e) == "Cancelled":
                raise
            log("yt-dlp failed, trying gallery-dl:", e)
            try:
                files = run_gallerydl(job, dest, cookie_args)
            except JobError:
                raise e
            if job["quality"] == "half" and ffmpeg:
                files = [make_half(f, ffmpeg, job_id) for f in files]
            elif ffmpeg:
                files = [ensure_mp4(f, ffmpeg, job_id) if Path(f).suffix.lower() in VIDEO_EXT - {".gif"} else f
                         for f in files]

    return files


# --------------------------------------------------------------------------
# page media (Behance project modules: images + embedded players)
# --------------------------------------------------------------------------

UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:145.0) Gecko/20100101 Firefox/145.0")
CT_EXT = {"image/jpeg": ".jpg", "image/png": ".png", "image/gif": ".gif", "image/webp": ".webp",
          "image/avif": ".avif", "image/svg+xml": ".svg", "video/mp4": ".mp4"}


def safe_name(name, limit=120):
    name = re.sub(r'[\\/:*?"<>|\x00-\x1f]+', " ", str(name or "")).strip(" .")
    name = re.sub(r"\s+", " ", name)
    return (name[:limit].rstrip(" .")) or "untitled"


def http_get(url, referer=None, timeout=60):
    import urllib.request
    if not is_http_url(url):
        raise ValueError("only http/https URLs are allowed")
    ref = referer if (referer and is_http_url(referer)) else url
    req = urllib.request.Request(url, headers={"User-Agent": UA, "Referer": ref,
                                               "Accept": "*/*"})
    return urllib.request.urlopen(req, timeout=timeout)


def fetch_image(candidates, referer, dest, base, job_id):
    """Try candidate URLs best-first; save the first real image."""
    last = "no candidates"
    allowed_img_ext = IMAGE_EXT | {".gif", ".svg"}
    for url in candidates:
        if job_id in CANCELLED:
            raise JobError("Cancelled")
        if not is_http_url(url):
            continue
        try:
            with http_get(url, referer) as r:
                ctype = (r.headers.get("Content-Type") or "").split(";")[0].strip().lower()
                if not ctype.startswith("image/"):
                    last = f"{r.status} {ctype}"
                    continue
                data = r.read()
            if len(data) < 512:
                continue
            url_ext = os.path.splitext(url.split("?")[0])[1].lower()
            ext = CT_EXT.get(ctype) or (url_ext if url_ext in allowed_img_ext else ".jpg")
            path = Path(dest) / (base + ext)
            n = 2
            while path.exists():
                path = Path(dest) / f"{base} ({n}){ext}"
                n += 1
            path.write_bytes(data)
            log("image", url, len(data))
            return str(path)
        except Exception as e:
            last = str(e)
            continue
    raise JobError(f"Image not available ({last})")


def resolve_ccv(url):
    """Behance's own videos play in an Adobe CCV iframe; pull the HLS master playlist out of it."""
    with http_get(url, "https://www.behance.net/") as r:
        html = r.read().decode("utf-8", "replace")
    html = html.replace("\\/", "/").replace("\\u0026", "&")
    m = re.search(r"https?://[^\"'\s<>]+?\.m3u8[^\"'\s<>]*", html)
    if m:
        return m.group(0)
    allmp4 = re.findall(r"https?://[^\"'\s<>]+?\.mp4[^\"'\s<>]*", html)
    if allmp4:
        return allmp4[-1]
    raise JobError("Couldn't find the video stream in the Behance player")


def do_media(job):
    """Download a list of media items picked on a page (Behance project)."""
    job_id = job["id"]
    items = job.get("media") or []
    half = job["quality"] == "half"
    root = job.get("folder") or default_root()
    platform_dir = safe_name(job.get("platform") or "Behance", 40)
    project = safe_name(job.get("title") or "Project", 90)
    final_dest = os.path.join(root, platform_dir, project)
    os.makedirs(final_dest, exist_ok=True)
    dest = work_folder(root, job_id)
    ffmpeg = find_ffmpeg()
    cookie_args = cookie_args_for(job)

    files, errors = [], []
    total = len(items)
    try:
        for i, it in enumerate(items, 1):
            if job_id in CANCELLED:
                raise JobError("Cancelled")
            label = f"{i}/{total} · " if total > 1 else ""
            base = safe_name(f"{project} - {int(it.get('index') or i):02d}")
            referer = it.get("referer") or job.get("url")
            try:
                if it.get("kind") == "image":
                    send({"type": "progress", "id": job_id, "percent": (i - 1) / total * 100,
                          "text": f"{label}original image"})
                    f = fetch_image(it.get("candidates") or [], referer, dest, base, job_id)
                    if half and ffmpeg:
                        f = make_half(f, ffmpeg, job_id)
                    files.append(f)
                else:
                    url = it.get("url", "")
                    if "ccv.adobe.io" in url or "adobe.com/" in url and "/player/ccv/" in url:
                        send({"type": "status", "id": job_id, "text": f"{label}Opening Behance video…"})
                        url = resolve_ccv(url)
                    try:
                        got = ytdlp_smart(job, dest, cookie_args, ffmpeg, url=url, referer=referer,
                                        outname=base, label=label)
                    except JobError as e:
                        if not (cookie_args and cookie_problem(e)):
                            raise
                        cookie_args = []  # browser logins unreadable - continue without them
                        got = ytdlp_smart(job, dest, cookie_args, ffmpeg, url=url, referer=referer,
                                        outname=base, label=label)
                    files.extend(got)
            except JobError as e:
                if str(e) == "Cancelled":
                    raise
                errors.append(f"#{i}: {e}")
                log("media item failed", {k: v for k, v in it.items() if k != "candidates"}, e)

        if not files:
            raise JobError(errors[0] if errors else "Nothing downloaded")
        files = list(dict.fromkeys(move_out(f, final_dest, half) for f in files))
        shutil.rmtree(dest, ignore_errors=True)
        if errors:
            warn(job, f"{len(errors)} item(s) failed: " + "; ".join(errors)[:200])
        finished(job, files, final_dest, job.get("platform") or "Behance")
    except JobError as e:
        send({"type": "error", "id": job_id, "message": str(e)})
    except Exception as e:
        log("media crash", traceback.format_exc())
        send({"type": "error", "id": job_id, "message": f"{type(e).__name__}: {e}"})
    finally:
        CANCELLED.discard(job_id)
        cleanup_cookie_file(job)
        shutil.rmtree(dest, ignore_errors=True)


def board_inbox():
    """Where ELMNTL Board Online looks for things from other programs (its inbox.rs)."""
    if os.environ.get("ELMNTL_DATA_DIR"):  # a test copy
        return Path(os.environ["ELMNTL_DATA_DIR"]) / "app" / "inbox"
    if IS_WIN:
        return Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local")) / "ELMNTL Board Online" / "inbox"
    if IS_MAC:
        return Path.home() / "Library" / "Caches" / "ELMNTL Board Online" / "inbox"
    return Path.home() / ".cache" / "ELMNTL Board Online" / "inbox"


def start_board(inbox):
    try:
        exe = json.loads((inbox / "app.json").read_text(encoding="utf-8"))["exe"]
        if not os.path.isfile(exe):
            return False
        kwargs = dict(stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                      cwd=os.path.dirname(exe), close_fds=True)
        if IS_WIN:  # it has to outlive the browser
            flags = subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP
            try:
                subprocess.Popen([exe], creationflags=flags | subprocess.CREATE_BREAKAWAY_FROM_JOB, **kwargs)
            except OSError:
                subprocess.Popen([exe], creationflags=flags, **kwargs)
        else:
            subprocess.Popen([exe], start_new_session=True, **kwargs)
        return True
    except Exception as e:
        log("couldn't start the board:", e)
        return False


def to_board(job):
    """Hand media picked on a page to the board app: it downloads them itself."""
    job_id = job["id"]
    try:
        hand_to_board(job_id, {k: job.get(k) for k in ("url", "title", "media")})
        send({"type": "done", "id": job_id, "files": [], "folder": "", "platform": job.get("platform") or "Behance",
              "board": True})
    except JobError as e:
        send({"type": "error", "id": job_id, "message": str(e)})
    except Exception as e:
        log("board crash", traceback.format_exc())
        send({"type": "error", "id": job_id, "message": f"{type(e).__name__}: {e}"})


def hand_to_board(job_id, payload):
    """Leave `payload` in the board app's inbox and wait until it takes it (starting the app if
    nobody does). JobError if it doesn't."""
    inbox = board_inbox()
    name = "job-" + re.sub(r"[^\w-]", "", str(job_id))
    note = inbox / (name + ".json")
    try:
        if not (inbox / "app.json").is_file():
            raise JobError("Install ELMNTL Board Online (0.6 or newer) and open it once")
        tmp = inbox / (name + ".tmp")
        tmp.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
        os.replace(tmp, note)

        def taken(secs):
            end = time.time() + secs
            while note.exists() and time.time() < end:
                time.sleep(0.1)
            return not note.exists()

        if not taken(3):
            send({"type": "status", "id": job_id, "text": "Opening the board\u2026"})
            if not start_board(inbox) or not taken(25):
                raise JobError("ELMNTL Board didn't answer: open it and try again")
    finally:
        try:
            note.unlink()
        except OSError:
            pass


def open_folder(path):
    path = path or default_root()
    # Refuse to launch arbitrary files (e.g., .exe/.bat) via os.startfile.
    if os.path.exists(path) and not os.path.isdir(path):
        return
    os.makedirs(path, exist_ok=True)
    if IS_WIN:
        os.startfile(path)  # noqa
    elif IS_MAC:
        subprocess.Popen(["open", path])
    else:
        subprocess.Popen(["xdg-open", path])


def reveal_file(path):
    if not os.path.exists(path):
        return open_folder(os.path.dirname(path))
    if IS_WIN:
        subprocess.Popen(["explorer", "/select,", os.path.normpath(path)])
    elif IS_MAC:
        subprocess.Popen(["open", "-R", path])
    else:
        subprocess.Popen(["xdg-open", os.path.dirname(path)])


def pick_folder(current):
    try:
        import tkinter as tk
        from tkinter import filedialog
        root = tk.Tk()
        root.withdraw()
        root.attributes("-topmost", True)
        chosen = filedialog.askdirectory(initialdir=current or default_root(),
                                         title="ELMNTL Grab - choose download folder")
        root.destroy()
        return chosen or None
    except Exception as e:
        log("pick_folder failed", e)
        return None


def update_engines(req_id):
    send({"type": "status", "id": req_id, "text": "Updating yt-dlp and gallery-dl…"})
    r = run_quiet([*PY, "-m", "pip", "install", "-U", "--disable-pip-version-check",
                   "yt-dlp[default,curl-cffi]", "gallery-dl", "deno"], timeout=900)
    ok = r.returncode == 0
    send({"type": "updated", "id": req_id, "ok": ok,
          "ytdlp": module_version("yt_dlp"), "gallerydl": module_version("gallery_dl"),
          "message": "" if ok else r.stdout.decode("utf-8", "replace")[-300:]})


# --------------------------------------------------------------------------
# main loop
# --------------------------------------------------------------------------

def handle(msg):
    action = msg.get("action")
    req_id = msg.get("id")
    if action == "ping":
        send({"type": "pong", "id": req_id, "version": VERSION,
              "ytdlp": module_version("yt_dlp"), "gallerydl": module_version("gallery_dl"),
              "ffmpeg": bool(find_ffmpeg()), "zenProfile": bool(zen_profile()),
              "defaultFolder": default_root()})
    elif action == "download":
        threading.Thread(target=do_download, args=(msg,), daemon=True).start()
    elif action == "media":
        threading.Thread(target=do_media, args=(msg,), daemon=True).start()
    elif action == "board":
        threading.Thread(target=to_board, args=(msg,), daemon=True).start()
    elif action == "cancel":
        CANCELLED.add(req_id)
        proc = JOBS.get(req_id)
        if proc:
            try:
                proc.kill()
            except Exception:
                pass
    elif action == "open_folder":
        open_folder(msg.get("path"))
    elif action == "reveal":
        reveal_file(msg.get("path", ""))
    elif action == "pick_folder":
        def work():
            chosen = pick_folder(msg.get("current"))
            send({"type": "folder_picked", "id": req_id, "path": chosen})
        threading.Thread(target=work, daemon=True).start()
    elif action == "update":
        threading.Thread(target=update_engines, args=(req_id,), daemon=True).start()
    else:
        send({"type": "error", "id": req_id, "message": f"Unknown action {action}"})


def main():
    clean_stale_cookies()
    log("host start", VERSION, sys.executable)
    while True:
        try:
            msg = read_message()
        except Exception:
            log("read error", traceback.format_exc())
            break
        if msg is None:
            break
        try:
            handle(msg)
        except Exception:
            log("handle error", traceback.format_exc())
    # browser closed the port: stop running downloads and remove any temporary cookie files
    for proc in list(JOBS.values()):
        try:
            proc.kill()
        except Exception:
            pass
    clean_stale_cookies()


if __name__ == "__main__":
    main()
