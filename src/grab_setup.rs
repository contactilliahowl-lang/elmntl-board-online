//! The app's own download tools, so pasting post links needs nothing installed (Windows).
//!
//! First use (or a few seconds after the first start, in the background): Python's official
//! "embeddable" package + pip + yt-dlp + gallery-dl go into `<app_dir>\grab\python`, private
//! to this app. They're built in a temporary folder and renamed when complete, so a half
//! finished setup is never used. The helper script (`grab_host.py`) is the same one the
//! browser extension uses; it updates yt-dlp / gallery-dl by itself when a site fails.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

/// Fixed files, checked by fingerprint (blake3). pip gets the rest from PyPI.
const PYTHON: (&str, &str) = (
    "https://www.python.org/ftp/python/3.13.17/python-3.13.17-embed-amd64.zip",
    "86a0a371c32a6c0182bd4a7dcdaebb658a6c50c5a1b9afc45720210c9a17fe23",
);
const PIP: (&str, &str) = (
    "https://files.pythonhosted.org/packages/81/58/267b69da183283de67d6f1567dca30b7725f556a5a96451a096e426097e4/pip-26.3.1-py3-none-any.whl",
    "c8d7dc5c10a6ef3838ced8cc55a785d0a69d07b38222aa866fbc39332b9fa9b7",
);

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Missing,
    Working,
    Ready,
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Missing);

/// Also holds the helper script and its log.
pub fn dir() -> PathBuf {
    crate::ffmpeg::app_dir().join("grab")
}

fn python() -> PathBuf {
    dir().join("python").join("python.exe")
}

pub fn state() -> State {
    let mut s = STATE.lock().unwrap();
    if *s != State::Working && python().is_file() {
        *s = State::Ready;
    } else if *s == State::Ready {
        *s = State::Missing; // deleted meanwhile
    }
    s.clone()
}

/// Get the tools in the background, unless they're there or on their way.
pub fn start() {
    if matches!(state(), State::Ready | State::Working) {
        return;
    }
    let mut s = STATE.lock().unwrap();
    if *s == State::Working {
        return;
    }
    if !cfg!(windows) {
        *s = State::Failed("only on Windows".into());
        return;
    }
    *s = State::Working;
    drop(s);
    std::thread::spawn(|| {
        let t = std::time::Instant::now();
        let result = set_up(&dir());
        match &result {
            Ok(()) => log::info!("download tools ready ({:.0} s)", t.elapsed().as_secs_f32()),
            Err(e) => log::warn!("download tools: {e}"),
        }
        *STATE.lock().unwrap() = result.map_or_else(State::Failed, |()| State::Ready);
    });
}

/// They don't run: the next `start` gets them again.
pub fn discard() {
    let old = dir().join(format!("old-{:08x}", crate::online::random_u64() as u32));
    let _ = std::fs::rename(dir().join("python"), &old);
    let _ = std::fs::remove_dir_all(&old);
}

/// How to start the helper with them.
pub fn command() -> Option<Command> {
    if state() != State::Ready {
        return None;
    }
    let script = dir().join("grab_host.py");
    let ours = crate::grab::HELPER;
    if std::fs::read_to_string(&script).map_or(true, |s| s != ours) {
        std::fs::write(&script, ours).ok()?;
    }
    let mut c = Command::new(python());
    c.args(["-X", "utf8", "-u"]).arg(script);
    Some(c)
}

fn set_up(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    clean(dir);
    let work = dir.join(format!("setup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let site = work.join("python").join("Lib").join("site-packages");
    std::fs::create_dir_all(&site).map_err(|e| e.to_string())?;
    let result = build(&work, &site).and_then(|()| {
        let (new, real) = (work.join("python"), dir.join("python"));
        // (a virus scanner may still be looking at the new files)
        for wait in [300, 1000, 3000, 0] {
            if real.join("python.exe").is_file() || std::fs::rename(&new, &real).is_ok() {
                return Ok(()); // (another window of the app may have been faster)
            }
            std::thread::sleep(Duration::from_millis(wait));
        }
        Err("couldn't put them in place".into())
    });
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn build(work: &Path, site: &Path) -> Result<(), String> {
    let python = work.join("python");
    fetch(PYTHON, &work.join("python.zip"))?;
    unpack(&work.join("python.zip"), &python)?;
    fetch(PIP, &work.join("pip.zip"))?;
    unpack(&work.join("pip.zip"), site)?;
    // The package ignores installed modules until this line is switched on.
    let pth = std::fs::read_dir(&python)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "_pth"))
        .ok_or("Python's package looks different")?;
    let text = std::fs::read_to_string(&pth).map_err(|e| e.to_string())?;
    std::fs::write(&pth, text.replace("#import site", "import site")).map_err(|e| e.to_string())?;

    let exe = python.join("python.exe");
    let mut c = Command::new(&exe);
    c.args(["-X", "utf8", "-m", "pip", "install", "--no-cache-dir", "--disable-pip-version-check", "--no-warn-script-location"])
        .args(["--only-binary", ":all:", "yt-dlp[default,curl-cffi]", "gallery-dl"]);
    run(c, "pip")?;
    let mut c = Command::new(&exe);
    c.args(["-X", "utf8", "-c", "import yt_dlp, gallery_dl"]);
    run(c, "the new tools")
}

fn fetch((url, hash): (&str, &str), to: &Path) -> Result<(), String> {
    let mut c = Command::new(crate::install::system_program("curl.exe"));
    c.args(["-sS", "-L", "--fail", "--retry", "2", "--connect-timeout", "20", "--speed-limit", "5000", "--speed-time", "30", "-o"])
        .arg(to)
        .arg(url);
    run(c, "download")?;
    let got = blake3::hash(&std::fs::read(to).map_err(|e| e.to_string())?);
    if got.to_hex().as_str() != hash {
        return Err(format!("{url} isn't the expected file ({got})"));
    }
    Ok(())
}

fn unpack(zip: &Path, to: &Path) -> Result<(), String> {
    let mut c = Command::new(crate::install::system_program("tar.exe"));
    c.arg("-xf").arg(zip).arg("-C").arg(to);
    run(c, "unpack")
}

fn run(mut c: Command, what: &str) -> Result<(), String> {
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().map_err(|e| format!("{what}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(if out.stderr.is_empty() { &out.stdout } else { &out.stderr }).into_owned();
    Err(format!("{what}: {}", text.trim().lines().last().unwrap_or("failed")))
}

/// Folders of setups that never finished (not ones of another window that's busy now).
fn clean(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(1800));
        if (name.starts_with("setup-") || name.starts_with("old-")) && old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Downloads the real tools (about 25 MB): `cargo test -- --ignored sets_up`.
    #[test]
    #[ignore]
    fn sets_up() {
        let dir = std::env::temp_dir().join(format!("elmntl grab setup {}", std::process::id()));
        set_up(&dir).unwrap();
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["python"], "nothing left behind");
        let mut c = Command::new(dir.join("python").join("python.exe"));
        c.args(["-X", "utf8", "-m", "gallery_dl", "--version"]);
        run(c, "gallery-dl").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
