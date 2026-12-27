//! One live board in one tab (see `crate::online`; the list of a studio's boards and sharing
//! are in `studio.rs`).
//! - The tab keeps its own connection to the board server (`Online`, in `App` for the showing
//!   tab and in `Doc` for the others; hidden tabs stay in sync too).
//! - Every frame (`pump_online`) our changes are found by comparing the board with what the
//!   server last knew (`base`) and sent; others' changes are applied with
//!   `Board::apply_remote`. While a change of ours is on its way, the server's older view of
//!   that item is ignored (so dragging never rubber-bands); everyone ends up with the
//!   server's order of events, so all copies agree.
//! - A change of ours counts as safe once the server says it's on its disk (`Saved`). Until
//!   then it's kept in `unsaved`, and goes on top of the server's board after a reconnect
//!   (`merge_offline`), like everything done while disconnected.
//! - Media keys are content hashes, so the same file is only sent once, and transfers go on
//!   where an earlier connection stopped.
//! - Every live board has a team copy in Documents\ELMNTL Board Online\<board>\ (media files
//!   + team.json), so it opens without the server. After "Disconnect" the teammate keeps
//!   working there; "Push update to main" reconnects.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::*;
use crate::online::client::{Conn, Event, UploadSrc};
use crate::online::proto::{self, ItemRec, LocalSrc, MediaInfo, Msg, RefuseKind};

/// Our changes go out at most this often (drags send ~30 updates a second).
const SEND_EVERY: Duration = Duration::from_millis(33);
const CURSOR_EVERY: Duration = Duration::from_millis(33);
/// Team copies are written to disk this often while they change.
const TEAM_SAVE_EVERY: Duration = Duration::from_secs(5);
/// Hidden tabs look for changes of their own this often.
const PARKED_EVERY: Duration = Duration::from_millis(250);
/// Media downloading at the same time.
const PARALLEL_DOWNLOADS: usize = 2;
/// A file that keeps arriving damaged isn't asked for more often than this per connection.
const DOWNLOAD_TRIES: u32 = 3;

/// Cursor / name colours, by peer id.
#[derive(Clone, PartialEq, Debug)]
pub enum Link {
    Connecting,
    Live,
    /// Not connected (why). Everyone keeps working on their copy.
    Offline(String),
}

pub struct Peer {
    pub name: String,
    pub color: egui::Color32,
    /// Their cursor (`prefs::skin`).
    pub skin: Option<String>,
    /// Their pet (`pets::kind`) and where it is.
    pub pet: Option<String>,
    pub buddy: crate::pets::Buddy,
    /// Where their cursor is (world), and where we draw it (eases after it).
    pub cursor: Option<DVec2>,
    pub shown: DVec2,
    /// What they see: centre and size of their window (world). None: their app or the
    /// server is older than 0.6.1.
    pub view: Option<(DVec2, DVec2)>,
    /// In timeout until then (`timeout.rs`).
    pub timeout_until: Option<Instant>,
}

/// Seconds until the next try, after `tries` failed ones. Never gives up.
pub(super) fn retry_delay(tries: u32, local: bool) -> Duration {
    let s = [1, 2, 3, 5, 8, 13].get(tries.saturating_sub(1) as usize).copied().unwrap_or(15);
    Duration::from_secs(if local { s.min(2) } else { s })
}

pub struct Online {
    /// The board on the server (empty: a copy from before the board server, offline only).
    pub board_id: String,
    pub addr: String,
    pub code: String,
    /// The server is on this PC.
    pub local: bool,
    pub link: Link,
    conn: Option<Conn>,
    pub board_name: String,
    pub peers: BTreeMap<u32, Peer>,
    /// The board as the server last knew it (as far as we know).
    base: HashMap<ItemId, Item>,
    base_order: Vec<ItemId>,
    seq: u64,
    acked: u64,
    /// Last change of ours touching each item / the order; the server's older view of them
    /// is ignored until it has acknowledged that change.
    pending: HashMap<ItemId, u64>,
    pending_order: u64,
    /// Changes we sent that aren't on the server's disk yet: number, items, order changed.
    unsaved: Vec<(u64, Vec<ItemId>, bool)>,
    /// The same from earlier connections: our version goes on top when we're back.
    carry: HashSet<ItemId>,
    carry_order: bool,
    pub(super) key_of: HashMap<MediaId, String>,
    media_of: HashMap<String, MediaId>,
    /// Media in the server's list.
    announced: HashSet<String>,
    pub(super) infos: HashMap<String, MediaInfo>,
    /// What the server can do (`proto::FEATS`).
    pub(super) server_feats: u32,
    /// This board's own invite code, once the server told us; and the Invite button is waiting
    /// for it.
    pub(super) invite: Option<String>,
    pub(super) invite_wanted: bool,
    /// Our number on the server (`Welcome`).
    pub(super) me: u32,
    /// We're in timeout until then (`timeout.rs`).
    pub timeout_until: Option<Instant>,
    /// Our name and look as the server knows them, and since when.
    me_sent: (String, proto::Look),
    me_at: Instant,
    /// Files of ours on their way to the server, and ones it couldn't take.
    sending: HashSet<String>,
    pub sent: usize,
    failed: HashSet<String>,
    hash_tx: crossbeam_channel::Sender<(MediaId, HashSrc)>,
    hash_rx: Receiver<(MediaId, Option<[u8; 32]>)>,
    hashing: HashSet<MediaId>,
    /// Waiting to download (the server has them), and downloading.
    want: Vec<String>,
    in_flight: HashSet<String>,
    tries: HashMap<String, u32>,
    /// The board's `edits` when we last looked which files it needs (MAX = look again).
    want_rev: u64,
    pub dl_done: usize,
    pub dl_total: usize,
    /// The team copy's folder (media + team.json).
    pub folder: PathBuf,
    /// Was connected at least once since the tab was opened.
    pub ever_live: bool,
    /// Keep trying to be connected (off after Disconnect, or when the server said no).
    pub auto: bool,
    /// The user chose Disconnect (remembered: the board reopens as an offline copy).
    pub by_choice: bool,
    retry_at: Option<Instant>,
    retries: u32,
    /// "Save a copy?" was asked for this board.
    asked: bool,
    last_send: Instant,
    cursor_sent: Option<(Option<[f64; 2]>, [f64; 4])>,
    cursor_at: Instant,
    /// Something still has to go out (it was too soon).
    more: bool,
    team_rev: u64,
    team_at: Instant,
    save_soon: bool,
    /// While offline: how many items differ from the server's board (for "Push").
    pub changes: usize,
    changes_at: Instant,
    tick_at: Instant,
}

enum HashSrc {
    File { path: PathBuf, offset: u64, len: Option<u64> },
    Bytes(Arc<Vec<u8>>),
}

impl Online {
    pub(super) fn new(board_id: String, addr: String, code: String, wake: Arc<dyn Fn() + Send + Sync>) -> Online {
        // One background thread hashes media files (content keys), one at a time.
        let (hash_tx, jobs) = crossbeam_channel::unbounded::<(MediaId, HashSrc)>();
        let (done, hash_rx) = crossbeam_channel::unbounded();
        std::thread::spawn(move || {
            for (id, src) in jobs {
                let h = match src {
                    HashSrc::Bytes(b) => Some(*blake3::hash(&b).as_bytes()),
                    HashSrc::File { path, offset, len } => hash_range(&path, offset, len).ok(),
                };
                if done.send((id, h)).is_err() {
                    break;
                }
                wake();
            }
        });
        let now = Instant::now();
        Online {
            board_id,
            addr,
            code,
            local: false,
            link: Link::Connecting,
            conn: None,
            board_name: String::new(),
            peers: BTreeMap::new(),
            base: HashMap::new(),
            base_order: Vec::new(),
            seq: 1,
            acked: 0,
            pending: HashMap::new(),
            pending_order: 0,
            unsaved: Vec::new(),
            carry: HashSet::new(),
            carry_order: false,
            key_of: HashMap::new(),
            media_of: HashMap::new(),
            announced: HashSet::new(),
            infos: HashMap::new(),
            server_feats: 0,
            invite: None,
            invite_wanted: false,
            me: u32::MAX,
            timeout_until: None,
            me_sent: Default::default(),
            me_at: Instant::now(),
            sending: HashSet::new(),
            sent: 0,
            failed: HashSet::new(),
            hash_tx,
            hash_rx,
            hashing: HashSet::new(),
            want: Vec::new(),
            in_flight: HashSet::new(),
            tries: HashMap::new(),
            want_rev: u64::MAX,
            dl_done: 0,
            dl_total: 0,
            folder: PathBuf::new(),
            ever_live: false,
            auto: true,
            by_choice: false,
            retry_at: None,
            retries: 0,
            asked: false,
            last_send: now,
            cursor_sent: None,
            cursor_at: now,
            more: false,
            team_rev: u64::MAX,
            team_at: now,
            save_soon: false,
            changes: 0,
            changes_at: now,
            tick_at: now,
        }
    }

    /// The server can make a link to just this board (`FEAT_INVITES`).
    pub fn can_invite(&self) -> bool {
        self.link == Link::Live && self.server_feats & proto::FEAT_INVITES != 0
    }

    pub(super) fn send(&self, m: &Msg) {
        if let Some(c) = &self.conn {
            c.send(m);
        }
    }

    pub fn downloading(&self) -> bool {
        !self.in_flight.is_empty() || !self.want.is_empty()
    }

    pub fn received_bytes(&self) -> u64 {
        self.conn.as_ref().map_or(0, |c| c.received.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Cropped photos work here (an older server would lose the crop).
    pub fn can_crop(&self) -> bool {
        self.link != Link::Live || self.server_feats & proto::FEAT_CROP != 0
    }

    /// An older board server would lose the lines.
    pub fn can_draw(&self) -> bool {
        self.link != Link::Live || self.server_feats & proto::FEAT_DRAW != 0
    }

    /// An older board server would show comments as frames to everyone.
    pub fn can_comment(&self) -> bool {
        self.link != Link::Live || self.server_feats & proto::FEAT_COMMENT != 0
    }

    /// Files of ours still going to the server.
    pub fn sending(&self) -> usize {
        self.sending.len()
    }

    pub fn connected(&self) -> bool {
        self.conn.is_some()
    }

    /// A copy from before the board server: nothing to connect to.
    pub fn old_copy(&self) -> bool {
        self.board_id.is_empty()
    }

    /// A hidden tab has something to do.
    pub(super) fn due(&self) -> bool {
        self.more
            || self.conn.as_ref().is_some_and(|c| !c.events.is_empty())
            || !self.hash_rx.is_empty()
            || self.retry_at.is_some_and(|t| Instant::now() >= t)
            || self.tick_at.elapsed() > PARKED_EVERY
    }

    /// The tab is being left: whatever was just changed still has to go out.
    pub(super) fn poke(&mut self) {
        self.more = true;
    }

    /// The connection is gone: what isn't on the server's disk is ours to bring back.
    fn lost(&mut self) {
        self.conn = None;
        self.peers.clear();
        self.in_flight.clear();
        self.want.clear();
        self.tries.clear();
        self.sending.clear();
        self.failed.clear();
        self.cursor_sent = None;
        for (_, ids, order) in self.unsaved.drain(..) {
            self.carry.extend(ids);
            self.carry_order |= order;
        }
    }

    /// Has a team copy on disk (or will have, once it's saved).
    fn has_copy(&self) -> bool {
        !self.board_name.is_empty() && !self.folder.as_os_str().is_empty()
    }

    pub(super) fn team_file(&self) -> Option<PathBuf> {
        self.has_copy().then(|| self.folder.join("team.json"))
    }
}

/// team.json in a team copy folder.
#[derive(Serialize, Deserialize)]
struct TeamFile {
    version: u32,
    board: String,
    /// Empty in copies from before the board server.
    #[serde(default)]
    board_id: String,
    addr: String,
    code: String,
    /// "Disconnect" was chosen: opens offline, changes wait for Push.
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    asked: bool,
    /// The board as the server last had it.
    base: Vec<ItemRec>,
    /// The board as it is in this copy.
    items: Vec<ItemRec>,
    /// In `base`, but maybe not on the server's disk: to be sent again.
    #[serde(default)]
    unsaved: Vec<u64>,
    #[serde(default)]
    unsaved_order: bool,
    media: Vec<TeamMedia>,
}

#[derive(Serialize, Deserialize)]
struct TeamMedia {
    #[serde(flatten)]
    info: MediaInfo,
    /// The file on this PC (None = not downloaded yet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<PathBuf>,
}

fn hash_range(path: &Path, offset: u64, len: Option<u64>) -> std::io::Result<[u8; 32]> {
    use std::io::{Read, Seek};
    let mut f = std::fs::File::open(path)?;
    f.seek(std::io::SeekFrom::Start(offset))?;
    let mut h = blake3::Hasher::new();
    match len {
        Some(len) => h.update_reader(f.take(len))?,
        None => h.update_reader(f)?,
    };
    Ok(*h.finalize().as_bytes())
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn same_item(a: &Item, b: &Item) -> bool {
    a.pos == b.pos
        && a.size == b.size
        && a.media == b.media
        && a.color == b.color
        && a.crop == b.crop
        && match (&a.links, &b.links) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
            _ => false,
        }
        && match (&a.comment, &b.comment) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
            _ => false,
        }
        && match (&a.note, &b.note) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || (x.text == y.text && x.size == y.size && x.color == y.color),
            _ => false,
        }
        // (Turned, a drawing can have the same box as before.)
        && match (&a.stroke, &b.stroke) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || x == y,
            _ => false,
        }
}

/// What to do with our board when the server's current one arrives.
struct Merge {
    /// The server's items to take over, and ours to drop.
    apply: Vec<Item>,
    remove: HashSet<ItemId>,
    order: Vec<ItemId>,
    /// Changes of ours that stay on top (they're sent next).
    mine: usize,
}

/// Put what we did since `base` on top of the server's board (`main`). `carry`: items whose
/// last change of ours may not have reached the server's disk, although `base` has it.
fn merge_offline(
    ours: &[Item],
    base: &HashMap<ItemId, Item>,
    base_order: &[ItemId],
    carry: &HashSet<ItemId>,
    carry_order: bool,
    main: &[Item],
) -> Merge {
    let on_board: HashSet<ItemId> = ours.iter().map(|it| it.id).collect();
    let on_main: HashMap<ItemId, &Item> = main.iter().map(|it| (it.id, it)).collect();
    let mine: HashSet<ItemId> = ours
        .iter()
        .filter(|it| carry.contains(&it.id) || base.get(&it.id).is_none_or(|b| !same_item(b, it)))
        .map(|it| it.id)
        .collect();
    let gone: HashSet<ItemId> = base.keys().chain(carry).filter(|id| !on_board.contains(id)).copied().collect();
    let changed = ours.iter().filter(|it| mine.contains(&it.id) && on_main.get(&it.id).is_none_or(|m| !same_item(m, it))).count()
        + gone.iter().filter(|id| on_main.contains_key(id)).count();

    let known: Vec<ItemId> = ours.iter().map(|it| it.id).filter(|id| base.contains_key(id)).collect();
    let was: Vec<ItemId> = base_order.iter().copied().filter(|id| on_board.contains(id)).collect();
    let order = if carry_order || known != was {
        // Ours, with what others added on top.
        let added = main.iter().map(|it| it.id).filter(|id| !on_board.contains(id));
        ours.iter().map(|it| it.id).chain(added).collect()
    } else {
        main.iter().map(|it| it.id).collect()
    };
    Merge {
        apply: main.iter().filter(|it| !mine.contains(&it.id) && !gone.contains(&it.id)).cloned().collect(),
        remove: on_board.iter().filter(|id| !on_main.contains_key(id) && !mine.contains(id)).copied().collect(),
        order,
        mine: changed,
    }
}

pub struct TeamCopy {
    pub board: String,
    pub path: PathBuf,
    pub changes: usize,
    pub board_id: String,
    /// Doesn't connect by itself (Disconnect was chosen, or it's from before the server).
    pub offline: bool,
}

/// Team copies on this PC (newest first).
pub fn team_copies() -> Vec<TeamCopy> {
    let mut out: Vec<(std::time::SystemTime, TeamCopy)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(crate::online::team_root()) else { return Vec::new() };
    for e in rd.flatten() {
        let path = e.path().join("team.json");
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(t) = serde_json::from_slice::<TeamFile>(&bytes) else { continue };
        let changes = count_changes(&t);
        let when = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        out.push((when, TeamCopy { board: t.board, path, changes, offline: t.offline || t.board_id.is_empty(), board_id: t.board_id }));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, c)| c).collect()
}

fn count_changes(t: &TeamFile) -> usize {
    let b: HashMap<u64, &ItemRec> = t.base.iter().map(|r| (r.id, r)).collect();
    let ids: HashSet<u64> = t.items.iter().map(|r| r.id).collect();
    t.items.iter().filter(|r| b.get(&r.id).is_none_or(|x| *x != *r)).count() + t.base.iter().filter(|r| !ids.contains(&r.id)).count()
}

impl App {
    pub(super) fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let w = self.window.clone();
        Arc::new(move || w.request_redraw())
    }

    /// Make sure a frame runs in `d` (nothing else may wake the app until then).
    pub(super) fn wake_in(&self, d: Duration) {
        let wake = self.waker();
        std::thread::spawn(move || {
            std::thread::sleep(d + Duration::from_millis(5));
            wake();
        });
    }

    /// The showing board's live session.
    pub fn online_here(&self) -> Option<&Online> {
        self.online.as_ref()
    }

    /// Status text about a live board; from a hidden tab it says which one.
    fn tell(&mut self, on: &Online, msg: String) {
        if self.in_background && !on.board_name.is_empty() && !msg.contains(&on.board_name) {
            self.set_status(format!("{}: {msg}", on.board_name));
        } else {
            self.set_status(msg);
        }
    }

    // -----------------------------------------------------------------------
    // Opening / leaving
    // -----------------------------------------------------------------------

    /// Connect to the board (a studio that lists it knows the current address and code).
    pub(super) fn connect_board(&mut self, on: &mut Online) {
        if on.old_copy() {
            on.auto = false;
            on.link = Link::Offline("This copy is from before the studio link".into());
            return;
        }
        if let Some(s) = self.studios.iter().find(|s| s.boards.iter().any(|b| b.id == on.board_id)) {
            (on.addr, on.code) = (s.addr.clone(), s.code.clone());
        }
        // (A member comes in with its own key.)
        let studio = self.studios.iter().find(|s| s.addr == on.addr && s.code.eq_ignore_ascii_case(&on.code));
        let (code, member) = studio.map_or_else(|| (on.code.clone(), None), |s| s.hello_codes());
        let (mut target, token) = studio::target(&on.addr, &on.code);
        target.lan = Some(on.code.clone());
        on.local = token.is_some();
        on.auto = true;
        on.by_choice = false;
        on.retry_at = None;
        on.link = Link::Connecting;
        on.me_sent = (self.profile.name.clone(), self.profile.look());
        let hello = Msg::Hello {
            version: proto::VERSION,
            code,
            name: self.profile.name.clone(),
            local_token: token,
            open: Some(on.board_id.clone()),
            feats: proto::FEATS,
            look: self.profile.look(),
            member,
        };
        on.conn = Some(Conn::connect(target, hello, self.waker()));
    }

    /// A new tab for a live board (or the blank board, reused).
    pub(super) fn open_team_tab(&mut self, name: &str) {
        if !self.is_blank() {
            self.new_tab();
        }
        self.reset_board();
        self.team = true;
        self.untitled = name.to_string();
        self.camera.center = DVec2::ZERO;
        self.camera.zoom = 1.0;
    }

    /// Open a team copy saved on this PC in a new tab. It connects by itself unless it was
    /// disconnected on purpose.
    pub fn open_team_copy(&mut self, path: &Path) -> bool {
        let team: TeamFile = match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
            Ok(t) => t,
            Err(e) => {
                self.set_status(format!("Couldn't open the team copy: {e}"));
                return false;
            }
        };
        if self.is_untitled_with_content() {
            self.set_status("Save or clear this board first");
            return false;
        }
        self.join = None;
        self.open_team_tab(&team.board);
        let changes = count_changes(&team);
        let mut on = Online::new(team.board_id, team.addr, team.code, self.waker());
        on.board_name = team.board.clone();
        on.folder = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        on.asked = team.asked;
        for m in &team.media {
            let mid = self.placeholder_media(&mut on, &m.info);
            if let Some(f) = m.file.as_ref().filter(|f| f.is_file()) {
                self.attach_file(mid, f.clone());
            }
        }
        let base: Vec<Item> = team.base.iter().filter_map(|r| self.item_from_rec(&on, r)).collect();
        on.base_order = base.iter().map(|it| it.id).collect();
        on.base = base.into_iter().map(|it| (it.id, it)).collect();
        on.carry = team.unsaved.into_iter().collect();
        on.carry_order = team.unsaved_order;
        let items: Vec<Item> = team.items.iter().filter_map(|r| self.item_from_rec(&on, r)).collect();
        self.board.apply_remote(items, &HashSet::new(), None);
        self.saved_revision = self.board.revision;
        on.team_rev = self.board.edits;
        on.changes = changes;
        if team.offline || on.old_copy() {
            on.auto = false;
            on.by_choice = team.offline;
            on.link = Link::Offline("Offline copy".into());
            self.set_status(format!("Opened your copy of \"{}\" (offline)", team.board));
        } else {
            self.connect_board(&mut on);
        }
        self.online = Some(on);
        self.fit_view();
        true
    }

    /// "Push update to main" / "Try again": connect, our changes go on top.
    pub fn push_online(&mut self) {
        let Some(mut on) = self.online.take() else { return };
        if on.conn.is_none() {
            on.retries = 0;
            self.connect_board(&mut on);
            self.set_status(if on.old_copy() { "This copy is from before the studio link: save it as a board file" } else { "Connecting..." });
        }
        self.online = Some(on);
    }

    /// The showing board is being closed or emptied: save its team copy and disconnect.
    pub(super) fn end_session(&mut self) {
        if let Some(mut on) = self.online.take() {
            self.save_team(&mut on);
        }
        self.team = false;
    }

    /// Before switching away / quitting: write the showing team copy to disk.
    pub(super) fn flush_team(&mut self) {
        let Some(mut on) = self.online.take() else { return };
        on.poke();
        self.save_team(&mut on);
        self.online = Some(on);
    }

    // -----------------------------------------------------------------------
    // Every frame
    // -----------------------------------------------------------------------

    pub(super) fn pump_online(&mut self) {
        self.pump_studios();
        if let Some(mut on) = self.online.take() {
            self.sync_tick(&mut on);
            self.online = Some(on);
        }
        let due: Vec<u64> = self.tabs.iter().flatten().filter(|d| d.online.as_ref().is_some_and(|o| o.due())).map(|d| d.id).collect();
        for id in due {
            self.in_background = true;
            self.in_tab(id, |app| {
                if let Some(mut on) = app.online.take() {
                    app.sync_tick(&mut on);
                    app.online = Some(on);
                }
            });
            self.in_background = false;
        }
    }

    /// Run `f` with the tab `id` as the current one, without showing it or touching what's
    /// being typed in the showing one.
    pub(super) fn in_tab<R>(&mut self, id: u64, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        if id == self.media.owner {
            return Some(f(self));
        }
        let i = self.slot_of(id)?;
        let mut doc = self.tabs[i].take()?;
        let editing = self.editing.take();
        self.swap_active(&mut doc);
        let r = f(self);
        self.swap_active(&mut doc);
        self.editing = editing;
        self.tabs[i] = Some(doc);
        Some(r)
    }

    fn sync_tick(&mut self, on: &mut Online) {
        on.more = false;
        // Dropped by itself: connect again when it's time.
        if on.auto && on.conn.is_none() && on.retry_at.is_some_and(|t| Instant::now() >= t) {
            self.connect_board(on);
        }
        while let Ok((mid, h)) = on.hash_rx.try_recv() {
            on.hashing.remove(&mid);
            if let (Some(h), Some(m)) = (h, self.media.map.get_mut(&mid)) {
                m.hash = Some(h);
            }
        }
        if on.link == Link::Live {
            self.send_changes(on);
        }
        let mut n = 0;
        while let Some(ev) = on.conn.as_ref().and_then(|c| c.events.try_recv().ok()) {
            self.on_event(on, ev);
            n += 1;
            if n >= 2000 {
                on.more = true;
                self.anim_why |= why::LIVE;
                break;
            }
        }
        self.want_used(on);
        self.start_downloads(on);
        if on.link == Link::Live {
            self.send_cursor(on);
            self.send_me(on);
        }
        // Others' cursors glide to where they are.
        let dt = on.tick_at.elapsed().as_secs_f64().clamp(0.001, 0.1);
        on.tick_at = Instant::now();
        let (now, ppp) = (crate::pets::now(), self.egui_ctx.pixels_per_point() as f64);
        let mut pet_due: Option<f64> = None;
        for p in on.peers.values_mut().filter(|_| !self.in_background) {
            if let Some(c) = p.cursor {
                let before = p.shown;
                let d = c - p.shown;
                if d.length() * self.camera.zoom > 0.5 {
                    p.shown += d * (1.0 - (-dt * 18.0).exp());
                    self.anim_why |= why::LIVE;
                } else {
                    p.shown = c;
                }
                // Their pet runs after it, only while it's on screen.
                if p.pet.is_some() {
                    let at = self.camera.world_to_screen(p.shown);
                    let margin = 120.0 * ppp;
                    let seen = at.x > -margin && at.y > -margin && at.x < self.camera.viewport.x + margin && at.y < self.camera.viewport.y + margin;
                    let moved = (p.shown - before) * self.camera.zoom / ppp;
                    if !seen {
                        p.buddy.reset(now);
                    } else if p.buddy.step(egui::vec2(moved.x as f32, moved.y as f32), now) {
                        self.anim_why |= why::LIVE;
                    }
                    if let Some(s) = p.buddy.next_change(now) {
                        pet_due = Some(pet_due.map_or(s, |d| d.min(s)));
                    }
                }
            }
        }
        self.pet_due_in(pet_due);
        if on.has_copy() && self.board.edits != on.team_rev {
            if on.team_at.elapsed() > TEAM_SAVE_EVERY {
                self.save_team(on);
            } else if !on.save_soon {
                on.save_soon = true;
                self.wake_in(TEAM_SAVE_EVERY);
            }
        }
        if on.conn.is_none() && on.changes_at.elapsed() > Duration::from_millis(500) {
            on.changes_at = Instant::now();
            on.changes = self.offline_changes(on);
        }
        // The first time a teammate has a board open in front of them.
        if !on.asked && on.ever_live && !on.local && !self.in_background && self.save_prompt.is_none() {
            on.asked = true;
            on.team_rev = u64::MAX;
            self.save_prompt = Some(on.board_name.clone());
        }
    }

    fn offline_changes(&self, on: &Online) -> usize {
        let ids: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).collect();
        self.board.items().iter().filter(|it| on.base.get(&it.id).is_none_or(|b| !same_item(b, it))).count()
            + on.base.keys().filter(|id| !ids.contains(id)).count()
    }

    /// Compare the board with what the server has, send what changed.
    fn send_changes(&mut self, on: &mut Online) {
        let items: Vec<Item> = self.board.items().to_vec();
        let on_board: HashSet<ItemId> = items.iter().map(|it| it.id).collect();
        let mut upserts = Vec::new();
        let mut changed = Vec::new();
        let mut cur_order = Vec::with_capacity(items.len());
        for it in items {
            let was = on.base.get(&it.id);
            let same = was.is_some_and(|b| same_item(b, &it));
            let known = was.is_some();
            // (None: its media can't be shared yet - still hashing or loading. It's sent
            // later; it must never look like it was deleted.)
            // (A board server that doesn't know comments would show them as frames.)
            let rec = if it.is_comment() && !on.can_comment() { None } else { self.rec_from_item(on, &it) };
            if rec.is_some() || known {
                cur_order.push(it.id);
            }
            if let (Some(rec), false) = (rec, same) {
                upserts.push(rec);
                changed.push(it);
            }
        }
        let removes: Vec<u64> = on.base.keys().filter(|id| !on_board.contains(id)).copied().collect();
        // Without an order the server puts new items on top: is that where they are?
        let shared: HashSet<ItemId> = cur_order.iter().copied().collect();
        let mut there: Vec<ItemId> = on.base_order.iter().copied().filter(|id| shared.contains(id)).collect();
        there.extend(upserts.iter().map(|r| r.id).filter(|id| !on.base.contains_key(id)));
        let order = (there != cur_order).then(|| cur_order.clone());

        if upserts.is_empty() && removes.is_empty() && order.is_none() {
            return;
        }
        if on.last_send.elapsed() < SEND_EVERY {
            self.anim_why |= why::LIVE; // send on a later frame
            on.more = true;
            return;
        }
        on.last_send = Instant::now();
        let seq = on.seq;
        on.seq += 1;
        let ids: Vec<ItemId> = upserts.iter().map(|r| r.id).chain(removes.iter().copied()).collect();
        for id in &ids {
            on.pending.insert(*id, seq);
        }
        if order.is_some() {
            on.pending_order = seq;
        }
        on.unsaved.push((seq, ids, order.is_some()));
        for id in &removes {
            on.base.remove(id);
        }
        on.base.extend(changed.into_iter().map(|it| (it.id, it)));
        on.base_order = cur_order;
        on.send(&Msg::Ops { seq, upserts, removes, order });
    }

    /// Our name, colour or cursor was changed in the preferences.
    fn send_me(&mut self, on: &mut Online) {
        if on.server_feats & proto::FEAT_LOOKS == 0 || (on.me_sent.0 == self.profile.name && on.me_sent.1 == self.profile.look()) {
            return;
        }
        if on.me_at.elapsed() < CURSOR_EVERY {
            self.anim_why |= why::LIVE;
            on.more = true;
            return;
        }
        on.me_at = Instant::now();
        on.me_sent = (self.profile.name.clone(), self.profile.look());
        on.send(&Msg::Me { name: on.me_sent.0.clone(), look: on.me_sent.1.clone() });
    }

    /// Others on this board won't see our pet: their server is older (the preferences say so).
    pub fn old_server_pets(&self) -> bool {
        self.online.as_ref().is_some_and(|o| o.link == Link::Live && o.server_feats & proto::FEAT_PETS == 0)
    }

    /// Others on this board won't see our new look yet (the preferences say so).
    pub fn old_server_here(&self) -> bool {
        self.online.as_ref().is_some_and(|o| o.link == Link::Live && o.server_feats & proto::FEAT_LOOKS == 0)
    }

    fn send_cursor(&mut self, on: &mut Online) {
        let follow = self.follow.as_ref().filter(|f| f.tab == self.media.owner);
        // (While following someone our cursor isn't shown: it would move along with their view.)
        let pos = (self.cursor_in_window && !self.in_background && follow.is_none()).then(|| {
            let w = self.camera.screen_to_world(self.cursor);
            [w.x, w.y]
        });
        // Following someone: we see what they see, so whoever follows us gets their view. (Two
        // who follow each other would otherwise zoom out further and further, each to fit the
        // other's whole window.)
        let theirs = follow.and_then(|f| on.peers.get(&f.peer)?.view);
        let (c, size) = theirs.unwrap_or((self.camera.center, self.camera.viewport / self.camera.zoom));
        let now = Some((pos, [c.x, c.y, size.x, size.y]));
        if now == on.cursor_sent {
            return;
        }
        if on.cursor_at.elapsed() < CURSOR_EVERY {
            self.anim_why |= why::LIVE;
            on.more = true;
            return;
        }
        on.cursor_at = Instant::now();
        on.cursor_sent = now;
        on.send(&Msg::Cursor { pos, view: now.map(|(_, v)| v) });
    }

    fn on_event(&mut self, on: &mut Online, ev: Event) {
        match ev {
            Event::Msg(m) => self.on_msg(on, m),
            Event::Downloaded { key, path } => {
                on.in_flight.remove(&key);
                on.dl_done += 1;
                on.team_rev = u64::MAX; // the team copy has a new file
                if let Some(&mid) = on.media_of.get(&key) {
                    self.attach_file(mid, path);
                }
            }
            Event::DownloadFailed { key, reason } => {
                on.in_flight.remove(&key);
                let name = on.infos.get(&key).map(|i| i.name.clone()).unwrap_or_default();
                log::warn!("online: download of \"{name}\" failed: {reason}");
                let tries = on.tries.entry(key.clone()).or_insert(0);
                *tries += 1;
                if *tries < DOWNLOAD_TRIES {
                    on.want.push(key);
                } else {
                    self.tell(on, format!("Couldn't get \"{name}\" from the server: {reason}"));
                }
            }
            Event::Refused { reason, kind } => {
                let was = on.link == Link::Live;
                on.lost();
                log::info!("online: \"{}\" refused ({kind:?}): {reason}", on.board_name);
                match kind {
                    // These can pass by themselves.
                    RefuseKind::Busy | RefuseKind::HostOld | RefuseKind::Other => {
                        self.retry(on, Duration::from_secs(if kind == RefuseKind::HostOld { 60 } else { 15 }));
                    }
                    // Back when the studio lists the board again (shared again, new link,
                    // updated app): `studio::pump_studios`.
                    RefuseKind::Code | RefuseKind::Gone | RefuseKind::AppOld => {
                        on.auto = false;
                        on.retry_at = None;
                        if kind == RefuseKind::AppOld {
                            self.updater.check_now();
                        }
                    }
                }
                if on.board_name.is_empty() && self.board.is_empty() {
                    self.untitled = "Not available".into();
                }
                if was || on.retries <= 1 {
                    self.tell(on, reason.clone());
                }
                on.link = Link::Offline(reason);
                self.save_team(on);
            }
            Event::Closed(reason) => {
                // Lost by itself (server restarted, network hiccup, PC slept): try again soon.
                let was = on.link == Link::Live;
                on.lost();
                if was {
                    self.tell(on, format!("{} - reconnecting...", plain(&reason)));
                    self.save_team(on);
                }
                on.link = Link::Offline(plain(&reason).to_string());
                if on.auto {
                    let d = retry_delay(on.retries + 1, on.local);
                    if was || on.retries < 3 || on.retries % 20 == 0 {
                        log::info!("online: \"{}\": {reason}; trying again in {}s (try {})", on.board_name, d.as_secs(), on.retries + 1);
                    }
                    self.retry(on, d);
                }
            }
        }
    }

    fn retry(&self, on: &mut Online, d: Duration) {
        on.retries += 1;
        on.retry_at = Some(Instant::now() + d);
        self.wake_in(d);
    }

    fn on_msg(&mut self, on: &mut Online, m: Msg) {
        match m {
            Msg::Welcome { peer, board, peers, items, media, feats } => {
                on.server_feats = feats;
                on.me = peer;
                self.on_welcome(on, board, peers, items, media);
            }
            Msg::Remote { from: _, upserts, removes, order } => {
                let mine = |id: &u64| on.pending.get(id).is_some_and(|s| *s > on.acked);
                let ups: Vec<Item> =
                    upserts.iter().filter(|r| !mine(&r.id)).filter_map(|r| self.item_from_rec(on, r)).collect();
                let rem: HashSet<ItemId> = removes.iter().filter(|id| !mine(id)).copied().collect();
                let order = order.filter(|_| on.pending_order <= on.acked);
                if ups.is_empty() && rem.is_empty() && order.is_none() {
                    return;
                }
                // Theirs is newer than what we sent: ours needn't be brought back.
                let newer: HashSet<ItemId> = ups.iter().map(|it| it.id).chain(rem.iter().copied()).collect();
                for (_, ids, _) in &mut on.unsaved {
                    ids.retain(|id| !newer.contains(id));
                }
                for it in &ups {
                    on.base.insert(it.id, it.clone());
                }
                for id in &rem {
                    on.base.remove(id);
                }
                self.board.apply_remote(ups, &rem, order.as_deref());
                self.selection.retain(|id| !rem.contains(id));
                on.base_order = self.board.items().iter().map(|it| it.id).filter(|id| on.base.contains_key(id)).collect();
                self.window.request_redraw();
            }
            Msg::Invite { code } => {
                let wanted = std::mem::take(&mut on.invite_wanted);
                on.invite = Some(code);
                if wanted {
                    self.copy_invite(on);
                }
            }
            Msg::Ack { seq } => {
                on.acked = on.acked.max(seq);
                if on.pending.len() > 4096 {
                    let acked = on.acked;
                    on.pending.retain(|_, s| *s > acked);
                }
            }
            Msg::Saved { seq } => {
                on.unsaved.retain(|(s, _, _)| *s > seq);
                if on.unsaved.is_empty() {
                    on.team_rev = u64::MAX; // the copy must not bring these back later
                }
            }
            Msg::MediaAdded { media } => {
                on.announced.insert(media.key.clone());
                self.placeholder_media(on, &media);
            }
            Msg::MediaReady { key, path } => {
                if let Some(i) = on.infos.get_mut(&key) {
                    i.ready = true;
                }
                if on.sending.remove(&key) {
                    on.sent += 1;
                }
                let Some(&mid) = on.media_of.get(&key) else { return };
                let pending = self.media.get(mid).is_some_and(|m| matches!(m.origin, Origin::Pending));
                // Only trust a local filesystem path when connected to THIS PC's own board server,
                // AND verify the path is actually inside the server's boards root folder.
                let trusted_path = path.filter(|p| on.local && is_inside_local_server_root(p));
                match trusted_path {
                    // On the server's PC its files are used as they are, no second copy.
                    Some(p) if pending => self.attach_file(mid, p),
                    Some(p) => {
                        if let Some(m) = self.media.map.get_mut(&mid) {
                            m.origin = Origin::File(p);
                        }
                    }
                    None => on.want_rev = u64::MAX, // downloaded if the board uses it
                }
            }
            Msg::NeedMedia { key, from } => {
                let src = on.media_of.get(&key).and_then(|mid| self.source_of(*mid));
                if let (Some((src, _, _)), Some(c)) = (src, &on.conn) {
                    c.upload(key, src, from);
                }
            }
            Msg::MediaLost { key } => {
                if let Some(&mid) = on.media_of.get(&key) {
                    self.offer(on, &key, mid);
                }
            }
            Msg::MediaFailed { key, reason } => {
                on.sending.remove(&key);
                let name = on.media_of.get(&key).and_then(|m| self.media.get(*m)).map(|m| m.name.clone()).unwrap_or_default();
                on.failed.insert(key);
                self.tell(on, format!("\"{name}\" didn't get to the server: {reason}"));
            }
            Msg::FilesGone { keys } => self.files_gone(on, &keys),
            Msg::PeerJoined { peer } => {
                if !self.in_background {
                    self.set_status(format!("{} joined", peer.name));
                }
                on.peers.insert(peer.id, new_peer(peer));
                on.cursor_sent = None; // they don't know yet where we are
            }
            Msg::PeerChanged { peer } => {
                let id = peer.id;
                if let Some(p) = on.peers.get_mut(&id) {
                    let new = new_peer(peer);
                    (p.name, p.color, p.skin, p.pet) = (new.name, new.color, new.skin, new.pet);
                    if let Some(f) = self.follow.as_mut().filter(|f| f.tab == self.media.owner && f.peer == id) {
                        (f.name, f.color) = (p.name.clone(), p.color);
                    }
                    self.window.request_redraw();
                }
            }
            Msg::TimedOut { peer, by, secs } => self.on_timed_out(on, peer, by, secs),
            Msg::PeerLeft { peer } => {
                if let Some(p) = on.peers.remove(&peer)
                    && !self.in_background
                {
                    self.set_status(format!("{} left", p.name));
                }
            }
            Msg::PeerCursor { peer, pos, view } => {
                if let Some(p) = on.peers.get_mut(&peer) {
                    let pos = pos.map(|[x, y]| DVec2::new(x, y));
                    if p.cursor.is_none()
                        && let Some(c) = pos
                    {
                        p.shown = c; // appears where it is, no glide in from elsewhere
                        p.buddy.reset(crate::pets::now());
                    }
                    p.cursor = pos;
                    p.view = view
                        .filter(|v| v.iter().all(|n| n.is_finite()) && v[2] > 0.0 && v[3] > 0.0)
                        .map(|[x, y, w, h]| (DVec2::new(x, y), DVec2::new(w, h)));
                    self.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn on_welcome(&mut self, on: &mut Online, board: String, peers: Vec<proto::PeerInfo>, items: Vec<ItemRec>, media: Vec<MediaInfo>) {
        log::info!("online: live on \"{board}\" ({} items, {} files, {} others)", items.len(), media.len(), peers.len());
        let first = !std::mem::replace(&mut on.ever_live, true);
        on.link = Link::Live;
        on.retries = 0;
        on.retry_at = None;
        on.peers = peers.into_iter().map(|p| (p.id, new_peer(p))).collect();
        on.seq = 1;
        on.acked = 0;
        on.pending.clear();
        on.pending_order = 0;
        let fresh = on.board_name.is_empty();
        if fresh {
            on.board_name = board.clone();
            self.untitled = board.clone();
        }
        if on.folder.as_os_str().is_empty() {
            on.folder = crate::online::unique_path(&crate::online::team_root(), &board);
        }
        on.announced = media.iter().map(|m| m.key.clone()).collect();
        (on.dl_done, on.dl_total, on.sent) = (0, 0, 0);
        on.tries.clear();
        on.want_rev = u64::MAX;
        for m in &media {
            let mid = self.placeholder_media(on, m);
            on.infos.insert(m.key.clone(), m.clone());
            let pending = self.media.get(mid).is_some_and(|m| matches!(m.origin, Origin::Pending));
            match (m.ready, pending) {
                (false, false) => self.offer(on, &m.key, mid),
                _ => {}
            }
        }
        // What we did since we last heard from the server goes on top of its board.
        let main: Vec<Item> = items.iter().filter_map(|r| self.item_from_rec(on, r)).collect();
        if main.len() < items.len() {
            log::warn!("online: {} items of \"{board}\" use files the server doesn't know", items.len() - main.len());
        }
        let m = merge_offline(self.board.items(), &on.base, &on.base_order, &on.carry, on.carry_order, &main);
        on.base_order = main.iter().map(|it| it.id).collect();
        on.base = main.into_iter().map(|it| (it.id, it)).collect();
        on.carry.clear();
        on.carry_order = false;
        self.board.apply_remote(m.apply, &m.remove, Some(&m.order));
        let ids: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).collect();
        self.selection.retain(|id| ids.contains(id));
        on.more = true; // ours is sent by the next `send_changes`
        self.anim_why |= why::LIVE;
        if fresh {
            self.saved_revision = self.board.revision;
            self.fit_view();
            self.tell(on, format!("Opened \"{board}\""));
        } else if m.mine > 0 && !(first && on.local) {
            self.tell(on, format!("Connected - sent {} change{} made meanwhile", m.mine, if m.mine == 1 { "" } else { "s" }));
        } else if !first {
            self.tell(on, "Back online".to_string());
        }
        on.changes = 0;
        self.save_team(on);
    }

    // -----------------------------------------------------------------------
    // Media
    // -----------------------------------------------------------------------

    /// A media from the server's list: make (or find) its local entry.
    fn placeholder_media(&mut self, on: &mut Online, info: &MediaInfo) -> MediaId {
        if let Some(&mid) = on.media_of.get(&info.key) {
            return mid;
        }
        let is_video = info.kind == "video";
        let kind = if is_video { MediaKind::Video } else { MediaKind::Image };
        let ext = crate::media::safe_media_ext(&info.ext, is_video);
        let name = crate::online::safe_media_name(&info.name, &info.kind);
        let mid = self.media.create(name, kind, Origin::Pending, ext);
        if let Some(m) = self.media.map.get_mut(&mid) {
            m.hash = project::parse_hash(&info.key);
        }
        on.media_of.insert(info.key.clone(), mid);
        on.key_of.insert(mid, info.key.clone());
        on.infos.insert(info.key.clone(), info.clone());
        mid
    }

    /// The file for a media is here: load it like an import.
    fn attach_file(&mut self, mid: MediaId, path: PathBuf) {
        let max_side = self.gpu.max_texture_side;
        let Some(m) = self.media.map.get_mut(&mid) else { return };
        if !matches!(m.origin, Origin::Pending) {
            return;
        }
        m.origin = Origin::File(path.clone());
        match m.kind {
            MediaKind::Image => self.loader.submit(mid, Source::File(path), max_side),
            MediaKind::Video => self.video_jobs.prepare(mid, VideoSource::File(path)),
        }
        self.window.request_redraw();
    }

    /// The server removed files whose items were deleted a while ago. Those we have ourselves are offered again when
    /// an undo brings them back; the others can't come back.
    fn files_gone(&mut self, on: &mut Online, keys: &[String]) {
        let mut lost = HashSet::new();
        for key in keys {
            on.announced.remove(key);
            on.sending.remove(key);
            on.want.retain(|k| k != key);
            if let Some(i) = on.infos.get_mut(key) {
                i.ready = false;
            }
            let here: Vec<MediaId> =
                on.key_of.iter().filter(|(m, k)| *k == key && self.source_of(**m).is_none()).map(|(m, _)| *m).collect();
            for mid in here {
                if let Some(m) = self.media.map.get_mut(&mid) {
                    m.origin = Origin::Pending; // if someone adds the same file again, it's loaded anew
                }
                lost.insert(mid);
            }
        }
        log::info!("online: {} files of \"{}\" were cleaned, {} of them we don't have", keys.len(), on.board_name, lost.len());
        self.board.forget_media(&lost);
        on.more = true;
    }

    /// Put the files that the board's items need on the download list, and take those of
    /// deleted items off it. (On the server's PC they come as paths instead.)
    fn want_used(&mut self, on: &mut Online) {
        if on.link != Link::Live || on.local || on.want_rev == self.board.edits {
            return;
        }
        on.want_rev = self.board.edits;
        let used: HashSet<MediaId> = self.board.items().iter().map(|it| it.media).collect();
        let before = on.want.len();
        let media_of = &on.media_of;
        on.want.retain(|k| media_of.get(k).is_some_and(|m| used.contains(m)));
        on.dl_total = on.dl_total.saturating_sub(before - on.want.len());
        for mid in used {
            let Some(key) = on.key_of.get(&mid).cloned() else { continue };
            let pending = self.media.get(mid).is_some_and(|m| matches!(m.origin, Origin::Pending));
            let here = on.infos.get(&key).is_some_and(|i| i.ready);
            if pending && here && on.tries.get(&key).is_none_or(|n| *n < DOWNLOAD_TRIES) {
                want(on, &key);
            }
        }
    }

    /// Download what's missing: what's nearest the middle of the screen first.
    fn start_downloads(&mut self, on: &mut Online) {
        let Some(conn) = on.conn.as_ref() else { return };
        while on.in_flight.len() < PARALLEL_DOWNLOADS && !on.want.is_empty() {
            let centre = self.camera.center;
            let dist = |key: &String| -> f64 {
                let Some(&mid) = on.media_of.get(key) else { return f64::MAX };
                self.board
                    .items()
                    .iter()
                    .filter(|it| it.media == mid)
                    .map(|it| (it.pos + it.size * 0.5 - centre).length())
                    .fold(f64::MAX, f64::min)
            };
            let best = (0..on.want.len())
                .min_by(|&a, &b| dist(&on.want[a]).total_cmp(&dist(&on.want[b])))
                .expect("not empty");
            let key = on.want.swap_remove(best);
            let Some(info) = on.infos.get(&key) else { continue };
            conn.download(&key, &on.folder, &info.name, &info.kind);
            on.in_flight.insert(key);
        }
    }

    /// Where a media's bytes are: to upload, how many, and (if they're in a file) for a
    /// server on this PC. None while we don't have them ourselves.
    fn source_of(&self, mid: MediaId) -> Option<(UploadSrc, u64, Option<LocalSrc>)> {
        let file = |path: &PathBuf, offset: u64, len: u64| {
            let path = path.clone();
            (UploadSrc::File { path: path.clone(), offset, len }, len, Some(LocalSrc { path, offset, len }))
        };
        match &self.media.get(mid)?.origin {
            Origin::File(p) => Some(file(p, 0, std::fs::metadata(p).ok()?.len())),
            Origin::Elmb { path, offset, len } => Some(file(path, *offset, *len)),
            Origin::Memory(b) => Some((UploadSrc::Bytes(b.clone()), b.len() as u64, None)),
            Origin::Pending => None,
        }
    }

    /// Tell the server we have this file; it says `NeedMedia` if it wants it.
    fn offer(&mut self, on: &mut Online, key: &str, mid: MediaId) {
        if on.failed.contains(key) {
            return;
        }
        let (Some((_, size, local)), Some(m)) = (self.source_of(mid), self.media.get(mid)) else { return };
        let media = MediaInfo { key: key.into(), name: m.name.clone(), kind: m.kind.as_str().into(), ext: m.ext.clone(), size, ready: false };
        on.sending.insert(key.to_string());
        on.infos.entry(key.to_string()).or_insert_with(|| media.clone());
        on.send(&Msg::AddMedia { media, local: local.filter(|_| on.local) });
    }

    /// The media key for one of our media, offering it to the server the first time. None
    /// while it can't be shared yet (still hashing / loading).
    fn media_key(&mut self, on: &mut Online, mid: MediaId) -> Option<String> {
        if let Some(k) = on.key_of.get(&mid)
            && on.announced.contains(k)
        {
            return Some(k.clone());
        }
        let m = self.media.get(mid)?;
        if matches!(m.origin, Origin::Pending) {
            // Not ours to send (downloading) or not saved yet (a paste being encoded).
            return on.key_of.get(&mid).cloned().filter(|_| on.conn.is_none());
        }
        let Some(hash) = m.hash else {
            if on.hashing.insert(mid) {
                let src = match &m.origin {
                    Origin::File(p) => HashSrc::File { path: p.clone(), offset: 0, len: None },
                    Origin::Elmb { path, offset, len } => HashSrc::File { path: path.clone(), offset: *offset, len: Some(*len) },
                    Origin::Memory(b) => HashSrc::Bytes(b.clone()),
                    Origin::Pending => unreachable!(),
                };
                let _ = on.hash_tx.send((mid, src));
            }
            return None;
        };
        let key = hex(&hash);
        on.key_of.insert(mid, key.clone());
        // (The same file under two local ids is shared once.)
        on.media_of.entry(key.clone()).or_insert(mid);
        if on.conn.is_some() && !on.announced.contains(&key) {
            self.offer(on, &key, mid);
            on.announced.insert(key.clone());
        }
        Some(key)
    }

    fn rec_from_item(&mut self, on: &mut Online, it: &Item) -> Option<ItemRec> {
        let mut rec = plain_rec(it);
        if let Some(c) = &it.comment {
            rec.comment = Some((**c).clone());
        } else if let Some(n) = &it.note {
            rec.note = Some(proto::NoteRec { text: n.text.clone(), size: n.size, color: n.color });
        } else if it.media == SOLID_MEDIA {
            rec.color = Some(it.color);
            rec.stroke = it.stroke.as_deref().cloned();
        } else {
            rec.media = Some(self.media_key(on, it.media)?);
            rec.links = it.links.as_deref().cloned();
        }
        Some(rec)
    }

    fn item_from_rec(&self, on: &Online, r: &ItemRec) -> Option<Item> {
        if let Some(c) = &r.comment {
            return Some(crate::comments::item(r.id, DVec2::new(r.x, r.y), DVec2::new(r.w, r.h), c.clone()));
        }
        let (media, note, color) = if let Some(n) = &r.note {
            (NOTE_MEDIA, Some(Arc::new(Note { text: n.text.clone(), size: n.size, color: n.color })), [1.0; 3])
        } else if let Some(k) = &r.media {
            (*on.media_of.get(k)?, None, [1.0; 3])
        } else {
            (SOLID_MEDIA, None, r.color.unwrap_or([0.5; 3]))
        };
        // (Not sent back: `base` gets the same box.)
        let size = note.as_ref().map_or(DVec2::new(r.w, r.h), |n| n.box_of_height(r.w, r.h));
        let stroke = r.stroke.clone().filter(|_| media == SOLID_MEDIA).and_then(crate::draw::Stroke::good).map(Arc::new);
        let links = crate::pdf::checked_opt(r.links.clone()).filter(|_| r.media.is_some());
        Some(Item { id: r.id, media, pos: DVec2::new(r.x, r.y), size, color, note, crop: r.crop.and_then(crate::board::good_crop), stroke, comment: None, links })
    }

    // -----------------------------------------------------------------------
    // Team copy on disk
    // -----------------------------------------------------------------------

    fn save_team(&mut self, on: &mut Online) {
        if !on.has_copy() {
            return;
        }
        on.save_soon = false;
        if let Err(e) = std::fs::create_dir_all(&on.folder) {
            log::warn!("online: can't create {}: {e}", on.folder.display());
            return;
        }
        // Pasted pictures only live in memory: give them a file in the folder.
        let items: Vec<Item> = self.board.items().to_vec();
        for it in &items {
            if let Some(m) = self.media.map.get_mut(&it.media)
                && let Origin::Memory(bytes) = &m.origin
            {
                let path = crate::online::unique_path(&on.folder, &format!("{}.{}", m.name, m.ext));
                if std::fs::write(&path, bytes.as_slice()).is_ok() {
                    m.origin = Origin::File(path);
                }
            }
        }
        let to_rec = |app: &mut App, on: &mut Online, it: &Item| -> Option<ItemRec> {
            if it.note.is_some() || it.comment.is_some() || it.media == SOLID_MEDIA {
                return app.rec_from_item(on, it);
            }
            let key = on.key_of.get(&it.media).cloned().or_else(|| app.media.get(it.media)?.hash.map(|h| hex(&h)));
            let key = key?;
            on.key_of.insert(it.media, key.clone());
            on.media_of.entry(key.clone()).or_insert(it.media);
            Some(ItemRec { media: Some(key), ..plain_rec(it) })
        };
        let cur: Vec<ItemRec> = items.iter().filter_map(|it| to_rec(self, on, it)).collect();
        let base_items: Vec<Item> = on.base_order.iter().filter_map(|id| on.base.get(id).cloned()).collect();
        let base: Vec<ItemRec> = base_items.iter().filter_map(|it| to_rec(self, on, it)).collect();
        let mut keys: Vec<String> = cur.iter().chain(base.iter()).filter_map(|r| r.media.clone()).collect();
        keys.sort();
        keys.dedup();
        let media: Vec<TeamMedia> = keys
            .into_iter()
            .filter_map(|k| {
                let mid = *on.media_of.get(&k)?;
                let m = self.media.get(mid)?;
                let file = match &m.origin {
                    Origin::File(p) => Some(p.clone()),
                    _ => None,
                };
                let size = file.as_ref().and_then(|f| std::fs::metadata(f).ok()).map_or(0, |md| md.len());
                let info = on.infos.get(&k).cloned().unwrap_or(MediaInfo {
                    key: k.clone(),
                    name: m.name.clone(),
                    kind: m.kind.as_str().into(),
                    ext: m.ext.clone(),
                    size,
                    ready: false,
                });
                Some(TeamMedia { info, file })
            })
            .collect();
        let mut unsaved: Vec<u64> = on.unsaved.iter().flat_map(|(_, ids, _)| ids).chain(&on.carry).copied().collect();
        unsaved.sort();
        unsaved.dedup();
        let team = TeamFile {
            version: 2,
            board: on.board_name.clone(),
            board_id: on.board_id.clone(),
            addr: on.addr.clone(),
            code: on.code.clone(),
            offline: on.by_choice,
            asked: on.asked,
            base,
            items: cur,
            unsaved,
            unsaved_order: on.carry_order || on.unsaved.iter().any(|u| u.2),
            media,
        };
        let path = on.folder.join("team.json");
        let r = serde_json::to_vec(&team).map_err(std::io::Error::other).and_then(|b| crate::online::store::write_whole(&path, &b));
        if let Err(e) = r {
            log::warn!("online: couldn't write {}: {e}", path.display());
        }
        on.team_rev = self.board.edits;
        on.team_at = Instant::now();
        self.saved_revision = self.board.revision;
    }

    /// "Save local copy" (a normal .elmb, nothing goes to the server).
    pub fn save_local_copy(&mut self) {
        self.save_as();
    }
}

/// Verify that a server-supplied local path actually lives under this PC's board server root.
fn is_inside_local_server_root(path: &Path) -> bool {
    let Some(cfg) = crate::online::config::ServerConfig::load() else { return false };
    let (Ok(root), Ok(target)) = (std::fs::canonicalize(&cfg.root), std::fs::canonicalize(path)) else {
        return false;
    };
    target.is_file() && target.starts_with(&root)
}

/// An item's place and size, without what it shows.
fn plain_rec(it: &Item) -> ItemRec {
    ItemRec { id: it.id, media: None, x: it.pos.x, y: it.pos.y, w: it.size.x, h: it.size.y, color: None, note: None, crop: it.crop, stroke: None, comment: None, links: None }
}

/// Without the technical part in brackets (that's for the log).
pub(super) fn plain(reason: &str) -> &str {
    reason.split(" (").next().unwrap_or(reason)
}

/// Put a file on the download list.
fn want(on: &mut Online, key: &str) {
    if !on.want.iter().any(|k| k == key) && !on.in_flight.contains(key) {
        on.want.push(key.to_string());
        on.dl_total += 1;
    }
}

fn new_peer(p: proto::PeerInfo) -> Peer {
    let [r, g, b] = p.look.color.unwrap_or(crate::prefs::COLORS[p.id as usize % crate::prefs::COLORS.len()]);
    let buddy = crate::pets::Buddy::default();
    Peer { name: p.name, color: egui::Color32::from_rgb(r, g, b), skin: p.look.skin, pet: p.look.pet, buddy, cursor: None, shown: DVec2::ZERO, view: None, timeout_until: None }
}

/// Where our camera goes to see what they see: all of it, as big as our window allows.
/// Only their cursor is known (older version): there, at our own zoom.
pub(super) fn view_of(p: &Peer, camera: &crate::camera::Camera) -> Option<(DVec2, f64)> {
    let Some((center, size)) = p.view else { return p.cursor.map(|c| (c, camera.zoom)) };
    let zoom = (camera.viewport / size).min_element();
    Some((center, zoom.clamp(crate::camera::MIN_ZOOM, crate::camera::MAX_ZOOM)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_of_a_teammate() {
        let cam = crate::camera::Camera { center: DVec2::ZERO, zoom: 0.3, viewport: DVec2::new(1000.0, 800.0), floor: crate::camera::MIN_ZOOM };
        let mut p = new_peer(proto::PeerInfo { id: 1, name: "Max".into(), look: Default::default() });
        assert_eq!(view_of(&p, &cam), None);
        p.cursor = Some(DVec2::new(5.0, 6.0));
        assert_eq!(view_of(&p, &cam), Some((DVec2::new(5.0, 6.0), 0.3)));
        // A wider window than ours: all of it fits.
        p.view = Some((DVec2::new(70.0, 80.0), DVec2::new(4000.0, 1000.0)));
        assert_eq!(view_of(&p, &cam), Some((DVec2::new(70.0, 80.0), 0.25)));
    }

    fn item(id: u64, x: f64) -> Item {
        Item { id, media: SOLID_MEDIA, pos: DVec2::new(x, 0.0), size: DVec2::ONE, color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None }
    }

    /// Run the merge on a real board; gives (id, x) in draw order, and how many changes of
    /// ours it found.
    fn merged(ours: &[Item], base: &[Item], carry: &[u64], carry_order: bool, main: &[Item]) -> (Vec<(u64, f64)>, usize) {
        let mut b = Board::new();
        b.apply_remote(ours.to_vec(), &HashSet::new(), None);
        let base_map = base.iter().map(|it| (it.id, it.clone())).collect();
        let order: Vec<u64> = base.iter().map(|it| it.id).collect();
        let m = merge_offline(b.items(), &base_map, &order, &carry.iter().copied().collect(), carry_order, main);
        b.apply_remote(m.apply, &m.remove, Some(&m.order));
        (b.items().iter().map(|it| (it.id, it.pos.x)).collect(), m.mine)
    }

    #[test]
    fn a_turned_drawing_is_a_change() {
        let s = |p: Vec<u16>| Some(Arc::new(crate::draw::Stroke { w: 0.1, p, ..Default::default() }));
        let a = Item { stroke: s(vec![0, 0, 65535, 65535]), ..item(1, 0.0) };
        // The same box, the other diagonal.
        assert!(!same_item(&a, &Item { stroke: s(vec![0, 65535, 65535, 0]), ..a.clone() }));
        assert!(same_item(&a, &Item { stroke: s(vec![0, 0, 65535, 65535]), ..a.clone() }));
    }

    #[test]
    fn offline_work_goes_on_top() {
        let base = [item(1, 0.0), item(2, 0.0), item(3, 0.0)];
        // Offline we moved 1, deleted 2, added 9. Meanwhile others moved 3 and added 4.
        let ours = [item(1, 50.0), item(3, 0.0), item(9, 9.0)];
        let main = [item(1, 0.0), item(2, 0.0), item(3, 7.0), item(4, 4.0)];
        let (got, mine) = merged(&ours, &base, &[], false, &main);
        assert_eq!(got, [(1, 50.0), (3, 7.0), (4, 4.0), (9, 9.0)]);
        assert_eq!(mine, 3);
    }

    #[test]
    fn untouched_boards_follow_the_server() {
        let base = [item(1, 0.0), item(2, 0.0)];
        let main = [item(3, 3.0), item(2, 8.0)]; // 1 deleted, 2 moved, 3 added below
        let (got, mine) = merged(&base, &base, &[], false, &main);
        assert_eq!(got, [(3, 3.0), (2, 8.0)]);
        assert_eq!(mine, 0);
    }

    /// The server crashed before it saved what we had sent: it isn't lost, and what the
    /// server doesn't know isn't taken for deleted.
    #[test]
    fn sent_but_unsaved_work_comes_back() {
        // `base` already has our changes (moved 1, added 5, deleted 2): they were sent.
        let base = [item(1, 50.0), item(5, 5.0)];
        let main = [item(1, 0.0), item(2, 0.0)];
        let (got, mine) = merged(&base, &base, &[1, 2, 5], false, &main);
        assert_eq!(got, [(1, 50.0), (5, 5.0)]);
        assert_eq!(mine, 3);
        // The same when the server had saved them after all: nothing left to send.
        let (got, mine) = merged(&base, &base, &[1, 2, 5], false, &base);
        assert_eq!((got.len(), mine), (2, 0));
    }

    #[test]
    fn our_order_is_kept() {
        let base = [item(1, 0.0), item(2, 0.0), item(3, 0.0)];
        let ours = [item(3, 0.0), item(1, 0.0), item(2, 0.0)]; // 3 sent to the back
        let main = [item(1, 0.0), item(2, 0.0), item(3, 0.0), item(4, 0.0)];
        let ids = |(v, _): (Vec<(u64, f64)>, usize)| v.into_iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(ids(merged(&ours, &base, &[], false, &main)), [3, 1, 2, 4]);
        assert_eq!(ids(merged(&ours, &ours, &[], true, &main)), [3, 1, 2, 4], "sent, but not saved");
        assert_eq!(ids(merged(&ours, &ours, &[], false, &main)), [1, 2, 3, 4], "someone else changed it");
    }

    /// A shared .elmb: the server's board starts empty, ours goes in whole.
    #[test]
    fn sharing_fills_the_empty_board() {
        let ours = [item(1, 1.0), item(2, 2.0)];
        let (got, mine) = merged(&ours, &[], &[], false, &[]);
        assert_eq!((got.len(), mine), (2, 2));
    }

    #[test]
    fn retries_go_on_forever() {
        assert_eq!(retry_delay(1, false), Duration::from_secs(1));
        assert_eq!(retry_delay(1000, false), Duration::from_secs(15));
        assert_eq!(retry_delay(1000, true), Duration::from_secs(2));
    }
}
