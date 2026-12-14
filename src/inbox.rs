//! Things other programs on this PC hand to the app: the ELMNTL Grab extension's "send to
//! board" button. Its helper writes `<app_dir>\inbox\job-<id>.json`; taking the file away is
//! the answer "got it". `app.json` tells the helper which program to start if none answers.

use std::path::Path;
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

/// Most files one post may hand over.
const MAX_FILES: usize = 200;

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
