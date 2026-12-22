//! Things other programs on this PC hand to the app: the ELMNTL Grab extension's "send to
//! board" button. Its helper writes `<app_dir>\inbox\job-<id>.json`; taking the file away is
//! the answer "got it". `app.json` tells the helper which program to start if none answers.
//!
//! Also the app itself, opened again while a window is open and Settings > "Several windows
//! at once" is off: `{"show": true, "files": [...]}`, then that launch ends (`hand_to_open_window`).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};

const LOOK_EVERY: Duration = Duration::from_millis(400);
/// Nobody waits for older ones any more.
const TOO_OLD: Duration = Duration::from_secs(120);

/// Start looking. `wake` is called after something came.
pub fn watch(wake: impl Fn() + Send + 'static) -> Receiver<Value> {
    let (tx, rx) = crossbeam_channel::unbounded();
    let dir = crate::ffmpeg::app_dir().join("inbox");
    std::thread::spawn(move || {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!("inbox: {e}");
            return;
        }
        if (crate::install::running_installed() || crate::ffmpeg::test_copy())
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = std::fs::write(dir.join("app.json"), json!({ "exe": exe }).to_string());
        }
        loop {
            match take(&dir, &tx) {
                Ok(true) => wake(),
                Ok(false) => {}
                Err(()) => return, // the app is closing
            }
            std::thread::sleep(LOOK_EVERY);
        }
    });
    rx
}

fn take(dir: &Path, tx: &Sender<Value>) -> Result<bool, ()> {
    let mut any = false;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("job-") || !name.ends_with(".json") {
            continue;
        }
        // Only one window gets it: the one whose rename works.
        let mine = dir.join(format!("{name}.{}", std::process::id()));
        if std::fs::rename(e.path(), &mine).is_err() {
            continue;
        }
        let age = std::fs::metadata(&mine).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
        let text = std::fs::read_to_string(&mine).unwrap_or_default();
        let _ = std::fs::remove_file(&mine);
        match serde_json::from_str(&text) {
            Ok(v) if age.unwrap_or_default() < TOO_OLD => {
                tx.send(v).map_err(|_| ())?;
                any = true;
            }
            _ => log::warn!("inbox: ignored {name}"),
        }
    }
    Ok(any)
}

/// Most files one post (or one launch) may hand over.
const MAX_FILES: usize = 200;

/// The first window of the app holds `window.lock` while it's open.
static HELD: Mutex<Option<File>> = Mutex::new(None);

/// Called before the window opens. When another window of the app is open (same data folder)
/// and "Several windows at once" is off, it gets this launch's files (a double-clicked board, media
/// dropped onto the exe) and comes forward. True: handed over, this process ends.
pub fn hand_to_open_window() -> bool {
    let app = crate::ffmpeg::app_dir();
    let dir = app.join("inbox");
    let _ = std::fs::create_dir_all(&dir);
    let Ok(f) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(app.join("window.lock")) else { return false };
    if f.try_lock().is_ok() {
        *HELD.lock().unwrap() = Some(f); // the first window
        return false;
    }
    if crate::prefs::Prefs::load().many_windows {
        return false;
    }
    let (links, args): (Vec<_>, Vec<_>) = std::env::args_os().skip(1).take(MAX_FILES).partition(|a| is_link(a));
    let links: Vec<String> = links.into_iter().take(1).map(|l| l.to_string_lossy().into_owned()).collect();
    let files: Vec<String> = args
        .into_iter()
        .filter_map(|a| std::path::absolute(PathBuf::from(a)).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    // Written aside first, so the window never reads half of it.
    let id = format!("{:016x}", crate::online::random_u64());
    let tmp = dir.join(format!("show-{id}.tmp"));
    let job = json!({ "show": true, "files": files, "links": links }).to_string();
    if std::fs::write(&tmp, job).and_then(|()| std::fs::rename(&tmp, dir.join(format!("job-show-{id}.json")))).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false; // (then this one opens after all)
    }
    log::info!("another window is open: handed it {} file(s)", files.len());
    true
}

/// An `elmntl://` link given to the app (Windows hands it over when a browser opens one).
pub fn is_link(arg: &std::ffi::OsStr) -> bool {
    arg.to_str().is_some_and(|a| a.len() < 1024 && a.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("elmntl:")))
}

/// Let go of `window.lock` before an update starts the new version.
pub fn let_go() {
    HELD.lock().unwrap().take();
}

/// The files a second launch handed over: whole paths of existing files, the rest is checked
/// like files dropped on the window.
pub fn launch_files(list: &[Value]) -> Vec<PathBuf> {
    list.iter().take(MAX_FILES).filter_map(|v| v.as_str()).map(PathBuf::from).filter(|p| p.is_absolute() && p.exists()).collect()
}

/// The downloaded files named in a job: whole paths of existing photos and videos only.
pub fn media_files(list: &[Value]) -> Vec<std::path::PathBuf> {
    list.iter()
        .take(MAX_FILES)
        .filter_map(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file() && crate::media::is_allowed_ext(&crate::media::extension_of(p)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_media_files_are_taken() {
        let dir = std::env::temp_dir().join(format!("elmntl-inbox-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (jpg, exe) = (dir.join("a.jpg"), dir.join("b.exe"));
        std::fs::write(&jpg, b"x").unwrap();
        std::fs::write(&exe, b"x").unwrap();
        let list = [json!(jpg), json!(exe), json!("a.jpg"), json!(dir.join("gone.png")), json!(5)];
        assert_eq!(media_files(&list), [jpg]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jobs_are_taken_once() {
        let dir = std::env::temp_dir().join(format!("elmntl-inbox-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        std::fs::write(dir.join("app.json"), "{}").unwrap();
        std::fs::write(dir.join("job-1.tmp"), "half writt").unwrap();
        assert_eq!(take(&dir, &tx), Ok(false));
        std::fs::write(dir.join("job-1.json"), r#"{"url":"https://a"}"#).unwrap();
        std::fs::write(dir.join("job-2.json"), "broken").unwrap();
        assert_eq!(take(&dir, &tx), Ok(true));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [json!({"url": "https://a"})]);
        assert_eq!(take(&dir, &tx), Ok(false));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "only app.json and the half written one are left");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
