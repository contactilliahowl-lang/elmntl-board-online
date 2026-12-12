//! "Download media from socials": the same downloader as the ELMNTL Grab browser extension.
//!
//! The extension talks to a small local helper (`grab_host.py`, installed with it) that runs
//! yt-dlp (video) and gallery-dl (photos / mixed posts). The board starts that same helper
//! and speaks its protocol: each message is a 4-byte little-endian length + UTF-8 JSON, on
//! the helper's stdin (to it) and stdout (from it). Downloaded files land in the helper's
//! usual folder (Downloads\ELMNTL Grabs\<site>) and are then imported onto the board.
//!
//! Logins (Instagram, X...) come from the Zen/Firefox profile, like the helper does for
//! Firefox builds of the extension; without one, public posts still work.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Instant;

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
}

/// What the app should do after `Grabber::poll`.
pub enum Event {
    Done { job: Job, files: Vec<PathBuf>, warning: Option<String> },
    Failed { job: Job, message: String },
}

pub struct Grabber {
    helper: Option<Helper>,
    pub jobs: Vec<Job>,
    next_id: u64,
    /// When the first job of the current batch started (for the purple fade-in).
    pub busy_since: Option<Instant>,
    /// When the last batch ended (for the fade-out).
    pub idle_since: Option<Instant>,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Option<Value>>, // None = helper exited
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Grabber {
    pub fn new() -> Self {
        Self { helper: None, jobs: Vec::new(), next_id: 1, busy_since: None, idle_since: None }
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Start downloading `url`. Err = couldn't start (message for the user).
    pub fn start(&mut self, url: &str, owner: u64, anchor: DVec2) -> Result<(), String> {
        let url = url.trim().to_string();
        if !is_link(&url) {
            return Err("That doesn't look like a link".into());
        }
        if self.helper.is_none() {
            self.helper = Some(Helper::spawn()?);
        }
        let id = format!("board-{}-{}", std::process::id(), self.next_id);
        self.next_id += 1;
        let msg = json!({
            "action": "download",
            "id": id,
            "url": url,
            "quality": "full",
            "folder": "",
            "useCookies": true,
            "browser": "zen",
            "cookies": null,
        });
        if let Err(e) = self.helper.as_mut().expect("just set").send(&msg) {
            self.helper = None;
            return Err(format!("Download helper stopped: {e}"));
        }
        if self.jobs.is_empty() {
            self.busy_since = Some(Instant::now());
        }
        self.jobs.push(Job {
            id,
            platform: platform_of(&url),
            percent: None,
            text: "Starting…".into(),
            owner,
            anchor,
        });
        Ok(())
    }

    /// Read what the helper said since last frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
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
        for msg in msgs {
            self.handle(msg, &mut events);
        }
        if exited {
            self.helper = None;
            for job in std::mem::take(&mut self.jobs) {
                events.push(Event::Failed { job, message: "the download helper stopped".into() });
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
        self.jobs.clear();
        if self.busy_since.take().is_some() {
            self.idle_since = Some(Instant::now());
        }
    }
}

impl Helper {
    fn spawn() -> Result<Self, String> {
        let mut cmd = helper_command()?;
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
        log::info!("grab helper started");
        Ok(Self { child, stdin, rx })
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

/// The newest helper travels with the app, so a fix reaches everyone with the app's update
/// (the browser extension uses the same file).
const HELPER: &str = include_str!("../assets/grab/grab_host.py");

/// Replace an older installed helper. Returns the new version if it did.
pub fn update_helper() -> Option<String> {
    let cmd = helper_command().ok()?;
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
    helper_command().is_ok()
}

/// Start the download in the normal browser.
pub fn open_download() -> Result<(), String> {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("open")
    };
    c.arg(DOWNLOAD).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// How to start the helper: from the browser's native-messaging manifest that the
/// ELMNTL Grab installer wrote (its "path" is a .bat on Windows, a script on macOS).
fn helper_command() -> Result<Command, String> {
    for manifest in manifest_candidates() {
        let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let Some(path) = v["path"].as_str().map(PathBuf::from) else { continue };
        if !path.is_file() {
            continue;
        }
        if let Some(cmd) = command_for(&path) {
            return Ok(cmd);
        }
    }
    Err("ELMNTL Grab isn't set up on this PC: File > Download Chrome extension, then follow START HERE in the zip".into())
}

fn manifest_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        // (ELMNTL_GRAB_DIR: another helper, for testing. Test copies never touch the real one.)
        let dir = match std::env::var_os("ELMNTL_GRAB_DIR") {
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
        let mut h = Helper::spawn().expect("helper starts");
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
