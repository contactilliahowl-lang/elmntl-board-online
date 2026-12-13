//! Updates from GitHub Releases (Windows).
//!
//! The repo is public: no token needed. The API allows 60 calls an hour per internet address
//! (shared by everyone behind it); if it refuses, the website's "latest" link answers.
//! A check runs a few seconds after start and every 10 minutes. When a newer release has the
//! portable zip, the HUD shows "Update to Vx"; clicking it downloads the zip (curl),
//! unpacks it (tar), swaps the exe (the running exe is renamed to .old, which Windows
//! allows; the new one is copied in its place) and restarts the app through the normal
//! quit flow (Save questions first). Dev builds (running from target\) don't update
//! themselves unless ELMNTL_UPDATE_TEST=1.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

pub const REPO: &str = "contactilliahowl-lang/elmntl-board-online";
pub const ASSET: &str = "ELMNTL-Board-Online-win64.zip";
/// Lightweight update zip (exe + icon + README only, no 105 MB ffmpeg): ~5-6 MB instead of 48 MB.
pub const UPDATE_ASSET: &str = "ELMNTL-Board-Online-update-win64.zip";
const EXE_NAME: &str = "ELMNTL Board Online.exe";
/// Ed25519 public key that every release update zip must be signed with (`src/bin/sign_release.rs`).
const UPDATE_PUBKEY_HEX: &str = "87b3f6d4f65a5aa12604fbdffe669690e0c47307e8120124a48f04693b1569e3";
const SIGN_DOMAIN: &[u8] = b"elmntl-board-update-v1:";
/// Often enough that a release reaches everyone within minutes (GitHub allows 60 checks an
/// hour per internet address without a token: 6 apps in one office use 36).
const CHECK_EVERY: Duration = Duration::from_secs(10 * 60);
/// "Later" on the update popup: ask again after this long.
const ASK_AGAIN: Duration = Duration::from_secs(3600);
const FIRST_CHECK: Duration = Duration::from_secs(4);

/// Set when the app should start its new version once it has closed (main.rs).
pub static RESTART: AtomicBool = AtomicBool::new(false);
/// The app's exe path from before the update (Windows may report the renamed .old one).
static EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[derive(Clone)]
pub enum State {
    Idle,
    Available { version: String, url: String, size: u64 },
    /// Downloading: (the release, to try again if it fails), its size, where it's going.
    Downloading { retry: Box<State>, size: u64, zip: PathBuf },
    /// Installed; the app restarts into it.
    Installed,
}

enum Done {
    Checked(Result<Option<(String, String, u64)>, String>),
    Installed(Result<String, String>),
}

pub struct Updater {
    pub state: State,
    rx: Option<Receiver<Done>>,
    next_check: Option<Instant>,
    /// The "Update now" popup is showing.
    pub popup: bool,
    /// When "Later" was clicked.
    later_at: Option<Instant>,
    /// "Check for updates" was clicked: what to say about it, and since when.
    asked: Option<(Asked, Instant)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Asked {
    Checking,
    Newest,
    Failed,
    /// This copy doesn't update itself.
    Off,
}

pub fn enabled() -> bool {
    let test_override = (cfg!(any(debug_assertions, test)) || crate::ffmpeg::test_copy()) && std::env::var("ELMNTL_UPDATE_TEST").is_ok();
    cfg!(windows) && ((!is_dev_build() && !crate::ffmpeg::test_copy()) || test_override)
}

/// (ELMNTL_UPDATE_EVERY=30: seconds, for testing.)
fn check_every() -> Duration {
    std::env::var("ELMNTL_UPDATE_EVERY").ok().and_then(|s| s.parse().ok()).map_or(CHECK_EVERY, Duration::from_secs)
}

fn is_dev_build() -> bool {
    std::env::current_exe().is_ok_and(|p| p.components().any(|c| c.as_os_str() == "target"))
}

fn work_dir() -> PathBuf {
    crate::ffmpeg::app_dir().join(if crate::server_app::wanted() { "update-server" } else { "update" })
}

impl Updater {
    pub fn new() -> Updater {
        // Leftovers of the last update.
        if let Ok(exe) = std::env::current_exe() {
            let olds = exe.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
            for f in olds.map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "old")) {
                let _ = std::fs::remove_file(f);
            }
        }
        let _ = std::fs::remove_dir_all(work_dir());
        Updater { state: State::Idle, rx: None, next_check: enabled().then(|| Instant::now() + FIRST_CHECK), popup: false, later_at: None, asked: None }
    }

    /// Call every frame. Returns a message for the user when something happened.
    pub fn poll(&mut self) -> Option<String> {
        if let Some(t) = self.next_check
            && Instant::now() >= t
            && self.rx.is_none()
            && matches!(self.state, State::Idle | State::Available { .. })
        {
            self.next_check = Some(Instant::now() + check_every());
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send(Done::Checked(check()));
            });
            self.rx = Some(rx);
        }
        let done = self.rx.as_ref()?.try_recv().ok()?;
        self.rx = None;
        match done {
            Done::Checked(Ok(Some((version, url, size)))) => {
                let new = !matches!(&self.state, State::Available { version: v, .. } if *v == version);
                self.state = State::Available { version: version.clone(), url, size };
                let asked = self.asked.take().is_some_and(|(a, _)| a == Asked::Checking);
                if new || asked || self.later_at.is_some_and(|t| t.elapsed() >= ASK_AGAIN) {
                    self.popup = true;
                    self.later_at = None;
                }
                new.then(|| format!("Update V{version} is available"))
            }
            Done::Checked(Ok(None)) => {
                log::info!("update check: up to date");
                self.answer(Asked::Newest);
                None
            }
            Done::Checked(Err(e)) => {
                log::warn!("update check failed: {e}");
                self.answer(Asked::Failed);
                None // quiet: no internet etc.
            }
            Done::Installed(Ok(version)) => {
                self.state = State::Installed;
                Some(format!("Updated to V{version} - restarting"))
            }
            Done::Installed(Err(e)) => {
                if let State::Downloading { retry, .. } = std::mem::replace(&mut self.state, State::Idle) {
                    self.state = *retry; // the Update button comes back
                }
                Some(format!("Update failed: {e}"))
            }
        }
    }

    /// When the next check is due (the app has to be awake for it, also when nothing moves).
    pub fn due(&self) -> Option<Instant> {
        self.next_check.filter(|_| self.rx.is_none() && matches!(self.state, State::Idle | State::Available { .. }))
    }

    /// Look right now (a studio said this app is too old).
    pub fn check_now(&mut self) {
        if enabled() && self.rx.is_none() {
            self.next_check = Some(Instant::now());
            self.later_at = self.later_at.and(Instant::now().checked_sub(ASK_AGAIN));
        }
    }

    /// "Check for updates" clicked. A version that's known already is offered right away.
    pub fn ask(&mut self) {
        if matches!(self.state, State::Available { .. }) {
            self.popup = true;
            return;
        }
        if !matches!(self.state, State::Idle) || self.checking() {
            return;
        }
        if !enabled() {
            self.asked = Some((Asked::Off, Instant::now()));
            return;
        }
        // (A check that's on its way already answers this one too.)
        self.asked = Some((Asked::Checking, Instant::now()));
        self.check_now();
    }

    fn answer(&mut self, a: Asked) {
        if self.checking() {
            self.asked = Some((a, Instant::now()));
        }
    }

    fn checking(&self) -> bool {
        matches!(self.asked, Some((Asked::Checking, _)))
    }

    /// The "Check for updates" button's text: the answer stays on it for a while.
    pub fn ask_label(&self) -> &'static str {
        match self.asked {
            Some((Asked::Checking, _)) => "Checking for updates...",
            Some((a, t)) if t.elapsed() < Duration::from_secs(20) => match a {
                Asked::Newest => "You have the newest version",
                Asked::Failed => "Couldn't check, try again",
                _ => "This copy doesn't update itself",
            },
            _ => "Check for updates",
        }
    }

    /// Popup's "Later": the pill stays; the popup comes back in an hour.
    pub fn later(&mut self) {
        self.popup = false;
        self.later_at = Some(Instant::now());
    }

    /// "Update" clicked: download + install in the background.
    /// (The newest one at that moment: another release may have come since it was found.)
    pub fn start_install(&mut self) {
        let State::Available { version, url, size } = self.state.clone() else { return };
        let dir = work_dir();
        let zip = dir.join("update.zip");
        self.state = State::Downloading { retry: Box::new(self.state.clone()), size, zip: zip.clone() };
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let (version, url) = newest(check(), version, url);
            let _ = tx.send(Done::Installed(install(&url, &dir, &zip).map(|_| version)));
        });
        self.rx = Some(rx);
    }

    /// 0..1 while downloading.
    pub fn progress(&self) -> Option<f32> {
        match &self.state {
            State::Downloading { size, zip, .. } => {
                let got = std::fs::metadata(zip).map_or(0, |m| m.len());
                Some(if *size > 0 { (got as f32 / *size as f32).min(1.0) } else { 0.0 })
            }
            _ => None,
        }
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
}

/// What to install: what GitHub has now, or if it doesn't answer, what was found before.
fn newest(now: Result<Option<(String, String, u64)>, String>, version: String, url: String) -> (String, String) {
    match now {
        Ok(Some((v, u, _))) if parse_version(&v) > parse_version(&version) => {
            log::info!("update: V{v} came out meanwhile, taking that instead of V{version}");
            (v, u)
        }
        _ => (version, url),
    }
}

fn curl() -> Command {
    let mut c = Command::new(crate::install::system_program("curl.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Enforce HTTPS only (including across redirects) so updates can never downgrade to HTTP/file.
    c.args(["-sS", "-f", "-L", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "15"])
        .args(["-H", "X-GitHub-Api-Version: 2022-11-28", "-A", "elmntl-board-online"]);
    c
}

/// Strict release tag check (prevents path traversal or query injection into GitHub release URLs).
/// Allows `v0.7.0`, `v0.7.0R`, or `v0.7.0-R` (optional short alphanumeric suffix).
pub fn is_valid_tag(tag: &str) -> bool {
    let body = tag.strip_prefix('v').or_else(|| tag.strip_prefix('V')).unwrap_or(tag);
    let (core, suffix) = match body.split_once('-') {
        Some((c, s)) => (c, s),
        None => {
            let cut = body.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(body.len());
            (&body[..cut], &body[cut..])
        }
    };
    let parts: Vec<&str> = core.split('.').collect();
    let core_ok = (2..=3).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()));
    let suffix_ok = suffix.len() <= 12 && suffix.bytes().all(|b| b.is_ascii_alphanumeric());
    core_ok && suffix_ok
}

/// True when we don't need ffmpeg bundled in the update zip (server copy, or ffmpeg is already there).
fn prefer_light_asset() -> bool {
    if crate::server_app::wanted() {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("ffmpeg").join("ffmpeg.exe").is_file() || d.join("ffmpeg.exe").is_file()))
        .unwrap_or(false)
}

fn run(mut c: Command) -> Result<Vec<u8>, String> {
    let out = c.output().map_err(|e| format!("couldn't run curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

/// (major, minor, patch) of "v0.4.1" / "0.7.0R" / "0.7.0-R".
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let body = s.trim().trim_start_matches(['v', 'V']);
    let core = body.split('-').next().unwrap_or(body);
    let num = |p: &str| {
        let digits: &str = p.split(|c: char| !c.is_ascii_digit()).next().unwrap_or("");
        (!digits.is_empty()).then(|| digits.parse::<u32>().ok()).flatten()
    };
    let mut it = core.split('.').map(num);
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

/// The latest release, if it's newer than this app: (version, download url, size).
fn check() -> Result<Option<(String, String, u64)>, String> {
    check_api().or_else(|e| {
        log::info!("update check: asking the website, the API said: {e}");
        check_web().map_err(|w| format!("{e}; {w}"))
    })
}

/// Same answer from the website's "latest" download link (no limit per address).
fn check_web() -> Result<Option<(String, String, u64)>, String> {
    let assets: &[&str] = if prefer_light_asset() { &[UPDATE_ASSET, ASSET] } else { &[ASSET] };
    let mut last_err = String::from("no release asset");
    for asset in assets {
        let mut c = curl();
        c.args(["-I", "--max-time", "30"]).arg(format!("https://github.com/{REPO}/releases/latest/download/{asset}"));
        let heads = match run(c) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                last_err = e;
                continue;
            }
        };
        let Some((version, size)) = read_redirects(&heads) else {
            last_err = "no version in the answer".into();
            continue;
        };
        if !is_valid_tag(&version) {
            last_err = format!("odd version {version}");
            continue;
        }
        if parse_version(&version) <= parse_version(&current_version()) {
            return Ok(None);
        }
        let url = format!("https://github.com/{REPO}/releases/download/v{version}/{asset}");
        return Ok(Some((version, url, size)));
    }
    Err(last_err)
}

/// Version and size from the headers of the redirects to the file.
fn read_redirects(heads: &str) -> Option<(String, u64)> {
    let field = |name: &str| {
        let name = name.to_string();
        heads.lines().filter_map(move |l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(&name).then(|| v.trim().to_string())
        })
    };
    let tag = field("location").find_map(|l| l.split_once("/releases/download/v")?.1.split('/').next().map(str::to_string))?;
    parse_version(&tag)?;
    Some((tag, field("content-length").last().and_then(|n| n.parse().ok()).unwrap_or(0)))
}

fn check_api() -> Result<Option<(String, String, u64)>, String> {
    let mut c = curl();
    // (a check that never ends would block all later ones)
    c.args(["--max-time", "30", "-H", "Accept: application/vnd.github+json"]).arg(format!("https://api.github.com/repos/{REPO}/releases/latest"));
    let body = run(c)?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("no releases yet")?;
    if !is_valid_tag(tag) {
        return Err(format!("odd version {tag}"));
    }
    let (Some(latest), Some(mine)) = (parse_version(tag), parse_version(&current_version())) else {
        return Err(format!("odd version {tag}"));
    };
    if latest <= mine {
        return Ok(None);
    }
    let assets = v["assets"].as_array().ok_or_else(|| format!("release {tag} has no assets"))?;
    let find_asset = |name: &str| assets.iter().find(|x| x["name"].as_str() == Some(name));
    let (chosen_name, asset) = if prefer_light_asset()
        && let Some(a) = find_asset(UPDATE_ASSET)
    {
        (UPDATE_ASSET, a)
    } else if let Some(a) = find_asset(ASSET) {
        (ASSET, a)
    } else {
        return Err(format!("release {tag} has no {ASSET}"));
    };
    // (The website's link: the API's own one counts against the 60 calls an hour.)
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{chosen_name}");
    let size = asset["size"].as_u64().unwrap_or(0);
    Ok(Some((tag.trim_start_matches(['v', 'V']).to_string(), url, size)))
}

fn old_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

fn find_file(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
        if p.is_dir() && depth > 0
            && let Some(f) = find_file(&p, name, depth - 1)
        {
            return Some(f);
        }
    }
    None
}

fn from_hex<const N: usize>(s: &str) -> Result<[u8; N], String> {
    let s = s.trim();
    if s.len() != N * 2 {
        return Err("invalid signature format".into());
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| "invalid signature hex".to_string())?;
    }
    Ok(out)
}

/// Verify Ed25519 signature over `SIGN_DOMAIN || blake3(zip)` before unpacking or executing anything.
fn verify_signature(zip: &Path, sig_hex: &str, pubkey_hex: &str) -> Result<(), String> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let pk = VerifyingKey::from_bytes(&from_hex::<32>(pubkey_hex)?).map_err(|_| "bad public key".to_string())?;
    let sig = Signature::from_bytes(&from_hex::<64>(sig_hex)?);
    let mut h = blake3::Hasher::new();
    let f = std::fs::File::open(zip).map_err(|e| format!("couldn't read update: {e}"))?;
    h.update_reader(f).map_err(|e| format!("couldn't hash update: {e}"))?;
    let mut msg = [0u8; 55];
    msg[..23].copy_from_slice(SIGN_DOMAIN);
    msg[23..55].copy_from_slice(h.finalize().as_bytes());
    pk.verify(&msg, &sig).map_err(|_| "update signature check failed (refusing to install)".to_string())
}

fn install(url: &str, dir: &Path, zip: &Path) -> Result<(), String> {
    let expected_prefix = format!("https://github.com/{REPO}/releases/download/");
    if !url.starts_with(&expected_prefix) {
        return Err("refusing update from unexpected address".into());
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut c = curl();
    c.arg("-o").arg(zip).arg(url);
    run(c).map_err(|e| format!("download failed: {e}"))?;

    // Download and cryptographically verify the release signature BEFORE unpacking.
    let mut sig_cmd = curl();
    sig_cmd.args(["--max-time", "30"]).arg(format!("{url}.sig"));
    let sig_bytes = match run(sig_cmd) {
        Ok(b) => b,
        Err(_) => {
            let _ = std::fs::remove_file(zip);
            return Err("update signature is missing (refusing to install)".into());
        }
    };
    let sig_text = String::from_utf8_lossy(&sig_bytes);
    if let Err(e) = verify_signature(zip, &sig_text, UPDATE_PUBKEY_HEX) {
        let _ = std::fs::remove_file(zip);
        return Err(e);
    }

    let unpacked = dir.join("new");
    std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    let mut tar = Command::new(crate::install::system_program("tar.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar.creation_flags(0x0800_0000);
    }
    tar.arg("-xf").arg(zip).arg("-C").arg(&unpacked);
    run(tar).map_err(|e| format!("couldn't unpack the update: {e}"))?;
    let new_exe = find_file(&unpacked, EXE_NAME, 2).ok_or("the update has no app in it")?;
    let new_dir = new_exe.parent().expect("file has a folder").to_path_buf();

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let _ = EXE.set(exe.clone());
    let app_dir = exe.parent().ok_or("no app folder")?.to_path_buf();
    let old = old_path(&exe);
    // (An .old one can still be in use: then it's moved out of the way under another name.)
    if std::fs::remove_file(&old).is_err() && old.exists() {
        let _ = std::fs::rename(&old, app_dir.join(format!("{:08x}.old", crate::online::random_u64() as u32)));
    }
    std::fs::rename(&exe, &old).map_err(|e| format!("can't replace the app (is the folder read-only?): {e}"))?;
    if let Err(e) = std::fs::copy(&new_exe, &exe) {
        let _ = std::fs::rename(&old, &exe); // put the old one back
        return Err(format!("can't write the new app: {e}"));
    }
    // ffmpeg + small files: only what's missing (ffmpeg may be in use).
    let extras: &[&str] = if crate::server_app::wanted() { &[] } else { &["ffmpeg\\ffmpeg.exe", "icon.ico", "README.txt"] };
    for name in extras {
        let (src, dst) = (new_dir.join(name), app_dir.join(name));
        if src.is_file() && (!dst.exists() || !name.starts_with("ffmpeg")) {
            if let Some(d) = dst.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::copy(&src, &dst);
        }
    }
    let _ = std::fs::remove_file(zip);
    let _ = std::fs::remove_dir_all(&unpacked);
    Ok(())
}

/// After the app closed: start the (new) exe.
pub fn restart_if_asked() {
    if RESTART.load(Ordering::Relaxed)
        && let Some(exe) = EXE.get().cloned().or_else(|| std::env::current_exe().ok())
    {
        let mut c = Command::new(&exe);
        if crate::server_app::wanted() {
            c.args(["--server", "--tray"]);
        }
        let _ = c.current_dir(exe.parent().unwrap_or(Path::new("."))).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_for_updates_gets_an_answer() {
        let mut u = Updater { state: State::Idle, rx: None, next_check: None, popup: false, later_at: None, asked: None };
        let answer = |u: &mut Updater, d: Done| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            tx.send(d).unwrap();
            u.rx = Some(rx);
            u.poll();
        };
        answer(&mut u, Done::Checked(Ok(None)));
        assert_eq!(u.ask_label(), "Check for updates", "nobody asked");
        for (d, label) in [(Ok(None), "You have the newest version"), (Err("no internet".to_string()), "Couldn't check, try again")] {
            u.asked = Some((Asked::Checking, Instant::now()));
            assert_eq!(u.ask_label(), "Checking for updates...");
            answer(&mut u, Done::Checked(d));
            assert_eq!(u.ask_label(), label);
        }
        // Found: the popup opens, also if "Later" was clicked for this one before.
        u.state = State::Available { version: "9.0.0".into(), url: String::new(), size: 1 };
        u.later();
        u.asked = Some((Asked::Checking, Instant::now()));
        answer(&mut u, Done::Checked(Ok(Some(("9.0.0".into(), String::new(), 1)))));
        assert!(u.popup);
        u.later();
        u.ask(); // known already
        assert!(u.popup);
    }

    #[test]
    fn versions_compare() {
        assert_eq!(parse_version("v0.4.1"), Some((0, 4, 1)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("beta"), None);
    }

    #[test]
    fn the_newest_is_installed() {
        let pick = |now| newest(now, "0.5.1".into(), "old".into());
        assert_eq!(pick(Ok(Some(("0.5.2".into(), "new".into(), 1)))), ("0.5.2".to_string(), "new".to_string()));
        for same in [Ok(Some(("0.5.1".into(), "new".into(), 1))), Ok(None), Err("offline".into())] {
            assert_eq!(pick(same), ("0.5.1".to_string(), "old".to_string()));
        }
    }

    #[test]
    fn website_answer_has_version_and_size() {
        let heads = "HTTP/1.1 302 Found\r\nLocation: https://github.com/a/b/releases/download/v0.5.1/x.zip\r\nContent-Length: 0\r\n\r\n\
                     HTTP/1.1 302 Found\r\nlocation: https://release-assets.example.com/1?sp=r\r\nContent-Length: 0\r\n\r\n\
                     HTTP/1.1 200 OK\r\ncontent-length: 49894616\r\n\r\n";
        assert_eq!(read_redirects(heads), Some(("0.5.1".to_string(), 49894616)));
        assert_eq!(read_redirects("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n"), None);
    }

    #[test]
    fn signature_verification_rejects_tampering() {
        use ed25519_dalek::{Signer, SigningKey};
        let dir = std::env::temp_dir().join(format!("elmntl-sig-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("u.zip");
        std::fs::write(&zip, b"authentic release archive").unwrap();
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk_hex: String = sk.verifying_key().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
        let mut msg = [0u8; 55];
        msg[..23].copy_from_slice(SIGN_DOMAIN);
        msg[23..55].copy_from_slice(blake3::hash(b"authentic release archive").as_bytes());
        let sig_hex: String = sk.sign(&msg).to_bytes().iter().map(|b| format!("{b:02x}")).collect();
        verify_signature(&zip, &sig_hex, &pk_hex).unwrap();
        // Tampered zip must fail.
        std::fs::write(&zip, b"tampered release archive!").unwrap();
        assert!(verify_signature(&zip, &sig_hex, &pk_hex).is_err());
        // Valid & invalid tags.
        assert!(is_valid_tag("v0.6.21"));
        assert!(is_valid_tag("v0.7.0R"));
        assert!(is_valid_tag("v0.7.0-R"));
        assert_eq!(parse_version("v0.7.0R"), Some((0, 7, 0)));
        assert_eq!(parse_version("0.7.0-R"), Some((0, 7, 0)));
        assert_eq!(parse_version("0.7.1R"), Some((0, 7, 1)));
        assert!(!is_valid_tag("v0.6.21/../../evil"));
        assert!(!is_valid_tag("v0.6.21?foo=bar"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks GitHub both ways (needs internet, and ELMNTL_FAKE_VERSION=0.1.0).
    #[test]
    #[ignore]
    fn both_checks_agree() {
        let (a, w) = (check_api().unwrap().unwrap(), check_web().unwrap().unwrap());
        assert_eq!((&a.0, a.2), (&w.0, w.2));
        let dir = std::env::temp_dir().join(format!("elmntl-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = curl();
        c.args(["-H", "Accept: application/octet-stream", "-o"]).arg(dir.join("u.zip")).arg(&w.1);
        run(c).unwrap();
        assert_eq!(std::fs::metadata(dir.join("u.zip")).unwrap().len(), w.2);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// This app's version. ELMNTL_FAKE_VERSION=0.1.0 pretends to be older (test copies / debug builds only).
fn current_version() -> String {
    if (cfg!(any(debug_assertions, test)) || crate::ffmpeg::test_copy())
        && let Ok(v) = std::env::var("ELMNTL_FAKE_VERSION")
    {
        return v;
    }
    env!("CARGO_PKG_VERSION").to_string()
}
