//! "Continue where you left off": the boards open in tabs (with the view of each and the
//! active tab), stored in `%LOCALAPPDATA%\ELMNTL Board\session.json` and reopened on launch.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    /// Index into `tabs` of the tab that was showing (None: the untitled board was).
    pub active: Option<usize>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SessionTab {
    /// The .elmb file (empty for a live board).
    #[serde(default)]
    pub path: PathBuf,
    /// A live board: its team copy (team.json).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<PathBuf>,
    /// Camera centre (world units) and zoom when the app was closed.
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

fn file() -> PathBuf {
    crate::ffmpeg::app_dir().join("session.json")
}

pub fn load() -> Session {
    std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn store(s: &Session) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(s) {
        // Write then rename, so a crash mid-write never leaves a broken session file.
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip() {
        let s = Session {
            tabs: vec![
                SessionTab { path: PathBuf::from("E:\\Boards\\a.elmb"), live: None, x: 10.0, y: -5.5, zoom: 0.25 },
                SessionTab { path: PathBuf::from("E:\\Boards\\Доска.elmb"), live: None, x: 0.0, y: 0.0, zoom: 1.0 },
                SessionTab { path: PathBuf::new(), live: Some(PathBuf::from("E:\\Team\\team.json")), x: 0.0, y: 0.0, zoom: 1.0 },
            ],
            active: Some(1),
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Session>(&json).unwrap(), s);
        // Garbage or an old/missing file means "nothing to restore", never a crash.
        assert_eq!(serde_json::from_str::<Session>("{}").ok(), None);
    }
}
