//! Recently opened/saved boards ("Recent" menu). Stored as a JSON list of paths in the
//! app's cache folder (`%LOCALAPPDATA%\ELMNTL Board\recent.json` on Windows).

use std::path::{Path, PathBuf};

/// The menu shows the first few, its "Show all" list every one.
pub const MAX: usize = 30;

fn file() -> PathBuf {
    crate::ffmpeg::app_dir().join("recent.json")
}

pub fn load() -> Vec<PathBuf> {
    std::fs::read(file())
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok())
        .unwrap_or_default()
}

pub fn save(list: &[PathBuf]) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(list) {
        let _ = std::fs::write(path, json);
    }
}

/// Windows paths are case-insensitive: treat `E:\a.elmb` and `e:\A.elmb` as the same board.
pub fn same(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Put `path` at the top of the list (moving it if it's already there) and save.
pub fn add(list: &mut Vec<PathBuf>, path: &Path) {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    insert_front(list, path);
    save(list);
}

fn insert_front(list: &mut Vec<PathBuf>, path: PathBuf) {
    list.retain(|p| !same(p, &path));
    list.insert(0, path);
    list.truncate(MAX);
}

pub fn remove(list: &mut Vec<PathBuf>, path: &Path) {
    list.retain(|p| !same(p, path));
    save(list);
}

pub fn clear(list: &mut Vec<PathBuf>) {
    list.clear();
    save(list);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_no_duplicates_capped() {
        let mut list = Vec::new();
        for i in 0..MAX + 2 {
            insert_front(&mut list, PathBuf::from(format!("C:\\boards\\b{i}.elmb")));
        }
        assert_eq!(list.len(), MAX);
        assert_eq!(list[0], PathBuf::from(format!("C:\\boards\\b{}.elmb", MAX + 1)));
        insert_front(&mut list, PathBuf::from("C:\\boards\\b5.elmb"));
        assert_eq!(list.len(), MAX);
        assert_eq!(list[0], PathBuf::from("C:\\boards\\b5.elmb"));
        assert_eq!(list.iter().filter(|p| p.ends_with("b5.elmb")).count(), 1);
    }
}
