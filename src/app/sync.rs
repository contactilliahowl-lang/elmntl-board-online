//! App side of online boards (see `crate::online`):
//! - Share: this PC hosts the showing board; our own app connects to it like everyone else.
//! - Join: a teammate's board opens in its own tab ("team copy") and stays in sync live.
//! - Every frame (`pump_online`) our changes are found by comparing the board with what the
//!   host last knew (`base`) and sent; teammates' changes are applied with
//!   `Board::apply_remote`. While a change of ours is on its way, the host's older view of
//!   that item is ignored (so dragging never rubber-bands); everyone ends up with the host's
//!   order of events, so all copies agree.
//! - Media keys are content hashes, so the same file is only sent once, and keys stay the
//!   same between sessions.
//! - Team copies are saved in Documents\ELMNTL Board Online\<board>\ (media files +
//!   team.json). Offline, the teammate keeps working there; "Push update to main" reconnects
//!   and adds their changes on top of the host's board. "Save local copy" makes a normal
//!   .elmb.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::*;
use crate::online::client::{Conn, Event, UploadSrc};
use crate::online::proto::{self, ItemRec, LocalSrc, MediaInfo, Msg};
use crate::online::server::{self, Server};

/// Our changes go out at most this often (drags send ~30 updates a second).
const SEND_EVERY: Duration = Duration::from_millis(33);
const CURSOR_EVERY: Duration = Duration::from_millis(50);
/// Team copies are written to disk this often while they change.
const TEAM_SAVE_EVERY: Duration = Duration::from_secs(5);
/// Media downloading at the same time.
const PARALLEL_DOWNLOADS: usize = 2;

/// Cursor / name colours, by peer id.
const PEER_COLORS: [egui::Color32; 8] = [
    egui::Color32::from_rgb(0xff, 0x9f, 0x6e),
    egui::Color32::from_rgb(0x7e, 0xe0, 0xb5),
    egui::Color32::from_rgb(0x7c, 0xc4, 0xff),
    egui::Color32::from_rgb(0xff, 0x86, 0xc8),
    egui::Color32::from_rgb(0xf2, 0xd8, 0x6a),
    egui::Color32::from_rgb(0xb4, 0x9c, 0xff),
    egui::Color32::from_rgb(0x6e, 0xe7, 0xe7),
    egui::Color32::from_rgb(0xff, 0x6e, 0x6e),
];

#[allow(dead_code)] // the server is only held (dropping it stops sharing)
pub enum Role {
    Host { server: Server, invites: Vec<(&'static str, String)> },
    Guest,
}

#[derive(Clone, PartialEq)]
pub enum Link {
    Connecting,
    Live,
    /// Not connected (why). Guests keep working on their team copy.
    Offline(String),
}

pub struct Peer {
    pub name: String,
    pub color: egui::Color32,
    /// Where their cursor is (world), and where we draw it (eases after it).
    pub cursor: Option<DVec2>,
    pub shown: DVec2,
}

pub struct Online {
    /// The board tab this is about.
    pub doc: u64,
    pub role: Role,
    pub link: Link,
    conn: Option<Conn>,
    pub board_name: String,
    addr: String,
    code: String,
    pub peers: BTreeMap<u32, Peer>,
    /// The board as the host last knew it (as far as we know).
    base: HashMap<ItemId, Item>,
    base_order: Vec<ItemId>,
    seq: u64,
    acked: u64,
    /// Last change of ours touching each item / the order; the host's older view of them
    /// is ignored until it has acknowledged that change.
    pending: HashMap<ItemId, u64>,
    pending_order: u64,
    key_of: HashMap<MediaId, String>,
    media_of: HashMap<String, MediaId>,
    /// Media the host knows about (so it isn't announced twice).
    announced: HashSet<String>,
    /// Media info from the host, for media we haven't got yet.
    infos: HashMap<String, MediaInfo>,
    hash_tx: crossbeam_channel::Sender<(MediaId, HashSrc)>,
    hash_rx: Receiver<(MediaId, Option<[u8; 32]>)>,
    hashing: HashSet<MediaId>,
    /// Waiting to download (the host has them), and downloading.
    want: Vec<String>,
    in_flight: HashSet<String>,
    pub dl_done: usize,
    pub dl_total: usize,
    /// Guests: the team copy folder (media + team.json). Host: where guests' media go.
    pub folder: PathBuf,
    welcomed: bool,
    /// Host: guests may join (our whole board is on the server).
    host_ready: bool,
    started: Instant,
    /// Guest coming back online with offline changes to add on top of the host's board.
    pushing: bool,
    last_send: Instant,
    cursor_sent: Option<[f64; 2]>,
    cursor_at: Instant,
    team_rev: u64,
    team_at: Instant,
    /// Offline guests: how many items differ from the host's board (for "Push").
    pub changes: usize,
    changes_at: Instant,
    tick_at: Instant,
    /// Host: public address and whether it's reachable from the internet, checked once.
    public_rx: Option<Receiver<(Option<String>, Option<bool>)>>,
    /// Host: this PC's network addresses ("ip:port") for the invite link.
    lan: Vec<String>,
    /// The connection dropped by itself: connect again (stops on Disconnect / refusal).
    pub auto: bool,
    retry_at: Option<Instant>,
    retries: u32,
}

enum HashSrc {
    File { path: PathBuf, offset: u64, len: Option<u64> },
    Bytes(Arc<Vec<u8>>),
}

impl Online {
    fn new(doc: u64, role: Role, addr: String, code: String, board_name: String, folder: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Online {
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
            doc,
            role,
            link: Link::Connecting,
            conn: None,
            board_name,
            addr,
            code,
            peers: BTreeMap::new(),
            base: HashMap::new(),
            base_order: Vec::new(),
            seq: 1,
            acked: 0,
            pending: HashMap::new(),
            pending_order: 0,
            key_of: HashMap::new(),
            media_of: HashMap::new(),
            announced: HashSet::new(),
            infos: HashMap::new(),
            hash_tx,
            hash_rx,
            hashing: HashSet::new(),
            want: Vec::new(),
            in_flight: HashSet::new(),
            dl_done: 0,
            dl_total: 0,
            folder,
            welcomed: false,
            host_ready: false,
            started: now,
            pushing: false,
            last_send: now,
            cursor_sent: None,
            cursor_at: now,
            team_rev: u64::MAX,
            team_at: now,
            changes: 0,
            changes_at: now,
            tick_at: now,
            public_rx: None,
            lan: Vec::new(),
            auto: false,
            retry_at: None,
            retries: 0,
        }
    }

    pub fn is_host(&self) -> bool {
        matches!(self.role, Role::Host { .. })
    }

    pub fn invites(&self) -> &[(&'static str, String)] {
        match &self.role {
            Role::Host { invites, .. } => invites,
            Role::Guest => &[],
        }
    }

    pub fn invite(&self) -> String {
        proto::invite(&self.addr, &self.code)
    }

    fn connect(&mut self, name: &str, local_token: Option<String>, wake: Arc<dyn Fn() + Send + Sync>) {
        let hello = Msg::Hello { version: proto::VERSION, code: self.code.clone(), name: name.to_string(), local_token };
        self.conn = Some(Conn::connect(self.addr.clone(), hello, wake));
        self.link = Link::Connecting;
        self.welcomed = false;
        self.peers.clear();
        self.started = Instant::now();
    }

    fn send(&self, m: &Msg) {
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
}

/// Join dialog state (File > Join online board, or Ctrl+V of an invite link).
pub struct JoinDialog {
    pub invite: String,
    pub name: String,
    pub error: Option<String>,
    /// Team copies on this PC: (board name, team.json path, has offline changes).
    pub copies: Vec<(String, PathBuf, usize)>,
}

/// team.json in a team copy folder.
#[derive(Serialize, Deserialize)]
struct TeamFile {
    version: u32,
    board: String,
    addr: String,
    code: String,
    /// The board as the host last had it.
    base: Vec<ItemRec>,
    /// The board as it is in this copy.
    items: Vec<ItemRec>,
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
        && match (&a.note, &b.note) {
            (None, None) => true,
            (Some(x), Some(y)) => Arc::ptr_eq(x, y) || (x.text == y.text && x.size == y.size && x.color == y.color),
            _ => false,
        }
}

/// Team copies on this PC (newest first).
pub fn team_copies() -> Vec<(String, PathBuf, usize)> {
    let mut out: Vec<(std::time::SystemTime, String, PathBuf, usize)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(crate::online::team_root()) else { return Vec::new() };
    for e in rd.flatten() {
        let p = e.path().join("team.json");
        let Ok(bytes) = std::fs::read(&p) else { continue };
        let Ok(t) = serde_json::from_slice::<TeamFile>(&bytes) else { continue };
        let changes = count_changes(&t.base, &t.items);
        let when = std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        out.push((when, t.board, p, changes));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, n, p, c)| (n, p, c)).collect()
}

fn count_changes(base: &[ItemRec], items: &[ItemRec]) -> usize {
    let b: HashMap<u64, &ItemRec> = base.iter().map(|r| (r.id, r)).collect();
    let ids: HashSet<u64> = items.iter().map(|r| r.id).collect();
    items.iter().filter(|r| b.get(&r.id).is_none_or(|x| *x != *r)).count() + base.iter().filter(|r| !ids.contains(&r.id)).count()
}

impl App {
    fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let w = self.window.clone();
        Arc::new(move || w.request_redraw())
    }

    /// The online session is about the board that's showing.
    pub fn online_here(&self) -> Option<&Online> {
        self.online.as_ref().filter(|o| o.doc == self.media.owner)
    }

    // -----------------------------------------------------------------------
    // Starting / ending
    // -----------------------------------------------------------------------

    /// File > Share online: host the showing board from this PC.
    pub fn host_online(&mut self) {
        if let Some(o) = &self.online {
            let msg = if o.doc == self.media.owner { "This board is already online" } else { "Another board is online: stop that first" };
            self.set_status(msg);
            return;
        }
        if self.team {
            self.set_status("This is a teammate's board: it's already online through them");
            return;
        }
        self.commit_edit();
        let name = self.file_name();
        let (key, folder) = match &self.current_file {
            Some(p) => (
                p.display().to_string(),
                p.parent().unwrap_or(Path::new(".")).join(format!("{name} media")),
            ),
            None => (format!("untitled:{name}"), crate::online::team_root().join(format!("{name} media"))),
        };
        let code = crate::online::hosting_code(&key);
        let server = match server::start(name.clone(), folder.clone(), code.clone()) {
            Ok(s) => s,
            Err(e) => {
                self.set_status(format!("Couldn't start sharing: {e}"));
                return;
            }
        };
        let port = server.port;
        let lan: Vec<String> = crate::online::reachable_addresses().into_iter().map(|(_, ip)| format!("{ip}:{port}")).collect();
        let invites = vec![("Invite", proto::invite(&lan.join(","), &code))];
        let token = server.token.clone();
        let mut on = Online::new(
            self.media.owner,
            Role::Host { server, invites },
            format!("127.0.0.1:{port}"),
            code,
            name.clone(),
            folder,
            self.waker(),
        );
        on.connect(&self.profile.name, Some(token), self.waker());
        on.lan = lan;
        // The invite link gets the public address too (teammates elsewhere) once we know it
        // and that it's reachable (a forwarded port on the router); then it's copied.
        let (tx, rx) = crossbeam_channel::bounded(1);
        let wake = self.waker();
        std::thread::spawn(move || {
            let _ = tx.send(check_public(port));
            wake();
        });
        on.public_rx = Some(rx);
        self.online = Some(on);
        self.set_status(format!("Sharing \"{name}\" - checking if teammates can reach you from the internet..."));
    }

    /// The internet check is back: build the invite link (internet + network addresses;
    /// the app joining tries them all) and copy it.
    fn finish_invite(&mut self, on: &mut Online, ip: Option<String>, reachable: Option<bool>) {
        let port = on.addr.rsplit(':').next().unwrap_or("").to_string();
        let mut addrs = on.lan.clone();
        let public = ip.clone().filter(|_| reachable != Some(false));
        if let Some(ip) = &public {
            addrs.insert(0, format!("{ip}:{port}"));
        }
        let link = proto::invite(&addrs.join(","), &on.code);
        if let Role::Host { invites, .. } = &mut on.role {
            *invites = vec![("Invite", link.clone())];
        }
        let copied = std::env::var("ELMNTL_HOST").is_err() // test hook: leave the clipboard alone
            && arboard::Clipboard::new().and_then(|mut c| c.set_text(link.clone())).is_ok();
        let what = if copied { "invite link copied" } else { "invite link ready (Copy invite)" };
        let busy = if port != proto::DEFAULT_PORT.to_string() { format!(" (port {} was busy, so {port} is used)", proto::DEFAULT_PORT) } else { String::new() };
        let reach = match (&public, reachable) {
            (Some(_), Some(true)) => "works over the internet and on your network".to_string(),
            (Some(_), _) => "couldn't test internet access".to_string(),
            (None, Some(false)) => format!("same network only: {}:{port} isn't reachable from the internet{busy}", ip.unwrap_or_default()),
            (None, _) => "same network only".to_string(),
        };
        log::info!("online: invite {link} ({reach})");
        self.set_status(format!("Sharing \"{}\" - {what}: {reach}", on.board_name));
    }

    /// Join dialog's Join: open the host's board in a new tab, live.
    pub fn join_online(&mut self, invite: &str) {
        let Some((addr, code)) = proto::parse_invite(invite) else {
            if let Some(d) = self.join.as_mut() {
                d.error = Some("That doesn't look like an invite link (elmntl://...)".into());
            }
            return;
        };
        if self.online.is_some() {
            if let Some(d) = self.join.as_mut() {
                d.error = Some("You're already in an online board: leave it first".into());
            }
            return;
        }
        if self.is_untitled_with_content() {
            self.ask_unsaved(AfterAsk::Join(invite.to_string()));
            return;
        }
        self.join = None;
        self.open_team_tab("Joining...");
        let mut on = Online::new(self.media.owner, Role::Guest, addr, code, String::new(), PathBuf::new(), self.waker());
        on.connect(&self.profile.name, None, self.waker());
        self.online = Some(on);
        self.set_status("Connecting...");
    }

    /// A new tab for a teammate's board (or the blank board, reused).
    fn open_team_tab(&mut self, name: &str) {
        if !self.is_blank() {
            self.new_tab();
        }
        self.reset_board();
        self.team = true;
        self.untitled = name.to_string();
        self.camera.center = DVec2::ZERO;
        self.camera.zoom = 1.0;
    }

    /// Open a team copy saved on this PC (works without the host). Offline until "Push".
    pub fn open_team_copy(&mut self, path: &Path) {
        if self.online.is_some() {
            if let Some(d) = self.join.as_mut() {
                d.error = Some("You're already in an online board: leave it first".into());
            }
            return;
        }
        let team: TeamFile = match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
            Ok(t) => t,
            Err(e) => {
                self.set_status(format!("Couldn't open the team copy: {e}"));
                return;
            }
        };
        if self.is_untitled_with_content() {
            self.set_status("Save or clear this board first");
            return;
        }
        self.join = None;
        self.open_team_tab(&team.board);
        let folder = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut on = Online::new(self.media.owner, Role::Guest, team.addr, team.code, team.board.clone(), folder, self.waker());
        for m in &team.media {
            let mid = self.placeholder_media(&mut on, &m.info);
            if let Some(f) = m.file.as_ref().filter(|f| f.is_file()) {
                self.attach_file(mid, f.clone());
            }
        }
        let base: Vec<Item> = team.base.iter().filter_map(|r| self.item_from_rec(&on, r)).collect();
        on.base_order = base.iter().map(|it| it.id).collect();
        on.base = base.into_iter().map(|it| (it.id, it)).collect();
        let items: Vec<Item> = team.items.iter().filter_map(|r| self.item_from_rec(&on, r)).collect();
        self.board.apply_remote(items, &HashSet::new(), None);
        self.saved_revision = self.board.revision;
        on.team_rev = self.board.revision;
        on.link = Link::Offline("Offline copy".into());
        on.changes = count_changes(&team.base, &team.items);
        self.online = Some(on);
        self.fit_view();
        self.set_status(format!("Opened your copy of \"{}\" (offline)", team.board));
    }

    /// Offline guest: reconnect and add our changes on top of the host's board.
    pub fn push_online(&mut self) {
        let wake = self.waker();
        let name = self.profile.name.clone();
        let Some(on) = self.online.as_mut().filter(|o| !o.is_host() && o.conn.is_none()) else { return };
        on.pushing = true;
        on.connect(&name, None, wake);
        self.set_status("Connecting to the host...");
    }

    /// Host: stop sharing. Guest: go offline (the team copy stays open).
    pub fn leave_online(&mut self) {
        let Some(mut on) = self.online.take() else { return };
        if on.is_host() {
            self.set_status(format!("Stopped sharing \"{}\"", on.board_name));
            return; // dropping the server disconnects everyone
        }
        on.auto = false;
        on.retry_at = None;
        on.conn = None;
        on.peers.clear();
        on.link = Link::Offline("Offline copy".into());
        if on.doc == self.media.owner {
            self.save_team(&mut on);
        }
        self.online = Some(on);
        self.set_status("Disconnected: your changes stay in your copy until you push them");
    }

    /// The board `doc` is being closed or emptied: end its online session (a guest's team
    /// copy is saved first, if it's the showing board).
    pub(super) fn end_session_for(&mut self, doc: u64) {
        if self.online.as_ref().is_none_or(|o| o.doc != doc) {
            return;
        }
        let mut on = self.online.take().expect("checked");
        if !on.is_host() && doc == self.media.owner {
            self.save_team(&mut on);
        } else if !on.is_host() {
            self.with_parked(doc, |app| app.save_team(&mut on));
        }
        self.team = self.team && doc != self.media.owner;
    }

    /// Before switching away / quitting: write the showing team copy to disk.
    pub(super) fn flush_team(&mut self) {
        let Some(mut on) = self.online.take() else { return };
        if !on.is_host() && on.doc == self.media.owner && on.welcomed_or_offline() {
            self.save_team(&mut on);
        }
        self.online = Some(on);
    }

    // -----------------------------------------------------------------------
    // Every frame
    // -----------------------------------------------------------------------

    pub(super) fn pump_online(&mut self) {
        self.online_test_hooks();
        let Some(mut on) = self.online.take() else { return };
        if on.doc != self.media.owner {
            if self.slot_of(on.doc).is_none() {
                return; // its board is gone
            }
            self.online = Some(on); // parked: messages wait until it's showing again
            return;
        }
        self.sync_tick(&mut on);
        self.online = Some(on);
    }

    /// For checks without clicking (two apps on one PC):
    /// ELMNTL_HOST=<file>: share the board on start and write the invite link to <file>;
    /// ELMNTL_JOIN=<invite or file>: join on start (waits for the file to appear).
    fn online_test_hooks(&mut self) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static DONE: AtomicBool = AtomicBool::new(false);
        if DONE.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(out) = std::env::var("ELMNTL_HOST") {
            DONE.store(true, Ordering::Relaxed);
            self.host_online();
            if let Some(on) = &self.online {
                let _ = std::fs::write(out, on.invites()[0].1.as_bytes());
            }
        } else if let Ok(j) = std::env::var("ELMNTL_JOIN") {
            let invite = if j.starts_with("elmntl://") { Some(j) } else { std::fs::read_to_string(&j).ok() };
            match invite {
                Some(i) => {
                    DONE.store(true, Ordering::Relaxed);
                    self.join_online(i.trim());
                }
                None => self.animating = true, // keep looking for the file
            }
        } else {
            DONE.store(true, Ordering::Relaxed);
        }
    }

    fn sync_tick(&mut self, on: &mut Online) {
        if let Some(rx) = &on.public_rx
            && let Ok((ip, reachable)) = rx.try_recv()
        {
            on.public_rx = None;
            self.finish_invite(on, ip, reachable);
        }
        // Dropped by itself: connect again when it's time (guests add what they did
        // meanwhile on top of the host's board, like Push).
        if on.auto && on.conn.is_none() && on.retry_at.is_some_and(|t| Instant::now() >= t) {
            on.retry_at = None;
            let token = match &on.role {
                Role::Host { server, .. } => Some(server.token.clone()),
                Role::Guest => None,
            };
            on.pushing = token.is_none();
            on.connect(&self.profile.name.clone(), token, self.waker());
        }
        while let Ok((mid, h)) = on.hash_rx.try_recv() {
            on.hashing.remove(&mid);
            if let (Some(h), Some(m)) = (h, self.media.map.get_mut(&mid)) {
                m.hash = Some(h);
            }
        }
        if on.link == Link::Live && on.welcomed {
            self.send_changes(on);
        }
        let mut n = 0;
        while n < 2000 {
            let Some(ev) = on.conn.as_ref().and_then(|c| c.events.try_recv().ok()) else { break };
            n += 1;
            self.on_event(on, ev);
        }
        self.start_downloads(on);
        if on.link == Link::Live {
            self.send_cursor(on);
        }
        // Others' cursors glide to where they are.
        let dt = on.tick_at.elapsed().as_secs_f64().clamp(0.001, 0.1);
        on.tick_at = Instant::now();
        for p in on.peers.values_mut() {
            if let Some(c) = p.cursor {
                let d = c - p.shown;
                if d.length() * self.camera.zoom > 0.5 {
                    p.shown += d * (1.0 - (-dt * 18.0).exp());
                    self.animating = true;
                } else {
                    p.shown = c;
                }
            }
        }
        if !on.is_host() && on.welcomed_or_offline() {
            if self.board.revision != on.team_rev && on.team_at.elapsed() > TEAM_SAVE_EVERY {
                self.save_team(on);
            }
            if on.conn.is_none() && on.changes_at.elapsed() > Duration::from_millis(500) {
                on.changes_at = Instant::now();
                on.changes = self.offline_changes(on);
            }
        }
        if on.is_host() && on.welcomed && !on.host_ready && on.started.elapsed() > Duration::from_secs(20) {
            on.host_ready = true; // some media never got a key: let guests in anyway
            on.send(&Msg::HostReady);
        }
    }

    fn offline_changes(&self, on: &Online) -> usize {
        let ids: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).collect();
        self.board.items().iter().filter(|it| on.base.get(&it.id).is_none_or(|b| !same_item(b, it))).count()
            + on.base.keys().filter(|id| !ids.contains(id)).count()
    }

    /// Compare the board with what the host has, send what changed.
    fn send_changes(&mut self, on: &mut Online) {
        let mut upserts = Vec::new();
        let mut cur_order = Vec::with_capacity(self.board.len());
        let mut skipped = false;
        let items: Vec<Item> = self.board.items().to_vec();
        for it in &items {
            let Some(rec) = self.rec_from_item(on, it) else {
                skipped = true; // media not ready to share yet (hashing / still loading)
                continue;
            };
            cur_order.push(it.id);
            if on.base.get(&it.id).is_none_or(|b| !same_item(b, it)) {
                upserts.push(rec);
            }
        }
        let present: HashSet<ItemId> = cur_order.iter().copied().collect();
        let removes: Vec<u64> = on.base.keys().filter(|id| !present.contains(id)).copied().collect();
        let known: Vec<ItemId> = cur_order.iter().filter(|id| on.base.contains_key(id)).copied().collect();
        let was: Vec<ItemId> = on.base_order.iter().filter(|id| present.contains(id)).copied().collect();
        let order = (known != was).then(|| cur_order.clone());

        if upserts.is_empty() && removes.is_empty() && order.is_none() {
            if on.is_host() && !on.host_ready && !skipped {
                on.host_ready = true;
                on.send(&Msg::HostReady);
            }
            return;
        }
        if on.last_send.elapsed() < SEND_EVERY {
            self.animating = true; // send on a later frame
            return;
        }
        on.last_send = Instant::now();
        let seq = on.seq;
        on.seq += 1;
        for r in &upserts {
            on.pending.insert(r.id, seq);
        }
        for id in &removes {
            on.pending.insert(*id, seq);
        }
        if order.is_some() {
            on.pending_order = seq;
        }
        on.send(&Msg::Ops { seq, upserts, removes, order });
        on.base = items.into_iter().filter(|it| present.contains(&it.id)).map(|it| (it.id, it)).collect();
        on.base_order = cur_order;
    }

    fn send_cursor(&mut self, on: &mut Online) {
        let pos = self.cursor_in_window.then(|| {
            let w = self.camera.screen_to_world(self.cursor);
            [w.x, w.y]
        });
        if pos == on.cursor_sent {
            return;
        }
        if on.cursor_at.elapsed() < CURSOR_EVERY {
            self.animating = true;
            return;
        }
        on.cursor_at = Instant::now();
        on.cursor_sent = pos;
        on.send(&Msg::Cursor { pos });
    }

    fn on_event(&mut self, on: &mut Online, ev: Event) {
        match ev {
            Event::Msg(m) => self.on_msg(on, m),
            Event::Downloaded { key, path } => {
                on.in_flight.remove(&key);
                on.dl_done += 1;
                if let Some(&mid) = on.media_of.get(&key) {
                    self.attach_file(mid, path);
                }
            }
            Event::DownloadFailed { key, reason } => {
                on.in_flight.remove(&key);
                log::warn!("online: download of {key} failed: {reason}");
                self.set_status(format!("Couldn't get a file from the host: {reason}"));
            }
            Event::Refused(reason) => {
                on.auto = false;
                on.retry_at = None;
                self.on_event(on, Event::Closed(reason));
            }
            Event::Closed(reason) if on.auto => {
                // Lost by itself (host restarted, network hiccup, PC slept): try again soon.
                let was_live = on.welcomed;
                on.conn = None;
                on.peers.clear();
                on.in_flight.clear();
                on.want.clear();
                on.pushing = false;
                on.retries += 1;
                let delay = Duration::from_secs([2, 3, 5, 8, 13].get(on.retries as usize - 1).copied().unwrap_or(15));
                on.retry_at = Some(Instant::now() + delay);
                let wake = self.waker();
                std::thread::spawn(move || {
                    std::thread::sleep(delay);
                    wake();
                });
                if on.retries == 1 {
                    self.set_status(format!("{reason} - reconnecting..."));
                }
                log::info!("online: {reason}; reconnecting in {}s (try {})", delay.as_secs(), on.retries);
                on.link = Link::Offline(reason);
                if was_live && !on.is_host() {
                    self.save_team(on);
                }
            }
            Event::Closed(reason) => {
                on.conn = None;
                on.peers.clear();
                on.in_flight.clear();
                on.want.clear();
                on.pushing = false;
                if on.is_host() {
                    self.set_status(format!("Sharing stopped: {reason}"));
                    on.link = Link::Offline(reason);
                } else {
                    let what = if on.welcomed { "You're offline" } else { "Couldn't join" };
                    self.set_status(format!("{what}: {reason}"));
                    on.link = Link::Offline(reason);
                    if on.welcomed {
                        self.save_team(on);
                    } else if on.board_name.is_empty() && self.board.is_empty() {
                        self.untitled = "Couldn't join".into();
                    }
                }
            }
        }
    }

    fn on_msg(&mut self, on: &mut Online, m: Msg) {
        match m {
            Msg::Welcome { peer: _, board, peers, items, media } => self.on_welcome(on, board, peers, items, media),
            Msg::Remote { from: _, upserts, removes, order } => {
                let mine = |id: &u64| on.pending.get(id).is_some_and(|s| *s > on.acked);
                let ups: Vec<Item> =
                    upserts.iter().filter(|r| !mine(&r.id)).filter_map(|r| self.item_from_rec(on, r)).collect();
                let rem: HashSet<ItemId> = removes.iter().filter(|id| !mine(id)).copied().collect();
                let order = order.filter(|_| on.pending_order <= on.acked);
                if ups.is_empty() && rem.is_empty() && order.is_none() {
                    return;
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
            Msg::Ack { seq } => {
                on.acked = on.acked.max(seq);
                if on.pending.len() > 4096 {
                    let acked = on.acked;
                    on.pending.retain(|_, s| *s > acked);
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
                let Some(&mid) = on.media_of.get(&key) else { return };
                match path {
                    Some(p) => self.attach_file(mid, p), // the host's own app: stored file
                    None if self.media.get(mid).is_some_and(|m| matches!(m.origin, Origin::Pending)) => {
                        if !on.want.contains(&key) && !on.in_flight.contains(&key) {
                            on.want.push(key);
                            on.dl_total += 1;
                        }
                    }
                    None => {}
                }
            }
            Msg::PeerJoined { peer } => {
                self.set_status(format!("{} joined", peer.name));
                on.peers.insert(peer.id, new_peer(peer.id, peer.name));
            }
            Msg::PeerLeft { peer } => {
                if let Some(p) = on.peers.remove(&peer) {
                    self.set_status(format!("{} left", p.name));
                }
            }
            Msg::PeerCursor { peer, pos } => {
                if let Some(p) = on.peers.get_mut(&peer) {
                    let pos = pos.map(|[x, y]| DVec2::new(x, y));
                    if p.cursor.is_none()
                        && let Some(c) = pos
                    {
                        p.shown = c; // appears where it is, no glide in from elsewhere
                    }
                    p.cursor = pos;
                    self.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn on_welcome(&mut self, on: &mut Online, board: String, peers: Vec<proto::PeerInfo>, items: Vec<ItemRec>, media: Vec<MediaInfo>) {
        on.link = Link::Live;
        on.welcomed = true;
        on.auto = true;
        let back = std::mem::take(&mut on.retries) > 0;
        on.retry_at = None;
        if back {
            log::info!("online: reconnected");
        }
        on.peers = peers.into_iter().map(|p| (p.id, new_peer(p.id, p.name))).collect();
        on.seq = 1;
        on.acked = 0;
        on.pending.clear();
        on.pending_order = 0;
        on.announced = media.iter().map(|m| m.key.clone()).collect();
        if on.is_host() {
            // The server starts empty: our first diff sends the whole board.
            on.base.clear();
            on.base_order.clear();
            if back {
                self.set_status("Sharing again");
            }
            return;
        }
        let fresh = on.board_name.is_empty();
        if fresh {
            on.board_name = board.clone();
            on.folder = crate::online::team_root().join(crate::online::safe_name(&board));
            self.untitled = board.clone();
        }
        // Our offline edits (vs the host's board as we last had it) go on top of it.
        let (mine, gone): (Vec<Item>, HashSet<ItemId>) = if on.pushing {
            let ids: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).collect();
            (
                self.board.items().iter().filter(|it| on.base.get(&it.id).is_none_or(|b| !same_item(b, it))).cloned().collect(),
                on.base.keys().filter(|id| !ids.contains(id)).copied().collect(),
            )
        } else {
            (Vec::new(), HashSet::new())
        };
        for m in &media {
            self.placeholder_media(on, m);
        }
        let main: Vec<Item> = items.iter().filter_map(|r| self.item_from_rec(on, r)).collect();
        let main_ids: HashSet<ItemId> = main.iter().map(|it| it.id).collect();
        let stale: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).filter(|id| !main_ids.contains(id)).collect();
        let order: Vec<ItemId> = main.iter().map(|it| it.id).collect();
        on.base_order = order.clone();
        on.base = main.iter().map(|it| (it.id, it.clone())).collect();
        self.board.apply_remote(main, &stale, Some(&order));
        let pushed = mine.len() + gone.len();
        if pushed > 0 {
            self.board.apply_remote(mine, &gone, None); // sent by the next send_changes
        }
        let ids: HashSet<ItemId> = self.board.items().iter().map(|it| it.id).collect();
        self.selection.retain(|id| ids.contains(id));
        if fresh {
            self.saved_revision = self.board.revision;
            self.fit_view();
            self.set_status(format!("Joined \"{board}\""));
            self.save_prompt = Some(board.clone());
        } else if back {
            self.set_status(if pushed > 0 { format!("Back online - sent {pushed} change(s) made meanwhile") } else { "Back online".to_string() });
        } else if on.pushing {
            self.set_status(if pushed > 0 { format!("Pushed {pushed} change(s) to \"{board}\"") } else { format!("Up to date with \"{board}\"") });
        }
        on.pushing = false;
        on.changes = 0;
        self.save_team(on);
    }

    // -----------------------------------------------------------------------
    // Media
    // -----------------------------------------------------------------------

    /// A media we know of from the host: make (or find) its local entry. Uses a file in the
    /// team folder if it's already there; otherwise it's downloaded when the host has it.
    fn placeholder_media(&mut self, on: &mut Online, info: &MediaInfo) -> MediaId {
        if let Some(&mid) = on.media_of.get(&info.key) {
            return mid;
        }
        let kind = if info.kind == "video" { MediaKind::Video } else { MediaKind::Image };
        let mid = self.media.create(info.name.clone(), kind, Origin::Pending, info.ext.clone());
        if let Some(m) = self.media.map.get_mut(&mid) {
            m.hash = project::parse_hash(&info.key);
        }
        on.media_of.insert(info.key.clone(), mid);
        on.key_of.insert(mid, info.key.clone());
        on.infos.insert(info.key.clone(), info.clone());
        if !on.is_host() && !on.folder.as_os_str().is_empty() {
            let existing = on.folder.join(crate::online::safe_name(&info.name));
            if info.size > 0 && std::fs::metadata(&existing).is_ok_and(|m| m.len() == info.size) {
                self.attach_file(mid, existing);
                return mid;
            }
        }
        if info.ready && !on.is_host() && on.conn.is_some() {
            on.want.push(info.key.clone());
            on.dl_total += 1;
        }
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
            let _ = std::fs::create_dir_all(&on.folder);
            let dest = crate::online::unique_path(&on.folder, &info.name);
            conn.download(&key, dest);
            on.in_flight.insert(key);
        }
    }

    /// The media key for one of our media, announcing it to the host (and sending its bytes)
    /// the first time. None while it can't be shared yet (still hashing / loading).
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
        if let Some(&other) = on.media_of.get(&key)
            && other != mid
        {
            // Same file under two local ids: share it once.
            on.key_of.insert(mid, key.clone());
            return on.announced.contains(&key).then_some(key);
        }
        on.key_of.insert(mid, key.clone());
        on.media_of.insert(key.clone(), mid);
        if on.conn.is_none() {
            return Some(key); // offline: announced when we push
        }
        let (size, local, upload) = match &m.origin {
            Origin::File(p) => {
                let len = std::fs::metadata(p).map(|md| md.len()).ok()?;
                (len, Some(LocalSrc { path: p.clone(), offset: 0, len }), UploadSrc::File { path: p.clone(), offset: 0, len })
            }
            Origin::Elmb { path, offset, len } => (
                *len,
                Some(LocalSrc { path: path.clone(), offset: *offset, len: *len }),
                UploadSrc::File { path: path.clone(), offset: *offset, len: *len },
            ),
            Origin::Memory(b) => (b.len() as u64, None, UploadSrc::Bytes(b.clone())),
            Origin::Pending => return None,
        };
        let info = MediaInfo { key: key.clone(), name: m.name.clone(), kind: m.kind.as_str().into(), ext: m.ext.clone(), size, ready: false };
        let host = on.is_host();
        let local = if host { local } else { None };
        let send_bytes = local.is_none();
        on.send(&Msg::AddMedia { media: info, local });
        if send_bytes && let Some(c) = &on.conn {
            c.upload(key.clone(), upload);
        }
        on.announced.insert(key.clone());
        Some(key)
    }

    fn rec_from_item(&mut self, on: &mut Online, it: &Item) -> Option<ItemRec> {
        let mut rec = ItemRec { id: it.id, media: None, x: it.pos.x, y: it.pos.y, w: it.size.x, h: it.size.y, color: None, note: None };
        if let Some(n) = &it.note {
            rec.note = Some(proto::NoteRec { text: n.text.clone(), size: n.size, color: n.color });
        } else if it.media == SOLID_MEDIA {
            rec.color = Some(it.color);
        } else {
            rec.media = Some(self.media_key(on, it.media)?);
        }
        Some(rec)
    }

    fn item_from_rec(&self, on: &Online, r: &ItemRec) -> Option<Item> {
        let (media, note, color) = if let Some(n) = &r.note {
            (NOTE_MEDIA, Some(Arc::new(Note { text: n.text.clone(), size: n.size, color: n.color })), [1.0; 3])
        } else if let Some(k) = &r.media {
            (*on.media_of.get(k)?, None, [1.0; 3])
        } else {
            (SOLID_MEDIA, None, r.color.unwrap_or([0.5; 3]))
        };
        Some(Item { id: r.id, media, pos: DVec2::new(r.x, r.y), size: DVec2::new(r.w, r.h), color, note })
    }

    // -----------------------------------------------------------------------
    // Team copy on disk
    // -----------------------------------------------------------------------

    fn save_team(&mut self, on: &mut Online) {
        if on.is_host() || on.folder.as_os_str().is_empty() || on.board_name.is_empty() {
            return;
        }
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
            if it.note.is_some() || it.media == SOLID_MEDIA {
                return app.rec_from_item(on, it);
            }
            let key = on.key_of.get(&it.media).cloned().or_else(|| app.media.get(it.media)?.hash.map(|h| hex(&h)));
            let key = key?;
            on.key_of.insert(it.media, key.clone());
            on.media_of.entry(key.clone()).or_insert(it.media);
            let mut r = app.rec_from_item_no_media(it);
            r.media = Some(key);
            Some(r)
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
        let team = TeamFile {
            version: 1,
            board: on.board_name.clone(),
            addr: on.addr.clone(),
            code: on.code.clone(),
            base,
            items: cur,
            media,
        };
        let path = on.folder.join("team.json");
        let tmp = on.folder.join("team.json.tmp");
        let ok = serde_json::to_vec(&team).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok() && std::fs::rename(&tmp, &path).is_ok());
        if !ok {
            log::warn!("online: couldn't write {}", path.display());
        }
        on.team_rev = self.board.revision;
        on.team_at = Instant::now();
        self.saved_revision = self.board.revision;
    }

    fn rec_from_item_no_media(&self, it: &Item) -> ItemRec {
        ItemRec { id: it.id, media: None, x: it.pos.x, y: it.pos.y, w: it.size.x, h: it.size.y, color: None, note: None }
    }

    /// Guest: "Save local copy" (a normal .elmb, nothing goes to the host).
    pub fn save_local_copy(&mut self) {
        self.save_as();
    }

    pub fn copy_invite(&mut self, link: String) {
        let ok = arboard::Clipboard::new().and_then(|mut c| c.set_text(link.clone())).is_ok();
        self.set_status(if ok { format!("Invite link copied: {link}") } else { link });
    }

    pub fn open_join_dialog(&mut self, invite: String) {
        self.file_menu_open = false;
        self.join = Some(JoinDialog { invite, name: self.profile.name.clone(), error: None, copies: team_copies() });
    }

    /// Join dialog: remember a changed name.
    pub fn set_profile_name(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && name != self.profile.name {
            self.profile.name = name.chars().take(40).collect();
            self.profile.save();
        }
    }
}

impl Online {
    fn welcomed_or_offline(&self) -> bool {
        self.welcomed || (self.conn.is_none() && !self.board_name.is_empty())
    }
}

fn new_peer(id: u32, name: String) -> Peer {
    Peer { name, color: PEER_COLORS[(id as usize) % PEER_COLORS.len()], cursor: None, shown: DVec2::ZERO }
}

/// Our public address, and whether `port` is reachable on it from the internet: ifconfig.co
/// tries to connect back to us (it only sees our address; nothing else is sent). If that
/// service is down, the address alone comes from api.ipify.org (reachable = unknown).
fn check_public(port: u16) -> (Option<String>, Option<bool>) {
    let curl = |url: &str, json: bool| -> Option<Vec<u8>> {
        let mut c = std::process::Command::new("curl.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        c.args(["-sS", "-f", "-m", "12", "-A", "elmntl-board-online"]);
        if json {
            c.args(["-H", "Accept: application/json"]);
        }
        let out = c.arg(url).output().ok()?;
        out.status.success().then_some(out.stdout)
    };
    if let Some(b) = curl(&format!("https://ifconfig.co/port/{port}"), true)
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b)
        && let Some(ip) = v["ip"].as_str()
    {
        return (Some(ip.to_string()), v["reachable"].as_bool());
    }
    let ip = curl("https://api.ipify.org", false)
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| s.parse::<std::net::IpAddr>().is_ok());
    (ip, None)
}

impl App {
    /// On quit: remember the board this PC was sharing, so it's shared again next launch
    /// (teammates' apps reconnect by themselves).
    pub(super) fn remember_sharing(&self) {
        let file = crate::ffmpeg::app_dir().join("sharing.json");
        let path = self.online.as_ref().filter(|o| o.is_host()).and_then(|o| {
            if o.doc == self.media.owner {
                self.current_file.clone()
            } else {
                self.tabs.iter().flatten().find(|d| d.id == o.doc).and_then(|d| d.current_file.clone())
            }
        });
        match path {
            Some(p) => {
                let _ = std::fs::write(&file, serde_json::json!({ "path": p }).to_string());
            }
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
    }

    /// On launch, after the tabs are back: share the board that was shared at quit.
    pub(super) fn resume_sharing(&mut self) {
        let file = crate::ffmpeg::app_dir().join("sharing.json");
        let Some(path) = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v["path"].as_str().map(PathBuf::from))
        else {
            return;
        };
        let _ = std::fs::remove_file(&file);
        if self.current_file.as_deref().is_some_and(|p| crate::recent::same(p, &path)) && self.online.is_none() {
            log::info!("online: sharing {} again (it was shared at quit)", path.display());
            self.host_online();
        }
    }
}
