//! The files inspector (File > Files inspector): which files a board keeps, how big they are,
//! and which of them nothing on the board uses any more.
//! - Live boards: the files are on the board server, which keeps those of deleted items for a
//!   week (undo, people who were offline). "Quick clean" asks it to remove them now.
//! - Board files (.elmb): saving only adds to the file, so deleted pictures and clips stay in
//!   it. "Quick clean" writes the file anew with only what's on the board.
//!
//! The trash button of a file that's on the board only takes it off the board (undo brings it
//! back); a second click, or Quick clean, removes it from the disk for good.

use super::*;
use crate::online::proto::{FEAT_FILES, Msg};
use crate::ui::size_text;

/// The server's list is asked for this often while the popup is open.
const ASK_EVERY: Duration = Duration::from_secs(2);
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// Less than this in a board file isn't worth cleaning (its own data, older versions of it).
const CRUMBS: u64 = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// A picture or clip of a board file.
    Media(MediaId),
    /// A live board's file, by key.
    Key(String),
    /// What deleted items left in a board file (their names aren't known any more).
    Leftovers,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileRow {
    pub entry: Entry,
    pub name: String,
    pub bytes: u64,
    /// Something on the board uses it.
    pub on_board: bool,
}

#[derive(Default)]
pub struct Inspector {
    /// The board it's about (`MediaStore::owner`).
    tab: u64,
    /// Biggest first.
    pub rows: Vec<FileRow>,
    /// Why unused files can't be removed here.
    pub blocked: Option<String>,
    pub working: bool,
    /// How the last clean went.
    pub note: Option<String>,
    /// Size of the board file before it's written anew.
    before: Option<u64>,
    looked: Option<(Instant, u64)>,
    asked: Option<Instant>,
}

impl Inspector {
    pub fn total(&self) -> u64 {
        self.rows.iter().map(|r| r.bytes).sum()
    }

    /// What Quick clean would free.
    pub fn unused(&self) -> u64 {
        self.rows.iter().filter(|r| !r.on_board).map(|r| r.bytes).sum()
    }
}

/// What the popup's buttons ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum InspectAction {
    Open,
    Close,
    Trash(Entry),
    Clean,
}

fn freed(bytes: u64, busy: usize) -> String {
    match busy {
        0 if bytes == 0 => "Nothing to clean".to_string(),
        0 => format!("{} freed", size_text(bytes)),
        n => format!("{} freed, {n} in use right now: try again in a moment", size_text(bytes)),
    }
}

impl App {
    pub(super) fn inspect(&mut self, a: InspectAction) {
        match a {
            InspectAction::Open => {
                self.commit_edit();
                self.inspector = Some(Inspector { tab: self.media.owner, ..Default::default() });
                self.look_at_files();
            }
            InspectAction::Close => self.inspector = None,
            InspectAction::Trash(entry) => {
                let on_board = self.inspector.as_ref().is_some_and(|i| i.rows.iter().any(|r| r.entry == entry && r.on_board));
                if on_board {
                    self.take_off_board(&entry);
                } else {
                    self.clean(match &entry {
                        Entry::Key(k) => Some(k.clone()),
                        _ => None,
                    });
                }
            }
            InspectAction::Clean => self.clean(None),
        }
        if let Some(i) = &mut self.inspector {
            i.looked = None;
        }
        self.window.request_redraw();
    }

    /// Every frame: keep the open popup's list up to date.
    pub(super) fn look_at_files(&mut self) {
        let Some(i) = &mut self.inspector else { return };
        if i.tab != self.media.owner {
            self.inspector = None; // another board is showing
            return;
        }
        if let Some(on) = &self.online
            && on.link == Link::Live
            && on.server_feats & FEAT_FILES != 0
            && i.asked.is_none_or(|t| t.elapsed() > ASK_EVERY)
        {
            i.asked = Some(Instant::now());
            on.send(&Msg::ListFiles);
        }
        if i.looked.is_some_and(|(t, edits)| edits == self.board.edits && t.elapsed() < LOOK_EVERY) {
            return;
        }
        i.looked = Some((Instant::now(), self.board.edits));
        let (mut rows, blocked) = match &self.online {
            Some(on) => self.live_files(on),
            None => (self.saved_files(), None),
        };
        rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        if let Some(i) = &mut self.inspector {
            (i.rows, i.blocked) = (rows, blocked);
        }
    }

    fn live_files(&self, on: &sync::Online) -> (Vec<FileRow>, Option<String>) {
        let used: HashSet<MediaId> = self.board.items().iter().map(|it| it.media).collect();
        let used_keys: HashSet<&String> = used.iter().filter_map(|m| on.key_of.get(m)).collect();
        let mut rows: Vec<FileRow> = Vec::new();
        let server = on.files.as_ref().filter(|_| on.link == Link::Live);
        for f in server.iter().flat_map(|(files, _)| files) {
            rows.push(FileRow { entry: Entry::Key(f.key.clone()), name: f.name.clone(), bytes: f.size, on_board: used_keys.contains(&f.key) });
        }
        // Not on the server (yet), or it can't tell.
        for key in used_keys {
            if rows.iter().any(|r| matches!(&r.entry, Entry::Key(k) if k == key)) {
                continue;
            }
            let Some(info) = on.infos.get(key) else { continue };
            rows.push(FileRow { entry: Entry::Key(key.clone()), name: info.name.clone(), bytes: info.size, on_board: true });
        }
        let blocked = match &on.link {
            Link::Live if on.server_feats & FEAT_FILES == 0 => Some("The board server needs the newest version for this"),
            Link::Live => match server {
                Some((_, true)) => None,
                Some(_) => Some("Only the host can clean the server: their PC keeps the files"),
                None => Some("Looking…"),
            },
            _ => Some("Not connected: only the files on the board are shown"),
        };
        (rows, blocked.map(str::to_string))
    }

    /// A board file's media, and what else is in it.
    fn saved_files(&self) -> Vec<FileRow> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut kept: HashMap<u64, u64> = HashMap::new(); // offset -> length
        for it in self.board.items() {
            if it.media == SOLID_MEDIA || it.media == NOTE_MEDIA || !seen.insert(it.media) {
                continue;
            }
            let Some(m) = self.media.get(it.media) else { continue };
            let bytes = match &m.origin {
                Origin::File(p) => std::fs::metadata(p).map_or(0, |md| md.len()),
                Origin::Memory(b) => b.len() as u64,
                Origin::Elmb { path, offset, len } => {
                    if Some(path) == self.current_file.as_ref() {
                        kept.insert(*offset, *len);
                    }
                    *len
                }
                Origin::Pending => 0,
            };
            rows.push(FileRow { entry: Entry::Media(it.media), name: m.name.clone(), bytes, on_board: true });
        }
        let size = self.current_file.as_ref().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |md| md.len());
        let rest = size.saturating_sub(kept.values().sum());
        if rest > CRUMBS {
            rows.push(FileRow { entry: Entry::Leftovers, name: "Deleted items".into(), bytes: rest, on_board: false });
        }
        rows
    }

    /// Delete the items that show this file (Ctrl+Z brings them back).
    fn take_off_board(&mut self, entry: &Entry) {
        let shows = |mid: MediaId| match entry {
            Entry::Media(m) => *m == mid,
            Entry::Key(k) => self.online.as_ref().is_some_and(|on| on.key_of.get(&mid) == Some(k)),
            Entry::Leftovers => false,
        };
        let ids: HashSet<ItemId> = self.board.items().iter().filter(|it| shows(it.media)).map(|it| it.id).collect();
        if ids.is_empty() {
            return;
        }
        self.board.checkpoint();
        self.board.remove(&ids);
        self.selection.retain(|id| !ids.contains(id));
        if let Some(i) = &mut self.inspector {
            i.note = None;
        }
    }

    /// Remove unused files for good (`key`: only this one of a live board).
    fn clean(&mut self, key: Option<String>) {
        let Some(i) = &mut self.inspector else { return };
        if i.working || i.blocked.is_some() {
            return;
        }
        i.note = None;
        if let Some(on) = &self.online {
            i.working = true;
            on.send(&Msg::CleanFiles { key });
            return;
        }
        let Err(why) = self.clean_board_file() else { return };
        if let Some(i) = &mut self.inspector {
            i.note = Some(why);
        }
    }

    /// Write the board file anew, with only what's on the board.
    fn clean_board_file(&mut self) -> Result<(), String> {
        let Some(path) = self.current_file.clone() else { return Err("Nothing to clean".into()) };
        if self.is_saving() {
            return Err("Still saving: try again in a moment".into());
        }
        let in_file = |m: &media::Media| matches!(&m.origin, Origin::Elmb { path: p, .. } if *p == path);
        let mut used = HashSet::new();
        for it in self.board.items() {
            // (Something still being read from the old file would find it changed.)
            if self.media.get(it.media).is_some_and(|m| in_file(m) && matches!(m.state, MediaState::Loading)) {
                return Err("The board is still loading: try again in a moment".into());
            }
            used.insert(it.media);
        }
        let before = std::fs::metadata(&path).map_or(0, |md| md.len());
        // What's deleted won't be in the new file, so undo can't bring it back any more.
        let gone: HashSet<MediaId> =
            self.media.map.iter().filter(|(id, m)| m.owner == self.media.owner && !used.contains(id) && in_file(m)).map(|(id, _)| *id).collect();
        self.board.forget_media(&gone);
        self.start_save(path, true);
        if !self.is_saving() {
            return Err("A pasted image is still being processed: try again in a second".into());
        }
        for id in &gone {
            if let Some(v) = self.media.map.remove(id).and_then(|m| m.video) {
                let mut v = v;
                v.stop();
            }
        }
        if let Some(i) = &mut self.inspector {
            (i.working, i.before) = (true, Some(before));
        }
        Ok(())
    }

    /// The board file was written (or it failed): was that Quick clean?
    pub(super) fn clean_saved(&mut self, result: &Result<SaveOutcome, String>) {
        let Some(i) = &mut self.inspector else { return };
        let Some(before) = i.before.take() else { return };
        i.working = false;
        i.looked = None;
        i.note = Some(match result {
            Ok(out) => freed(before.saturating_sub(out.bytes_written), 0),
            Err(e) => format!("Couldn't clean it: {e}"),
        });
    }

    /// The server's answer to `CleanFiles`.
    pub(super) fn cleaned(&mut self, files: usize, bytes: u64, busy: usize) {
        log::info!("online: {files} unused files removed from the server ({} bytes), {busy} in use", bytes);
        let msg = freed(bytes, busy);
        match &mut self.inspector {
            Some(i) if i.tab == self.media.owner => {
                i.working = false;
                i.looked = None;
                i.note = Some(msg);
            }
            _ => self.set_status(msg),
        }
    }

    /// The connection is gone: no answer will come.
    pub(super) fn clean_cut_off(&mut self) {
        if let Some(i) = self.inspector.as_mut().filter(|i| i.tab == self.media.owner) {
            i.working = false;
            i.looked = None;
            i.asked = None;
        }
    }
}
