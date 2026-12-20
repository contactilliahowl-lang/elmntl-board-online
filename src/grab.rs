//! "Download media from socials": the same downloader as the ELMNTL Grab browser extension.
//!
//! A small helper script (`grab_host.py`) runs yt-dlp (video) and gallery-dl (photos / mixed
//! posts). The app has its own copy of all that (`grab_setup.rs`), so the extension isn't
//! needed; if that can't be set up, the helper installed with the extension is used. The
//! helper's protocol: each message is a 4-byte little-endian length + UTF-8 JSON, on
//! the helper's stdin (to it) and stdout (from it). Downloaded files land in the app's own
//! `grabs` folder (not Downloads: Illia wants one copy, the board's) and are then imported
//! onto the board; once a board file holds them they're removed (`App::free_grabs`).
//!
//! Logins (Instagram, X...) come from the Zen/Firefox profile, like the helper does for
//! Firefox builds of the extension; without one, public posts still work.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use glam::DVec2;
use serde_json::{Value, json};

/// One download in progress.
pub struct Job {
    pub id: String,
    pub platform: String,
    /// 0..100, None until the helper reports progress.
    pub percent: Option<f32>,
    pub text: String,
    /// Tab (doc id) that asked for it, and where on that board the files go (world space).
    pub owner: u64,
    pub anchor: DVec2,
    /// How many files are coming and their shapes (width, height; zero = not known yet), as soon
    /// as the helper knows (before they're downloaded). Empty = not known.
    pub shapes: Vec<DVec2>,
}

/// At most this many shapes of one download are kept.
const MAX_SHAPES: usize = 100;

/// What the app should do after `Grabber::poll`.
pub enum Event {
    Done { job: Job, files: Vec<PathBuf>, warning: Option<String> },
    Failed { job: Job, message: String },
}

pub struct Grabber {
    helper: Option<Helper>,
    /// For the helper, as soon as it can run (the download tools are still on their way).
    waiting: Vec<Value>,
    /// Those tools failed in this session: use the extension's helper.
    no_own: bool,
    pub jobs: Vec<Job>,
    next_id: u64,
    /// When the first job of the current batch started (for the purple fade-in).
    pub busy_since: Option<Instant>,
    /// When the last batch ended (for the fade-out).
    pub idle_since: Option<Instant>,
    /// Test copies only (step `fakegrab`): downloads that "finish" with these files when due.
    fakes: Vec<(String, Vec<PathBuf>, Instant)>,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Option<Value>>, // None = helper exited
    own: bool,
    /// It said something: so it works.
    heard: bool,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Grabber {
    pub fn new() -> Self {
        Self {
            helper: None,
            waiting: Vec::new(),
            no_own: false,
            jobs: Vec::new(),
            next_id: 1,
            busy_since: None,
            idle_since: None,
            fakes: Vec::new(),
        }
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// The download tools are being set up (once) and a download waits for them.
    pub fn preparing(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Start downloading `url`. Err = couldn't start (message for the user).
    pub fn start(&mut self, url: &str, owner: u64, anchor: DVec2) -> Result<(), String> {
        let url = url.trim().to_string();
        if !is_link(&url) {
            return Err("That doesn't look like a link".into());
        }
        self.submit(json!({ "action": "download" }), &url, owner, anchor)
    }

    /// Media picked on a page with the extension ("send to board"), see `inbox.rs`.
    /// Ok = how many.
    pub fn start_picked(&mut self, picked: &Value, owner: u64, anchor: DVec2) -> Result<usize, String> {
        let url = picked["url"].as_str().unwrap_or_default().to_string();
        let media = picked["media"].as_array().filter(|m| !m.is_empty()).ok_or("Nothing to download")?;
        if !is_link(&url) {
            return Err("That doesn't look like a link".into());
        }
        // Validate every picked media item URL/referer so nothing non-HTTP(S) reaches the helper.
        for item in media {
            if let Some(u) = item["url"].as_str()
                && !is_link(u)
            {
                return Err("Invalid media link".into());
            }
            if let Some(r) = item["referer"].as_str()
                && !is_link(r)
            {
                return Err("Invalid referer link".into());
            }
            if let Some(cands) = item["candidates"].as_array()
                && !cands.iter().all(|c| c.as_str().is_some_and(is_link))
            {
                return Err("Invalid image link".into());
            }
        }
        let msg = json!({
            "action": "media",
            "media": media,
            "title": picked["title"].as_str().unwrap_or_default(),
            "platform": platform_of(&url),
        });
        self.submit(msg, &url, owner, anchor).map(|()| media.len())
    }

    fn submit(&mut self, mut msg: Value, url: &str, owner: u64, anchor: DVec2) -> Result<(), String> {
        let id = format!("board-{}-{}", std::process::id(), self.next_id);
        self.next_id += 1;
        let common = json!({
            "id": id,
            "url": url,
            "quality": "full",
            "folder": grabs_dir().to_string_lossy(),
            "useCookies": true,
            "browser": "zen",
            "cookies": null,
        });
        for (k, v) in common.as_object().into_iter().flatten() {
            msg[k] = v.clone();
        }
        self.waiting.push(msg);
        if let Err(e) = self.send_waiting() {
            self.waiting.clear();
            return Err(e);
        }
        if self.jobs.is_empty() {
            self.busy_since = Some(Instant::now());
        }
        self.jobs.push(Job {
            id,
            platform: platform_of(url),
            percent: None,
            text: "Starting…".into(),
            owner,
            anchor,
            shapes: Vec::new(),
        });
        Ok(())
    }

    /// Give the helper what's waiting; start it first if needed. If the download tools aren't
    /// there yet, they're being fetched: called again every frame until then.
    fn send_waiting(&mut self) -> Result<(), String> {
        if self.waiting.is_empty() {
            return Ok(());
        }
        if self.helper.is_none() {
            use crate::grab_setup::{self as setup, State};
            match setup::state() {
                State::Ready if !self.no_own => self.helper = Some(Helper::spawn(setup::command(), true)?),
                State::Missing if !self.no_own => {
                    setup::start();
                    return Ok(());
                }
                State::Working if !self.no_own => return Ok(()),
                s => {
                    self.no_own = true;
                    match Helper::spawn(helper_command(), false) {
                        Ok(h) => self.helper = Some(h),
                        Err(_) => {
                            self.no_own = false; // the next link tries again
                            if matches!(s, State::Failed(_)) {
                                setup::start();
                            }
                            return Err("couldn't get the download tools (is the internet on?). Try again in a minute".into());
                        }
                    }
                }
            }
        }
        let helper = self.helper.as_mut().expect("just set");
        for msg in std::mem::take(&mut self.waiting) {
            if let Err(e) = helper.send(&msg) {
                self.helper = None;
                return Err(format!("the download helper stopped: {e}"));
            }
        }
        Ok(())
    }

    /// Test copies: a download that takes `secs` and then brings these files (nothing is fetched).
    pub fn fake(&mut self, files: Vec<PathBuf>, secs: f32, owner: u64, anchor: DVec2) {
        if !(cfg!(any(debug_assertions, test)) || crate::ffmpeg::test_copy()) {
            return;
        }
        let id = format!("test-{}", self.next_id);
        self.next_id += 1;
        if self.jobs.is_empty() {
            self.busy_since = Some(Instant::now());
        }
        let platform = "Instagram".to_string();
        self.jobs.push(Job { id: id.clone(), platform, percent: None, text: "Starting…".into(), owner, anchor, shapes: Vec::new() });
        self.fakes.push((id, files, Instant::now() + Duration::from_secs_f32(secs)));
    }

    /// Read what the helper said since last frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let now = Instant::now();
        // A pretend download knows its files' shapes after a second, like a real one after reading the post.
        for (id, files, due) in &self.fakes {
            if let Some(j) = self.jobs.iter_mut().find(|j| &j.id == id)
                && j.shapes.is_empty()
                && *due <= now + Duration::from_secs(2)
            {
                j.shapes = files
                    .iter()
                    .map(|f| crate::media::probe_dimensions(f).map_or(DVec2::ZERO, |(w, h)| DVec2::new(w as f64, h as f64)))
                    .collect();
            }
        }
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.fakes).into_iter().partition(|f| f.2 <= now);
        self.fakes = later;
        for (id, files, _) in due {
            if let Some(i) = self.jobs.iter().position(|j| j.id == id) {
                events.push(Event::Done { job: self.jobs.remove(i), files, warning: None });
            }
        }
        if !events.is_empty() && self.jobs.is_empty() && self.busy_since.take().is_some() {
            self.idle_since = Some(Instant::now());
        }
        if let Err(e) = self.send_waiting() {
            self.waiting.clear();
            for job in std::mem::take(&mut self.jobs) {
                events.push(Event::Failed { job, message: e.clone() });
            }
            if self.busy_since.take().is_some() {
                self.idle_since = Some(Instant::now());
            }
            return events;
        }
        let Some(helper) = self.helper.as_mut() else { return events };
        let mut exited = false;
        let mut msgs = Vec::new();
        loop {
            match helper.rx.try_recv() {
                Ok(Some(msg)) => msgs.push(msg),
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    exited = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        helper.heard |= !msgs.is_empty();
        let broken = exited && helper.own && !helper.heard;
        for msg in msgs {
            self.handle(msg, &mut events);
        }
        if exited {
            self.helper = None;
            let message = if broken {
                std::thread::spawn(|| {
                    crate::grab_setup::discard();
                    crate::grab_setup::start();
                });
                "the download tools don't run: getting them again. Try it once more in a minute"
            } else {
                "the download helper stopped"
            };
            for job in std::mem::take(&mut self.jobs) {
                events.push(Event::Failed { job, message: message.into() });
            }
        }
        if self.jobs.is_empty() && self.busy_since.take().is_some() {
            self.idle_since = Some(Instant::now());
        }
        events
    }

    fn handle(&mut self, msg: Value, events: &mut Vec<Event>) {
        let id = msg["id"].as_str().unwrap_or_default();
        let Some(i) = self.jobs.iter().position(|j| j.id == id) else { return };
        let text = |k: &str| msg[k].as_str().map(str::to_string);
        match msg["type"].as_str().unwrap_or_default() {
            "status" => self.jobs[i].text = text("text").unwrap_or_default(),
            "progress" => {
                let p = msg["percent"].as_f64().unwrap_or(0.0) as f32;
                let job = &mut self.jobs[i];
                job.percent = Some(p.clamp(0.0, 100.0));
                job.text = match text("text") {
                    Some(t) if !t.is_empty() => format!("{p:.0}% · {t}"),
                    _ => format!("{p:.0}%"),
                };
            }
            "shapes" => {
                let num = |v: &Value| v.as_f64().unwrap_or(0.0).clamp(0.0, 100_000.0);
                self.jobs[i].shapes = msg["shapes"]
                    .as_array()
                    .map(|a| a.iter().take(MAX_SHAPES).map(|wh| DVec2::new(num(&wh[0]), num(&wh[1]))).collect())
                    .unwrap_or_default();
            }
            "done" => {
                let mut job = self.jobs.remove(i);
                if let Some(p) = text("platform") {
                    job.platform = p;
                }
                let files = msg["files"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|f| f.as_str()).map(PathBuf::from).collect())
                    .unwrap_or_default();
                events.push(Event::Done { job, files, warning: text("warning") });
            }
            "error" => {
                let job = self.jobs.remove(i);
                events.push(Event::Failed { job, message: text("message").unwrap_or_else(|| "failed".into()) });
            }
            _ => {}
        }
    }

    /// Stop all downloads (the helper is closed; partial files stay in its folder).
    pub fn cancel_all(&mut self) {
        if let Some(h) = self.helper.as_mut() {
            for j in &self.jobs {
                let _ = h.send(&json!({ "action": "cancel", "id": j.id }));
            }
        }
        self.waiting.clear();
        self.jobs.clear();
        if self.busy_since.take().is_some() {
            self.idle_since = Some(Instant::now());
        }
    }
}

impl Helper {
    fn spawn(cmd: Option<Command>, own: bool) -> Result<Self, String> {
        let mut cmd = cmd.ok_or("Couldn't start the download helper")?;
        if let crate::ffmpeg::Status::Ready(ff) = crate::ffmpeg::status() {
            cmd.env("ELMNTL_FFMPEG", ff);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start the download helper: {e}"))?;
        let stdin = child.stdin.take().ok_or("no helper stdin")?;
        let mut stdout = child.stdout.take().ok_or("no helper stdout")?;
        let (tx, rx): (Sender<Option<Value>>, _) = mpsc::channel();
        std::thread::Builder::new()
            .name("grab-helper-reader".into())
            .spawn(move || {
                loop {
                    let mut len = [0u8; 4];
                    if stdout.read_exact(&mut len).is_err() {
                        break;
                    }
                    let n = u32::from_le_bytes(len) as usize;
                    if n > 64 << 20 {
                        break; // garbage on stdout: not the helper we know
                    }
                    let mut buf = vec![0u8; n];
                    if stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    if let Ok(v) = serde_json::from_slice::<Value>(&buf)
                        && tx.send(Some(v)).is_err() {
                            return;
                        }
                }
                let _ = tx.send(None);
            })
            .map_err(|e| e.to_string())?;
        log::info!("grab helper started ({})", if own { "the app's own" } else { "the extension's" });
        Ok(Self { child, stdin, rx, own, heard: false })
    }

    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        let data = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
        self.stdin.write_all(&(data.len() as u32).to_le_bytes())?;
        self.stdin.write_all(&data)?;
        self.stdin.flush()
    }
}

/// The extension + helper, as a direct download (keep this release's file up to date).
pub const DOWNLOAD: &str =
    "https://github.com/contactilliahowl-lang/elmntl-board-online/releases/download/grab-v1.5.3/ELMNTL-Grab-Chrome.zip";

/// The helper script: for the app's own download tools, and to keep the one installed with
/// the browser extension up to date.
pub const HELPER: &str = include_str!("../assets/grab/grab_host.py");

/// Replace an older installed helper. Returns the new version if it did.
pub fn update_helper() -> Option<String> {
    let cmd = helper_command()?;
    let script = cmd.get_args().map(PathBuf::from).find(|p| p.extension().is_some_and(|e| e == "py"))?;
    match replace_older(&script, HELPER) {
        Ok(Some(v)) => {
            log::info!("ELMNTL Grab helper updated to {v}");
            Some(v)
        }
        Ok(None) => None,
        Err(e) => {
            log::warn!("couldn't update the ELMNTL Grab helper: {e}");
            None
        }
    }
}

fn replace_older(script: &Path, new: &str) -> std::io::Result<Option<String>> {
    let version = |text: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix("VERSION = "))?;
        Some(line.trim().trim_matches('"').to_string())
    };
    let old = std::fs::read_to_string(script)?;
    let (Some(have), Some(ours)) = (version(&old), version(new)) else { return Ok(None) };
    if crate::update::parse_version(&have) >= crate::update::parse_version(&ours) {
        return Ok(None);
    }
    let tmp = script.with_extension(format!("{}.new", std::process::id()));
    std::fs::write(&tmp, new)?;
    if let Err(e) = std::fs::rename(&tmp, script) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(Some(ours))
}

/// Is ELMNTL Grab set up here? (Its helper; browsers don't tell other programs which
/// extensions they have.)
pub fn installed() -> bool {
    helper_command().is_some()
}

/// Start the download in the normal browser.
pub fn open_download() -> Result<(), String> {
    open_in_browser(DOWNLOAD)
}

/// Open a web page (http or https, nothing else) in the normal browser.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    let web = |s: &str| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s));
    if !web("https://") && !web("http://") {
        return Err("not a web link".into());
    }
    // The system knows the default browser. (On a thread: starting one can take a moment.)
    let url = url.to_string();
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let r = open_url(&url);
        if let Err(e) = &r {
            log::warn!("couldn't open {url}: {e}");
        }
        let _ = tx.send(r);
    });
    // (An error comes at once; no answer yet = the browser is starting.)
    rx.recv_timeout(std::time::Duration::from_millis(150)).unwrap_or(Ok(()))
}

#[cfg(windows)]
fn open_url(url: &str) -> Result<(), String> {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(hwnd: isize, verb: *const u16, file: *const u16, args: *const u16, dir: *const u16, show: i32) -> isize;
    }
    let file: Vec<u16> = url.encode_utf16().chain([0]).collect();
    const SHOW_NORMAL: i32 = 1;
    // SAFETY: `file` ends with a 0 and lives until the call returns; the others may be null.
    let r = unsafe { ShellExecuteW(0, std::ptr::null(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SHOW_NORMAL) };
    // (More than 32 = it worked.)
    if r > 32 { Ok(()) } else { Err(format!("Windows has no browser for it (code {r})")) }
}

#[cfg(not(windows))]
fn open_url(url: &str) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    Command::new(program).arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// How to start the helper: from the browser's native-messaging manifest that the
/// ELMNTL Grab installer wrote (its "path" is a .bat on Windows, a script on macOS).
fn helper_command() -> Option<Command> {
    for manifest in manifest_candidates() {
        let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let Some(path) = v["path"].as_str().map(PathBuf::from) else { continue };
        if !path.is_file() {
            continue;
        }
        if let Some(cmd) = command_for(&path) {
            return Some(cmd);
        }
    }
    None
}

fn manifest_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        // (ELMNTL_GRAB_DIR: another helper, for testing. Ignored in normal production runs.)
        let allow_override = cfg!(any(debug_assertions, test)) || crate::ffmpeg::test_copy();
        let dir = match allow_override.then(|| std::env::var_os("ELMNTL_GRAB_DIR")).flatten() {
            Some(d) => Some(PathBuf::from(d)),
            None => std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("ELMNTL Grab")),
        };
        if let Some(dir) = dir {
            out.push(dir.join("works.elmntl.grab.chrome.json"));
            out.push(dir.join("works.elmntl.grab.json"));
        }
    } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let sup = home.join("Library/Application Support");
        for d in [
            "Google/Chrome/NativeMessagingHosts",
            "Chromium/NativeMessagingHosts",
            "net.imput.helium/NativeMessagingHosts",
            "Mozilla/NativeMessagingHosts",
            "zen/NativeMessagingHosts",
        ] {
            out.push(sup.join(d).join("works.elmntl.grab.json"));
        }
        out.push(home.join(".config/google-chrome/NativeMessagingHosts/works.elmntl.grab.json"));
        out.push(home.join(".mozilla/native-messaging-hosts/works.elmntl.grab.json"));
    }
    out
}

/// A .bat written by the installer is `"python.exe" -u "grab_host.py" %*`: run python
/// directly (no cmd.exe in between, so closing the board really closes the helper).
fn command_for(path: &Path) -> Option<Command> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ext == "bat" || ext == "cmd" {
        let text = std::fs::read_to_string(path).ok()?;
        for line in text.lines() {
            let quoted: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
            if quoted.len() >= 2 && quoted[0].to_lowercase().ends_with(".exe") && Path::new(quoted[0]).is_file() {
                let mut c = Command::new(quoted[0]);
                c.arg("-u").arg(quoted[1]);
                return Some(c);
            }
        }
        let mut c = Command::new("cmd");
        c.arg("/C").arg(path);
        return Some(c);
    }
    Some(Command::new(path))
}

pub fn is_link(s: &str) -> bool {
    let s = s.trim();
    (s.starts_with("https://") || s.starts_with("http://")) && !s.contains(char::is_whitespace) && s.len() > 10
}

/// Where downloads for a board go until the board file has them (the extension's helper puts
/// its "send to board" downloads there too: `<app dir>\grabs`).
pub fn grabs_dir() -> PathBuf {
    crate::ffmpeg::app_dir().join("grabs")
}

pub fn is_grab(path: &Path) -> bool {
    path.starts_with(grabs_dir())
}

/// Videos saved into a board file go at the next start (they may be playing from there now).
const SAVED_LIST: &str = "saved.txt";
/// Downloads no board file took (a board never saved, a deleted item) go after this long.
const KEEP_GRABS_DAYS: u64 = 1;

/// A video the board file now holds: its download goes at the next start.
pub fn forget_later(path: &Path) {
    let list = grabs_dir().join(SAVED_LIST);
    let mut text = std::fs::read_to_string(&list).unwrap_or_default();
    let line = path.to_string_lossy();
    if text.len() < 2_000_000 && !text.lines().any(|l| l == line) {
        text.push_str(&line);
        text.push('\n');
        let _ = std::fs::write(&list, text);
    }
}

/// At the start: downloads that are in board files now, and old ones nothing took.
pub fn tidy_grabs() {
    tidy_grabs_in(&grabs_dir(), std::time::SystemTime::now());
}

fn tidy_grabs_in(dir: &Path, now: std::time::SystemTime) {
    let list = dir.join(SAVED_LIST);
    for line in std::fs::read_to_string(&list).unwrap_or_default().lines() {
        let p = PathBuf::from(line);
        if p.starts_with(dir) && p.is_file() {
            let _ = std::fs::remove_file(p);
        }
    }
    let _ = std::fs::remove_file(&list);
    let old = |p: &Path| {
        p.metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|d| d.as_secs() > KEEP_GRABS_DAYS * 24 * 3600))
    };
    for site in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        for f in std::fs::read_dir(&site).into_iter().flatten().flatten().map(|e| e.path()) {
            if f.is_file() && old(&f) {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

/// "Instagram", "X", ... for messages (the helper sends the real one when it's done).
pub fn platform_of(url: &str) -> String {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
    let host = host.trim_start_matches("www.").to_lowercase();
    const NAMES: [(&str, &str); 18] = [
        ("youtu", "YouTube"),
        ("tiktok", "TikTok"),
        ("instagram", "Instagram"),
        ("twitter", "X"),
        ("x.com", "X"),
        ("pinterest", "Pinterest"),
        ("pin.it", "Pinterest"),
        ("vimeo", "Vimeo"),
        ("reddit", "Reddit"),
        ("artstation", "ArtStation"),
        ("behance", "Behance"),
        ("facebook", "Facebook"),
        ("threads", "Threads"),
        ("bsky", "Bluesky"),
        ("tumblr", "Tumblr"),
        ("twitch", "Twitch"),
        ("dribbble", "Dribbble"),
        ("deviantart", "DeviantArt"),
    ];
    NAMES.iter().find(|(f, _)| host.contains(f)).map(|(_, n)| n.to_string()).unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_go_when_a_board_file_has_them_or_nothing_took_them() {
        let dir = std::env::temp_dir().join(format!("elmntl-grabs-{}", std::process::id()));
        let site = dir.join("Instagram");
        std::fs::create_dir_all(&site).unwrap();
        let (saved, fresh, outside) = (site.join("a.mp4"), site.join("b.jpg"), std::env::temp_dir().join(format!("elmntl-keep-{}.jpg", std::process::id())));
        for f in [&saved, &fresh, &outside] {
            std::fs::write(f, b"x").unwrap();
        }
        let list = format!("{}\n{}\n", saved.display(), outside.display());
        std::fs::write(dir.join(SAVED_LIST), list).unwrap();
        tidy_grabs_in(&dir, std::time::SystemTime::now());
        assert!(!saved.exists() && fresh.exists() && outside.exists(), "only listed ones inside the folder");
        tidy_grabs_in(&dir, std::time::SystemTime::now() + std::time::Duration::from_secs(2 * 24 * 3600));
        assert!(!fresh.exists(), "an old one nothing took");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn links_and_platforms() {
        assert!(is_link("https://www.instagram.com/p/abc/"));
        assert!(!is_link("hello https://x.com"));
        assert!(!is_link("C:\\files\\a.png"));
        assert_eq!(platform_of("https://x.com/user/status/1"), "X");
        assert_eq!(platform_of("https://www.youtube.com/watch?v=1"), "YouTube");
        assert_eq!(platform_of("https://example.org/a"), "example.org");
    }

    /// Talks to the real helper (needs ELMNTL Grab installed): `cargo test -- --ignored helper_answers_ping`.
    #[test]
    #[ignore]
    fn helper_answers_ping() {
        let mut h = Helper::spawn(helper_command(), false).expect("helper starts");
        h.send(&json!({ "action": "ping", "id": "t1" })).unwrap();
        let msg = h.rx.recv_timeout(std::time::Duration::from_secs(60)).expect("answer").expect("message");
        assert_eq!(msg["type"], "pong", "{msg}");
        println!("helper: {msg}");
    }

    #[test]
    fn older_helper_is_replaced() {
        let dir = std::env::temp_dir().join(format!("elmntl-grab-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("grab_host.py");
        std::fs::write(&script, "import os\nVERSION = \"1.5.3\"\n").unwrap();
        assert!(replace_older(&script, HELPER).unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&script).unwrap(), HELPER);
        assert_eq!(replace_older(&script, HELPER).unwrap(), None);
        for other in ["VERSION = \"99.0\"\n", "something else"] {
            std::fs::write(&script, other).unwrap();
            assert_eq!(replace_older(&script, HELPER).unwrap(), None);
            assert_eq!(std::fs::read_to_string(&script).unwrap(), other);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bat_is_unwrapped_to_python() {
        let dir = std::env::temp_dir().join(format!("elmntl-grab-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap(); // any existing .exe stands in for python
        let bat = dir.join("grab_host.bat");
        std::fs::write(&bat, format!("@echo off\r\n\"{}\" -u \"C:\\x\\grab_host.py\" %*\r\n", exe.display())).unwrap();
        let c = command_for(&bat).unwrap();
        if cfg!(windows) {
            assert_eq!(Path::new(c.get_program()), exe.as_path());
            let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            assert_eq!(args, ["-u", "C:\\x\\grab_host.py"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
