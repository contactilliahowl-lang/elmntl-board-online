//! One shared board on the server's disk:
//!   <root>\<board name>\board.json          items + media list (written to .tmp, then renamed)
//!   <root>\<board name>\media\<file>        the files, once each
//!   <root>\<board name>\.parts\<key>        files still arriving (continued after a drop)
//!   <root>\<board name>\backups\<time>.json hourly copies of board.json

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::proto::{ItemRec, LocalSrc, MediaInfo};
use super::{random_u64, safe_name, unique_path};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Stored {
    #[serde(flatten)]
    pub info: MediaInfo,
    /// File name in `media\` once all of it is here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Being copied from here (the host's own app); continued if the server restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<LocalSrc>,
    /// Since when no item uses it (seconds since 1970). See `BoardStore::tidy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unused_since: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BoardStore {
    #[serde(skip)]
    pub dir: PathBuf,
    pub id: String,
    pub name: String,
    pub shared: bool,
    /// Put away in the server window (never shared at the same time).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    pub items: Vec<ItemRec>,
    pub media: Vec<Stored>,
}

impl BoardStore {
    pub fn create(root: &Path, name: &str) -> io::Result<BoardStore> {
        std::fs::create_dir_all(root)?;
        let dir = unique_path(root, name);
        std::fs::create_dir_all(dir.join("media"))?;
        let b = BoardStore {
            dir,
            id: format!("{:016x}", random_u64()),
            name: name.to_string(),
            shared: true,
            archived: false,
            items: Vec::new(),
            media: Vec::new(),
        };
        b.save()?;
        Ok(b)
    }

    /// Read a board folder. A damaged board.json is set aside and the newest good backup used.
    pub fn load(dir: &Path) -> io::Result<BoardStore> {
        let file = dir.join("board.json");
        let mut b = match read(&file) {
            Ok(b) => b,
            Err(e) => {
                let found = backups(dir).into_iter().rev().find_map(|p| read(&p).ok());
                let Some(b) = found else { return Err(e) };
                log::warn!("server: {} is damaged ({e}): using the newest backup", file.display());
                if file.exists() {
                    let _ = std::fs::rename(&file, dir.join("board.json.broken"));
                }
                b.save_to(dir)?;
                b
            }
        };
        b.dir = dir.to_path_buf();
        for m in &mut b.media {
            // Someone may have deleted a file by hand: then it's asked for again.
            if m.file.as_ref().is_some_and(|f| !dir.join("media").join(f).is_file()) {
                m.file = None;
            }
            m.info.ready = m.file.is_some();
        }
        Ok(b)
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&self.dir)
    }

    fn save_to(&self, dir: &Path) -> io::Result<()> {
        write_whole(&dir.join("board.json"), &serde_json::to_vec(self)?)
    }

    /// Keep a copy of the board data as it is now, and only the newest `keep` copies.
    pub fn backup(&self, now: SystemTime, keep: usize) -> io::Result<()> {
        let dir = self.dir.join("backups");
        std::fs::create_dir_all(&dir)?;
        write_whole(&dir.join(format!("{}.json", stamp(now))), &serde_json::to_vec(self)?)?;
        let all = backups(&self.dir);
        for old in &all[..all.len().saturating_sub(keep)] {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    /// When the newest backup was made.
    pub fn last_backup(&self) -> Option<SystemTime> {
        std::fs::metadata(backups(&self.dir).last()?).ok()?.modified().ok()
    }

    pub fn media(&self, key: &str) -> Option<&Stored> {
        self.media.iter().find(|m| m.info.key == key)
    }

    pub fn media_mut(&mut self, key: &str) -> Option<&mut Stored> {
        self.media.iter_mut().find(|m| m.info.key == key)
    }

    /// Delete the board with everything in its folder. The folder is first renamed, so it's
    /// either still all there (Err: a file in it is in use) or gone. Returns what's left to
    /// remove with `remove_deleted`, which may take a while.
    pub fn delete(&self) -> io::Result<PathBuf> {
        let root = self.dir.parent().ok_or_else(|| io::Error::other("no folder"))?;
        let to = root.join(format!("{DELETED}{:016x}", random_u64()));
        std::fs::rename(&self.dir, &to)?;
        Ok(to)
    }

    /// Space its files take on the disk.
    pub fn bytes(&self) -> u64 {
        self.media.iter().filter(|m| m.file.is_some()).map(|m| m.info.size).sum()
    }

    /// Space that files of deleted items take (what `clean` frees).
    pub fn unused_bytes(&self) -> u64 {
        let used = self.used();
        self.media.iter().filter(|m| m.file.is_some() && !used.contains(&m.info.key)).map(|m| m.info.size).sum()
    }

    /// The files that items on the board use.
    pub fn used(&self) -> HashSet<String> {
        self.items.iter().filter_map(|it| it.media.clone()).collect()
    }

    /// Files of deleted items stay for `keep` (undo, people who were offline), then they're
    /// removed from the disk. Nobody may have the board open. Says if anything changed, and
    /// what was removed: (files, bytes).
    pub fn tidy(&mut self, now: SystemTime, keep: Duration) -> (bool, usize, u64) {
        let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let used = self.used();
        let (mut changed, mut files, mut bytes) = (false, 0, 0);
        let dir = self.dir.clone();
        self.media.retain_mut(|m| {
            if used.contains(&m.info.key) {
                changed |= m.unused_since.take().is_some();
                return true;
            }
            let since = *m.unused_since.get_or_insert_with(|| {
                changed = true;
                now
            });
            if now.saturating_sub(since) < keep.as_secs() {
                return true;
            }
            let Some(size) = remove_file_of(&dir, m) else { return true }; // in use: next time
            (changed, files, bytes) = (true, files + 1, bytes + size);
            false
        });
        (changed, files, bytes)
    }

    /// Remove files that no item uses right now, without waiting (`which` picks them): also
    /// while people have the board open. Gives their keys and size, and how many are in use by
    /// a program and stayed.
    pub fn clean(&mut self, which: impl Fn(&str) -> bool) -> (Vec<String>, u64, usize) {
        let used = self.used();
        let (mut gone, mut bytes, mut busy) = (Vec::new(), 0, 0);
        let dir = self.dir.clone();
        self.media.retain(|m| {
            if used.contains(&m.info.key) || !which(&m.info.key) {
                return true;
            }
            let Some(size) = remove_file_of(&dir, m) else {
                busy += 1;
                return true;
            };
            bytes += size;
            gone.push(m.info.key.clone());
            false
        });
        (gone, bytes, busy)
    }

    /// The finished file of a medium.
    pub fn media_path(&self, key: &str) -> Option<PathBuf> {
        self.media(key)?.file.as_ref().map(|f| self.dir.join("media").join(f))
    }

    /// Where a medium collects while it arrives.
    pub fn part_path(&self, key: &str) -> PathBuf {
        part_path(&self.dir, key)
    }

    /// All of a medium has arrived: move it to its place under its own name.
    pub fn finish_part(&mut self, key: &str) -> io::Result<PathBuf> {
        let part = self.part_path(key);
        let dir = self.dir.join("media");
        std::fs::create_dir_all(&dir)?;
        let Some(m) = self.media_mut(key) else { return Err(io::Error::other("unknown file")) };
        let safe = super::safe_media_name(&m.info.name, &m.info.kind);
        let dest = unique_path(&dir, &safe);
        std::fs::rename(&part, &dest)?;
        m.info.size = std::fs::metadata(&dest)?.len();
        m.info.ready = true;
        m.file = dest.file_name().map(|n| n.to_string_lossy().into_owned());
        m.source = None;
        Ok(dest)
    }
}

/// Remove a medium from the disk, also what arrived of it so far. Says how big it was; None: a
/// program has it open, it's still there.
fn remove_file_of(dir: &Path, m: &Stored) -> Option<u64> {
    let size = |p: &Path| std::fs::metadata(p).map_or(0, |md| md.len());
    let mut bytes = 0;
    if let Some(path) = m.file.as_ref().map(|f| dir.join("media").join(f)) {
        bytes += size(&path);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            return None;
        }
    }
    let part = part_path(dir, &m.info.key);
    bytes += size(&part);
    let _ = std::fs::remove_file(part);
    Some(bytes)
}

/// `<dir>\.parts\<key>` (keys come from other PCs: made safe as file names).
pub fn part_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(".parts").join(safe_name(key))
}

/// Folders of deleted boards that aren't removed yet.
const DELETED: &str = ".deleted-";

fn is_deleted(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with(DELETED))
}

/// Remove what's left of deleted boards (also ones a crash or a file in use left behind).
pub fn remove_deleted(root: &Path) {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_deleted(p)) {
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            log::warn!("server: can't remove all of {} yet: {e}", dir.display());
        }
    }
}

/// Every board in the server's folder, by name.
pub fn load_all(root: &Path) -> Vec<BoardStore> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<BoardStore> = Vec::new();
    for dir in rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !is_deleted(p)) {
        if !dir.join("board.json").exists() && backups(&dir).is_empty() {
            continue; // not a board
        }
        match BoardStore::load(&dir) {
            // A board folder copied by hand has the same id: the first one counts.
            Ok(b) if out.iter().any(|o| o.id == b.id) => log::warn!("server: {} is a copy of another board: skipped", dir.display()),
            Ok(b) => out.push(b),
            Err(e) => log::warn!("server: can't read {}: {e}", dir.display()),
        }
    }
    out.sort_by_key(|b| b.name.to_lowercase());
    out
}

fn read(p: &Path) -> io::Result<BoardStore> {
    serde_json::from_slice(&std::fs::read(p)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Oldest first (the names sort by time).
fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir.join("backups"))
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Write, flush to the disk, then swap in: a crash leaves the old file or the new one.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// "2026-12-12 14-03-59" (UTC).
fn stamp(t: SystemTime) -> String {
    let s = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, sec) = (s.div_euclid(86400), s.rem_euclid(86400));
    // Days to a calendar date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}", sec / 3600, sec / 60 % 60, sec % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            Tmp(std::env::temp_dir().join(format!("elmntl-store-{:016x}", random_u64())))
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn item(id: u64) -> ItemRec {
        ItemRec { id, media: None, x: 1.0, y: 2.0, w: 3.0, h: 4.0, color: Some([1.0, 0.0, 0.0]), note: None, crop: None, stroke: None, comment: None, links: None }
    }

    #[test]
    fn boards_survive_reload() {
        let t = Tmp::new();
        let mut b = BoardStore::create(&t.0, "Фінал: 2026").unwrap();
        b.items.push(item(7));
        let info = MediaInfo { key: "abc".into(), name: "clip.mp4".into(), kind: "video".into(), ext: "mp4".into(), size: 5, ready: false };
        b.media.push(Stored { info, file: None, source: None, unused_since: None });
        std::fs::create_dir_all(b.part_path("abc").parent().unwrap()).unwrap();
        std::fs::write(b.part_path("abc"), b"hello").unwrap();
        let path = b.finish_part("abc").unwrap();
        b.save().unwrap();

        let all = load_all(&t.0);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id.as_str(), all[0].name.as_str(), all[0].shared), (b.id.as_str(), "Фінал: 2026", true));
        assert_eq!(all[0].items, b.items);
        assert!(all[0].media[0].info.ready);
        assert_eq!(std::fs::read(all[0].media_path("abc").unwrap()).unwrap(), b"hello");

        std::fs::remove_file(path).unwrap(); // deleted by hand: wanted again
        assert!(!load_all(&t.0)[0].media[0].info.ready);
    }

    #[test]
    fn deleted_boards_leave_nothing() {
        let t = Tmp::new();
        let b = BoardStore::create(&t.0, "Old").unwrap();
        let keep = BoardStore::create(&t.0, "Keep").unwrap();
        std::fs::write(b.dir.join("media").join("a.mp4"), b"hello").unwrap();
        // (Windows) a file that's open keeps all of it.
        if cfg!(windows) {
            use std::os::windows::fs::OpenOptionsExt;
            let open = File::options().read(true).share_mode(1).open(b.dir.join("media").join("a.mp4")).unwrap();
            assert!(b.delete().is_err());
            assert_eq!(load_all(&t.0).len(), 2);
            drop(open);
        }
        b.delete().unwrap();
        assert_eq!(load_all(&t.0).len(), 1, "gone at once, also if the rest is never removed");
        remove_deleted(&t.0);
        let left: Vec<_> = std::fs::read_dir(&t.0).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!(left, [keep.dir]);
    }

    #[test]
    fn files_of_deleted_items_go_after_a_week() {
        let t = Tmp::new();
        let mut b = BoardStore::create(&t.0, "Refs").unwrap();
        for key in ["used", "gone"] {
            let info = MediaInfo { key: key.into(), name: format!("{key}.mp4"), kind: "video".into(), ext: "mp4".into(), size: 5, ready: false };
            b.media.push(Stored { info, file: None, source: None, unused_since: None });
            std::fs::create_dir_all(b.part_path(key).parent().unwrap()).unwrap();
            std::fs::write(b.part_path(key), b"hello").unwrap();
            b.finish_part(key).unwrap();
        }
        b.items.push(ItemRec { media: Some("used".into()), ..item(1) });
        let day = |d: u64| UNIX_EPOCH + Duration::from_secs(1_700_000_000 + d * 86400);
        let week = Duration::from_secs(7 * 86400);
        assert_eq!(b.tidy(day(0), week), (true, 0, 0), "the week starts");
        assert_eq!(b.tidy(day(6), week), (false, 0, 0));

        // Undone in time: the week starts again when it's deleted again.
        b.items.push(ItemRec { media: Some("gone".into()), ..item(2) });
        assert_eq!(b.tidy(day(6), week), (true, 0, 0));
        b.items.pop();
        assert_eq!(b.tidy(day(8), week), (true, 0, 0));
        b.save().unwrap();

        let mut b = load_all(&t.0).remove(0);
        let (used, gone) = (b.media_path("used").unwrap(), b.media_path("gone").unwrap());
        assert_eq!(b.tidy(day(14), week), (false, 0, 0), "remembered over a restart");
        assert_eq!(b.tidy(day(15), week), (true, 1, 5));
        assert!(used.is_file() && !gone.exists() && b.media.len() == 1);
    }

    #[test]
    fn same_name_gets_its_own_folder() {
        let t = Tmp::new();
        let a = BoardStore::create(&t.0, "Refs").unwrap();
        let b = BoardStore::create(&t.0, "Refs").unwrap();
        assert!(a.dir != b.dir && a.id != b.id);
        assert_eq!(load_all(&t.0).len(), 2);
    }

    #[test]
    fn broken_file_falls_back_to_backup() {
        let t = Tmp::new();
        let mut b = BoardStore::create(&t.0, "Refs").unwrap();
        b.items.push(item(1));
        b.backup(UNIX_EPOCH + Duration::from_secs(1000), 48).unwrap();
        b.items.push(item(2));
        b.backup(UNIX_EPOCH + Duration::from_secs(9000), 48).unwrap();
        std::fs::write(b.dir.join("board.json"), b"{\"id\":\"half a fi").unwrap();

        let got = BoardStore::load(&b.dir).unwrap();
        assert_eq!(got.items.len(), 2);
        assert!(b.dir.join("board.json.broken").exists());
        assert_eq!(BoardStore::load(&b.dir).unwrap().items.len(), 2, "repaired on disk too");
    }

    #[test]
    fn keeps_last_backups() {
        let t = Tmp::new();
        let b = BoardStore::create(&t.0, "Refs").unwrap();
        for h in 0..50u64 {
            b.backup(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + h * 3600), 48).unwrap();
        }
        let left = backups(&b.dir);
        assert_eq!(left.len(), 48);
        assert_eq!(left[47].file_stem().unwrap().to_string_lossy(), stamp(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + 49 * 3600)));
        assert_eq!(stamp(UNIX_EPOCH + Duration::from_secs(1_700_000_000)), "2023-11-14 22-13-20");
    }
}
