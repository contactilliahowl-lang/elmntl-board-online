//! The board server: keeps the master copy of every shared board on disk (`store`), relays
//! each change to everyone else on that board, takes media in and streams them out.
//!
//! One thread owns all the state (`Core`) and handles events in order; each connection has
//! a reader thread (feeds the core) and a writer thread (`Outbox`). Slow work on files
//! (copying a board in, checking a finished upload) runs on its own threads.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{Receiver, Sender};

use super::proto::{self, BoardInfo, CHUNK, Frame, LocalSrc, MediaInfo, Msg, PeerInfo, RefuseKind};
use super::store::{self, BoardStore, Stored};
use super::{Outbox, outbox, spawn_writer};

/// No word from a connection for this long (heartbeats come every 4 s) = it's gone.
pub const SILENT: Duration = Duration::from_secs(20);
/// A changed board is written to disk this long after its first unsaved change.
const SAVE_AFTER: Duration = Duration::from_secs(1);
const BACKUP_EVERY: Duration = Duration::from_secs(3600);
const BACKUPS: usize = 48;
/// This many wrong codes in a row from one address, then one try per `LOCKED_FOR`.
const WRONG_CODES: u32 = 5;
const LOCKED_FOR: Duration = Duration::from_secs(30);
/// The file of an item that's deleted goes this long after it (until then undo brings it back;
/// later the app that still has the file sends it again). Illia: deleted = gone from the folder.
pub const KEEP_DELETED: Duration = Duration::from_secs(60);
/// One that's in use by a program, or still arriving, right then: tried again after this.
const DELETE_AGAIN: Duration = Duration::from_secs(30);
/// Files that were left over anyway (the server was restarted in between ...) go after this,
/// on boards nobody has open.
const KEEP_UNUSED: Duration = Duration::from_secs(10 * 60);
const TIDY_EVERY: Duration = Duration::from_secs(600);
/// Never fill the disk completely.
const KEEP_FREE: u64 = 1 << 30;
/// Maximum size of a single uploaded media file (10 GB).
const MAX_MEDIA_SIZE: u64 = 10 * (1u64 << 30);
/// Hard cap on concurrent connections (prevents OS thread / FD exhaustion).
const MAX_CONNECTIONS: usize = 128;
/// Hard cap on connections still in the unauthenticated handshake phase.
const MAX_GREETINGS: usize = 64;
/// Fixed worker pool sizes (prevents unbounded thread spawning via GetMedia / UploadDone spam).
const DOWNLOAD_WORKERS: usize = 8;
const CHECK_WORKERS: usize = 4;
/// Per-board item cap & per-note text cap (prevents board.json / backup OOM abuse).
const MAX_BOARD_ITEMS: usize = 50_000;
const MAX_NOTE_BYTES: usize = 64 * 1024;
const MAX_STROKE_COORDS: usize = 100_000;
/// Boards with their own invite code (one each).
const MAX_INVITES: usize = 1000;
/// Members a studio remembers, and removed keys it keeps saying no to.
const MAX_MEMBERS: usize = 500;
const MAX_REMOVED: usize = 1000;
const REMOVED: &str = "You were removed from this studio.";

pub struct Options {
    /// The folder with one folder per board.
    pub root: PathBuf,
    pub code: String,
    pub port: u16,
    /// Proves a program runs on this PC as this user (it may point at local files).
    pub token: String,
    /// Usually `KEEP_DELETED`.
    pub keep_deleted: Duration,
    /// Called when `Status` changed.
    pub changed: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoardStatus {
    pub id: String,
    pub name: String,
    pub shared: bool,
    pub archived: bool,
    /// Space on the disk, files of deleted items included.
    pub bytes: u64,
    /// How much of it "Quick clean" frees.
    pub unused: u64,
    pub files: usize,
    /// Files still being copied or uploaded.
    pub arriving: usize,
    pub people: Vec<String>,
    /// Its folder on this PC (the folder button in the server window).
    pub dir: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub boards: Vec<BoardStatus>,
    /// Who's in the studio: members (their apps have a key), and who's connected without one.
    pub members: Vec<MemberStatus>,
    /// Boards open right now, counted once per person and board.
    pub open: usize,
    pub error: Option<String>,
    /// Why the last "Delete" or "Quick clean" didn't work.
    pub problem: Option<String>,
}

pub struct Server {
    #[allow(dead_code)] // (tests start on any free port)
    pub port: u16,
    status: Arc<Mutex<Status>>,
    code: Arc<Mutex<String>>,
    tx: Sender<Ev>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Server {
    /// Everything is saved and the port is free again when this returns.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Server {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Stop sharing a board (everyone on it is told), or share it again.
    pub fn set_shared(&self, id: &str, shared: bool) {
        let _ = self.tx.send(Ev::SetShared(id.to_string(), shared));
    }

    /// Put a board away (it's not shared then), or get it back.
    pub fn set_archived(&self, id: &str, archived: bool) {
        let _ = self.tx.send(Ev::SetArchived(id.to_string(), archived));
    }

    /// Remove the files of deleted items, also while people have the board open.
    pub fn clean(&self, id: &str) {
        let _ = self.tx.send(Ev::Clean(id.to_string()));
    }

    /// Delete a board and its files from the disk.
    pub fn delete(&self, id: &str) {
        let _ = self.tx.send(Ev::Delete(id.to_string()));
    }

    /// Send someone away for good (`MemberStatus::id`). A member's key stops working.
    pub fn remove_member(&self, id: &str) {
        let _ = self.tx.send(Ev::Remove(id.to_string()));
    }

    /// Reset link: from now on only the new code works; everyone without their own key is disconnected.
    pub fn set_code(&self, code: String) {
        *self.code.lock().unwrap() = code;
        let _ = self.tx.send(Ev::CodeReset);
    }
}

/// Start the server. The port is used as given, never another one (0 = any, for tests).
pub fn start(o: Options) -> io::Result<Server> {
    let listener = TcpListener::bind((super::listen_on(), o.port))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    std::fs::create_dir_all(&o.root)?;
    let stop = Arc::new(AtomicBool::new(false));
    let code = Arc::new(Mutex::new(o.code));
    let invites = Arc::new(Mutex::new(load_invites(&o.root)));
    let saved = load_members(&o.root);
    let gate_members = Arc::new(Mutex::new(saved.members.iter().map(|m| (m.key.clone(), m.psk)).collect::<Vec<_>>()));
    let status = Arc::new(Mutex::new(Status::default()));
    // Bounded: a fast uploader waits for the disk instead of filling the memory.
    let (tx, rx) = crossbeam_channel::bounded::<Ev>(256);
    {
        let code = code.clone();
        super::net::serve_lan(port, Arc::new(move || code.lock().unwrap().clone()), stop.clone());
    }

    let (copy_tx, copy_rx) = crossbeam_channel::unbounded::<CopyJob>();
    {
        let (tx, stop) = (tx.clone(), stop.clone());
        std::thread::Builder::new().name("server-copy".into()).spawn(move || {
            for j in copy_rx {
                let result = copy_in(&j.src, &j.part, &j.key, &stop).map_err(|e| e.to_string());
                if stop.load(Ordering::Relaxed) || tx.send(Ev::Arrived { board: j.board, key: j.key, from: None, result }).is_err() {
                    return;
                }
            }
        })?;
    }
    let (dl_tx, dl_rx) = crossbeam_channel::bounded::<DownloadJob>(128);
    for i in 0..DOWNLOAD_WORKERS {
        let rx = dl_rx.clone();
        std::thread::Builder::new().name(format!("server-dl-{i}")).spawn(move || {
            for j in rx {
                send_file(&j.bulk, &j.key, &j.path, j.from);
            }
        })?;
    }
    let (check_tx, check_rx) = crossbeam_channel::bounded::<CheckJob>(64);
    for i in 0..CHECK_WORKERS {
        let (rx, tx) = (check_rx.clone(), tx.clone());
        std::thread::Builder::new().name(format!("server-check-{i}")).spawn(move || {
            for j in rx {
                let check = || -> io::Result<()> {
                    j.file.sync_all()?;
                    drop(j.file);
                    if !super::check_hash(&j.part, &j.key)? {
                        let _ = std::fs::remove_file(&j.part);
                        return Err(io::Error::other("the file changed while it was being sent"));
                    }
                    Ok(())
                };
                let result = check().map_err(|e| e.to_string());
                if tx.send(Ev::Arrived { board: j.board, key: j.key, from: Some(j.from), result }).is_err() {
                    return;
                }
            }
        })?;
    }
    let mut core = Core {
        root: o.root.clone(),
        rooms: store::load_all(&o.root).into_iter().map(|b| (b.id.clone(), Room::new(b))).collect(),
        lobby: BTreeMap::new(),
        place: HashMap::new(),
        next_peer: 1,
        copy: copy_tx,
        downloads: dl_tx,
        checks: check_tx,
        status: status.clone(),
        changed: o.changed,
        boards_sent: Vec::new(),
        invites: invites.clone(),
        members: saved.members,
        removed: saved.removed,
        gate_members: gate_members.clone(),
        code: code.clone(),
        error: None,
        problem: None,
        keep_deleted: o.keep_deleted,
    };
    {
        let root = o.root.clone();
        std::thread::spawn(move || store::remove_deleted(&root));
    }
    core.resume_copies();
    core.publish();
    let mut threads = Vec::new();
    {
        let stop = stop.clone();
        threads.push(std::thread::Builder::new().name("server-core".into()).spawn(move || core.run(rx, stop))?);
    }
    {
        let (stop, tx) = (stop.clone(), tx.clone());
        let gate = Arc::new(Gate {
            code: code.clone(),
            invites,
            members: gate_members,
            token: o.token,
            wrong: Mutex::default(),
            greeting: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
        });
        threads.push(std::thread::Builder::new().name("server-accept".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // Enforce connection and handshake caps BEFORE spawning OS threads.
                        if gate.active.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                            gate.active.fetch_sub(1, Ordering::Relaxed);
                            drop(stream);
                            continue;
                        }
                        if gate.greeting.fetch_add(1, Ordering::Relaxed) >= MAX_GREETINGS {
                            gate.greeting.fetch_sub(1, Ordering::Relaxed);
                            gate.active.fetch_sub(1, Ordering::Relaxed);
                            drop(stream);
                            continue;
                        }
                        let (tx, gate) = (tx.clone(), gate.clone());
                        if std::thread::Builder::new().name("server-peer".into()).spawn(move || handle(stream, tx, gate)).is_err() {
                            // (If spawn itself failed, nothing else owns the increments.)
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => {
                        log::warn!("server: accept failed: {e}");
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        })?);
    }
    log::info!("server: on port {port}, boards in {}", o.root.display());
    Ok(Server { port, status, code, tx, stop, threads })
}

/// Checks who may come in.
struct Gate {
    code: Arc<Mutex<String>>,
    /// Codes that open just one board (`Msg::MakeInvite`); the core thread changes them.
    invites: Arc<Mutex<Vec<Invite>>>,
    /// Members' keys (and what they make in the handshake); the core thread changes them.
    members: Arc<Mutex<Vec<(String, [u8; 32])>>>,
    token: String,
    /// Wrong codes per address: how many in a row, and when the last one was.
    wrong: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    /// Connections that haven't finished the handshake yet.
    greeting: AtomicUsize,
    /// Total active connections.
    active: AtomicUsize,
}

impl Gate {
    fn is_locked(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() {
            return false;
        }
        let wrong = self.wrong.lock().unwrap();
        wrong.get(&ip).is_some_and(|(n, last)| *n >= WRONG_CODES && last.elapsed() < LOCKED_FOR)
    }

    fn record_guess(&self, ip: IpAddr, ok: bool) {
        let mut wrong = self.wrong.lock().unwrap();
        if ok {
            wrong.remove(&ip);
            return;
        }
        if wrong.len() > 10_000 {
            wrong.retain(|_, (_, t)| t.elapsed() < LOCKED_FOR);
        }
        let e = wrong.entry(ip).or_insert((0, Instant::now()));
        *e = (e.0 + 1, Instant::now());
    }

    /// `cur`: the code they came in with (the studio's, or a board's own).
    fn check(&self, version: u32, code: &str, ip: IpAddr, cur: &str) -> Result<(), (RefuseKind, String)> {
        if version < proto::VERSION {
            return Err((RefuseKind::AppOld, "This studio uses a newer version: update ELMNTL Board Online on this PC.".into()));
        }
        if version > proto::VERSION {
            return Err((RefuseKind::HostOld, "The host's ELMNTL Board Server is older than this app: it has to be updated there.".into()));
        }
        if self.is_locked(ip) {
            return Err((RefuseKind::Busy, "Too many wrong codes from this network: trying again in a moment.".into()));
        }
        if super::crypto::ct_eq(code.to_ascii_uppercase().as_bytes(), cur.to_ascii_uppercase().as_bytes()) {
            self.record_guess(ip, true);
            return Ok(());
        }
        self.record_guess(ip, false);
        Err((RefuseKind::Code, "This studio link doesn't work any more: ask the host for the current one.".into()))
    }
}

/// RAII counter decrement so active / greeting slots are always freed on any exit path.
struct CountGuard<'a>(&'a AtomicUsize);
impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A board's own code: whoever comes in with it sees and opens only that board.
#[derive(Clone)]
struct Invite {
    board: String,
    code: String,
    psk: [u8; 32],
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedInvite {
    board: String,
    code: String,
}

fn invites_file(root: &Path) -> PathBuf {
    root.join("invites.json")
}

fn load_invites(root: &Path) -> Vec<Invite> {
    let saved: Vec<SavedInvite> = std::fs::read(invites_file(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let fine = |s: &SavedInvite| (8..=32).contains(&s.code.len()) && s.code.chars().all(|c| c.is_ascii_alphanumeric()) && !s.board.is_empty();
    saved.into_iter().filter(fine).take(MAX_INVITES).map(|s| Invite { psk: super::crypto::stretch_code(&s.code), board: s.board, code: s.code }).collect()
}

/// Someone whose app has its own key for the studio (`Hello::member`).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Member {
    key: String,
    name: String,
    /// Seconds since 1970: the first and the last time here.
    first: u64,
    last: u64,
    #[serde(skip)]
    psk: [u8; 32],
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct SavedMembers {
    members: Vec<Member>,
    #[serde(default)]
    removed: Vec<String>,
}

/// One line of the server window's list.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberStatus {
    /// For `Server::remove_member`.
    pub id: String,
    pub name: String,
    pub kind: MemberKind,
    pub online: bool,
    /// Where they are now ("Moodboard", or "" in the list of boards).
    pub board: Option<String>,
    /// Seconds since 1970 (members only).
    pub last: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MemberKind {
    Member,
    /// The app on the server's own PC.
    ThisPc,
    /// Came with one board's invite link.
    Guest,
    /// An app from before members (0.8.15): no key, known only while connected.
    Older,
}

fn members_file(root: &Path) -> PathBuf {
    root.join("members.json")
}

fn load_members(root: &Path) -> SavedMembers {
    let mut s: SavedMembers = std::fs::read(members_file(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    s.members.retain(|m| proto::valid_member_key(&m.key));
    s.members.truncate(MAX_MEMBERS);
    for m in &mut s.members {
        m.name = clean_name(&m.name);
        m.psk = super::crypto::stretch_code(&m.key);
    }
    s.removed.retain(|k| proto::valid_member_key(k));
    s.removed.truncate(MAX_REMOVED);
    s
}

fn member_id(key: &str) -> String {
    blake3::hash(key.as_bytes()).to_hex()[..16].to_string()
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The boards someone sees in the lobby: a guest only theirs.
fn seen_by(all: &[BoardInfo], guest: Option<&str>) -> Vec<BoardInfo> {
    match guest {
        Some(board) => all.iter().filter(|b| b.id == board).cloned().collect(),
        None => all.to_vec(),
    }
}

enum Ev {
    /// `member`: their app's key, and what it makes in the handshake.
    Join { name: String, look: proto::Look, local: bool, feats: u32, open: Option<String>, guest: Option<String>, member: Option<(String, [u8; 32])>, out: Outbox, stream: TcpStream, reply: Sender<Option<u32>> },
    Msg(u32, Msg),
    Chunk(u32, String, u64, Vec<u8>),
    Left(u32),
    /// A file is complete in `.parts` and checked (or it failed). `from`: who uploaded it
    /// (None = copied on this PC).
    Arrived { board: String, key: String, from: Option<u32>, result: Result<(), String> },
    SetShared(String, bool),
    SetArchived(String, bool),
    Delete(String),
    Clean(String),
    CodeReset,
    Remove(String),
}

/// One connection: ELM4 encrypted handshake, check its Hello, join it, then pass everything to the core.
fn handle(mut stream: TcpStream, tx: Sender<Ev>, gate: Arc<Gate>) {
    let _active_guard = CountGuard(&gate.active);
    let greeting_guard = CountGuard(&gate.greeting);
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(ip) = stream.peer_addr().map(|a| a.ip()) else { return };

    let cur_code = gate.code.lock().unwrap().clone();
    let invites = gate.invites.lock().unwrap().clone();
    let members = gate.members.lock().unwrap().clone();
    let psks: Vec<[u8; 32]> = std::iter::once(super::crypto::stretch_code(&cur_code))
        .chain(invites.iter().map(|i| i.psk))
        .chain(members.iter().map(|m| m.1))
        .collect();
    let (mut cr, mut cw, which) = match super::crypto::server_handshake(
        &mut stream,
        &psks,
        || gate.is_locked(ip),
        |ok| gate.record_guess(ip, ok),
    ) {
        super::crypto::ServerAuth::Ok(cr, cw, which) => (cr, cw, which),
        super::crypto::ServerAuth::LegacyClient => {
            log::info!("server: {ip} refused (unencrypted legacy app)");
            return;
        }
        super::crypto::ServerAuth::Refused(kind) => {
            log::info!("server: {ip} refused during handshake ({kind:?})");
            return;
        }
        super::crypto::ServerAuth::Io(e) => {
            log::debug!("server: {ip} handshake failed: {e}");
            return;
        }
    };

    let hello = cr.read_frame_max(&mut stream, proto::MAX_HELLO);
    drop(greeting_guard);
    let Ok(Frame::Msg(Msg::Hello { version, code, name, local_token, open, feats, look, member: new_key })) = hello else { return };
    // Came in with a board's own code: a guest of that board. With a member's key: that member.
    let guest = which.checked_sub(1).and_then(|i| invites.get(i));
    let known = which.checked_sub(1 + invites.len()).and_then(|i| members.get(i));
    let came_with = guest.map(|g| g.code.as_str()).or(known.map(|m| m.0.as_str())).unwrap_or(cur_code.as_str());
    if let Err((kind, reason)) = gate.check(version, &code, ip, came_with) {
        log::info!("server: {ip} refused ({kind:?}, app protocol {version})");
        let _ = cw.write_msg(&mut stream, &Msg::Refused { reason, kind });
        return;
    }
    // (With the studio link and a key: a new member, or one coming back. Its stretch is done here, not on the core thread.)
    let member = match known {
        Some(m) => Some(m.clone()),
        None if guest.is_none() => new_key.filter(|k| proto::valid_member_key(k)).map(|k| {
            let psk = members.iter().find(|m| m.0 == k).map_or_else(|| super::crypto::stretch_code(&k), |m| m.1);
            (k, psk)
        }),
        None => None,
    };
    let guest = guest.map(|g| g.board.clone());
    let local = guest.is_none()
        && ip.is_loopback()
        && local_token.as_deref().is_some_and(|t| super::crypto::ct_eq(t.as_bytes(), gate.token.as_bytes()));
    let _ = stream.set_read_timeout(Some(SILENT));
    let _ = stream.set_write_timeout(None);
    let (Ok(w), Ok(keep)) = (stream.try_clone(), stream.try_clone()) else { return };
    let (out, out_rx) = outbox();
    spawn_writer(w, out_rx, cw);
    let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
    let (name, look) = (clean_name(&name), look.checked());
    if tx.send(Ev::Join { name, look, local, feats, open, guest, member, out, stream: keep, reply: reply_tx }).is_err() {
        return;
    }
    let Ok(Some(peer)) = reply_rx.recv() else { return };
    let mut r = io::BufReader::with_capacity(512 * 1024, stream);
    let why = loop {
        let ev = match cr.read_frame(&mut r) {
            Ok(Frame::Msg(m)) => Ev::Msg(peer, m),
            Ok(Frame::Chunk { key, offset, data }) => Ev::Chunk(peer, key, offset, data),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break "closed".to_string(),
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => break "silent for 20 s".to_string(),
            Err(e) => break e.to_string(),
        };
        if tx.send(ev).is_err() {
            return;
        }
    };
    log::info!("server: peer {peer} gone ({why})");
    let _ = tx.send(Ev::Left(peer));
}

fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(40).collect()
}

struct Peer {
    info: PeerInfo,
    out: Outbox,
    stream: TcpStream,
    local: bool,
    /// Came in with this board's own code: sees and opens only it.
    guest: Option<String>,
    /// Their app's key for the studio (`Member`).
    member: Option<String>,
    /// What their app can do (`proto::FEATS`).
    feats: u32,
    /// Last change they sent, and the last one we told them is on disk.
    seq: u64,
    saved: u64,
    /// Files they were told about (only ones the board uses, when they opened it).
    known: HashSet<String>,
}

struct Upload {
    from: u32,
    file: File,
    got: u64,
    /// Declared size from AddMedia (capped at MAX_MEDIA_SIZE); chunks beyond this are rejected.
    max_len: u64,
    /// Last `got` position at which free disk space was re-verified.
    checked_at: u64,
}

struct Room {
    store: BoardStore,
    peers: BTreeMap<u32, Peer>,
    /// Since when there are changes that aren't on disk.
    dirty: Option<Instant>,
    backup_due: bool,
    last_backup: SystemTime,
    uploads: HashMap<String, Upload>,
    /// Others who have a file that's being uploaded (they take over if the uploader leaves).
    offers: HashMap<String, Vec<u32>>,
    /// Files being copied or checked on another thread.
    working: HashSet<String>,
    /// Files whose last item was deleted, and when they go.
    deleted: HashMap<String, Instant>,
    /// When each person last put someone in timeout.
    timeouts_at: HashMap<u32, Instant>,
}

impl Room {
    fn new(store: BoardStore) -> Room {
        let last_backup = store.last_backup().unwrap_or_else(SystemTime::now);
        Room {
            store,
            peers: BTreeMap::new(),
            dirty: None,
            backup_due: false,
            last_backup,
            uploads: HashMap::new(),
            timeouts_at: HashMap::new(),
            offers: HashMap::new(),
            working: HashSet::new(),
            deleted: HashMap::new(),
        }
    }

    /// `by` puts `peer` in timeout: everyone who knows timeouts hears it (the one in timeout
    /// stops changing the board; the others see it on their picture). At most one a second
    /// from each person. Only the host can (the app on the server's own PC).
    fn timeout(&mut self, by: u32, peer: u32) {
        if by == peer || !self.peers.contains_key(&peer) || !self.peers.get(&by).is_some_and(|p| p.local) {
            return;
        }
        let now = Instant::now();
        if self.timeouts_at.get(&by).is_some_and(|t| now.duration_since(*t) < Duration::from_secs(1)) {
            return;
        }
        self.timeouts_at.retain(|id, _| self.peers.contains_key(id));
        self.timeouts_at.insert(by, now);
        log::info!("server: {by} put {peer} in timeout");
        let m = Msg::TimedOut { peer, by, secs: proto::TIMEOUT_SECS };
        for p in self.peers.values().filter(|p| p.feats & proto::FEAT_TIMEOUT != 0) {
            p.out.send(&m);
        }
    }

    fn send_others(&self, except: u32, m: &Msg) {
        let frame = proto::encode_msg(m);
        for p in self.peers.values().filter(|p| p.info.id != except) {
            if p.out.ctrl.try_send(frame.clone()).is_err() {
                let _ = p.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    /// Changes to the others. Apps that don't know pen strokes or comments don't get those.
    fn send_remote(&self, from: u32, upserts: Vec<proto::ItemRec>, removes: Vec<u64>, order: Option<Vec<u64>>) {
        let mut frames: HashMap<u32, Vec<u8>> = HashMap::new();
        for p in self.peers.values().filter(|p| p.info.id != from) {
            let known = p.feats & (proto::FEAT_DRAW | proto::FEAT_COMMENT);
            let frame = frames.entry(known).or_insert_with(|| {
                let upserts = for_app(&upserts, known);
                proto::encode_msg(&Msg::Remote { from, upserts, removes: removes.clone(), order: order.clone() })
            });
            if p.out.ctrl.try_send(frame.clone()).is_err() {
                let _ = p.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    /// Before others get these items: tell those who don't know their files yet (an undo can
    /// bring back a file that nobody used when they opened the board).
    fn introduce(&mut self, from: u32, items: &[proto::ItemRec]) {
        for key in items.iter().filter_map(|it| it.media.as_ref()) {
            let Some(media) = self.store.media(key).map(|m| m.info.clone()) else { continue };
            let new: Vec<u32> =
                self.peers.values_mut().filter_map(|p| (p.known.insert(key.clone()) && p.info.id != from).then_some(p.info.id)).collect();
            for id in new {
                if let Some(p) = self.peers.get(&id) {
                    p.out.send(&Msg::MediaAdded { media: media.clone() });
                }
                if media.ready {
                    self.send_ready(key, Some(id));
                }
            }
        }
    }

    fn send_all(&self, m: &Msg) {
        self.send_others(0, m);
    }

    fn touch(&mut self) {
        self.dirty.get_or_insert_with(Instant::now);
        self.backup_due = true;
    }

    fn people(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for p in self.peers.values() {
            if !v.contains(&p.info.name) {
                v.push(p.info.name.clone());
            }
        }
        v
    }

    fn save(&mut self) -> io::Result<()> {
        self.store.save()?;
        self.dirty = None;
        for p in self.peers.values_mut().filter(|p| p.saved < p.seq) {
            p.saved = p.seq;
            p.out.send(&Msg::Saved { seq: p.seq });
        }
        let now = SystemTime::now();
        if self.backup_due && now.duration_since(self.last_backup).is_ok_and(|d| d >= BACKUP_EVERY) {
            self.last_backup = now;
            self.backup_due = false;
            if let Err(e) = self.store.backup(now, BACKUPS) {
                log::warn!("server: no backup of \"{}\": {e}", self.store.name);
            }
        }
        Ok(())
    }

    /// A file is in its place: tell everyone (programs on this PC get its path).
    fn send_ready(&self, key: &str, only: Option<u32>) {
        let path = self.store.media_path(key);
        for p in self.peers.values().filter(|p| only.is_none_or(|id| id == p.info.id)) {
            p.out.send(&Msg::MediaReady { key: key.to_string(), path: path.clone().filter(|_| p.local) });
        }
    }

    /// For the files inspector of 0.6.5 to 0.6.8: everything the board keeps on this disk.
    fn send_files(&self, to: u32) {
        let Some(p) = self.peers.get(&to) else { return };
        p.out.send(&Msg::Files { files: self.store.media.iter().map(|m| m.info.clone()).collect(), clean: p.local });
    }

    /// A change of items: the files of those it deletes go in a while (`clean_deleted`).
    fn apply(&mut self, upserts: &mut [proto::ItemRec], removes: &[u64], order: Option<&[u64]>, feats: u32) {
        if feats & proto::FEAT_CROP == 0 {
            // An app that can't tell us about the crop of a photo: it's as it was.
            for u in upserts.iter_mut().filter(|u| u.media.is_some()) {
                u.crop = self.store.items.iter().find(|it| it.id == u.id).and_then(|it| it.crop);
            }
        }
        if feats & proto::FEAT_LINKS == 0 {
            // Nor about links on pictures: they stay.
            for u in upserts.iter_mut().filter(|u| u.media.is_some()) {
                u.links = self.store.items.iter().find(|it| it.id == u.id).and_then(|it| it.links.clone());
            }
        }
        if feats & proto::FEAT_DRAW == 0 {
            // Nor about pen strokes: a line stays a line.
            for u in upserts.iter_mut().filter(|u| u.media.is_none() && u.note.is_none()) {
                u.stroke = self.store.items.iter().find(|it| it.id == u.id).and_then(|it| it.stroke.clone());
            }
        }
        let mut files: Vec<String> = if removes.is_empty() {
            Vec::new()
        } else {
            self.store.items.iter().filter(|it| removes.contains(&it.id)).filter_map(|it| it.media.clone()).collect()
        };
        proto::apply_ops(&mut self.store.items, upserts, removes, order);
        if !files.is_empty() {
            let used = self.store.used();
            files.retain(|k| !used.contains(k));
            let now = Instant::now();
            self.deleted.extend(files.into_iter().map(|k| (k, now)));
        }
    }

    /// Files of items that were deleted `keep` ago go, unless an undo brought them back.
    fn clean_deleted(&mut self, keep: Duration) {
        let due: HashSet<String> = self.deleted.iter().filter(|(_, t)| t.elapsed() >= keep).map(|(k, _)| k.clone()).collect();
        if due.is_empty() {
            return;
        }
        self.clean(|k| due.contains(k));
        let used = self.store.used();
        for key in due {
            if used.contains(&key) || self.store.media(&key).is_none() {
                self.deleted.remove(&key);
            } else {
                self.deleted.insert(key, (Instant::now() + DELETE_AGAIN).checked_sub(keep).unwrap_or_else(Instant::now));
            }
        }
    }

    /// Remove files that no item uses (those `which` picks), not the ones that are on their way.
    /// Says how many went, their size, and how many are in use and stayed.
    fn clean(&mut self, which: impl Fn(&str) -> bool) -> (usize, u64, usize) {
        let (working, uploads) = (&self.working, &self.uploads);
        let (gone, bytes, busy) = self.store.clean(|k| which(k) && !working.contains(k) && !uploads.contains_key(k));
        let files = gone.len();
        if files > 0 {
            log::info!("server: \"{}\": {files} files of deleted items cleaned ({:.1} MB), {busy} in use", self.store.name, bytes as f64 / 1e6);
            self.touch();
            for key in &gone {
                self.offers.remove(key);
                self.deleted.remove(key);
            }
            let m = Msg::FilesGone { keys: gone.clone() };
            for p in self.peers.values_mut() {
                for key in &gone {
                    p.known.remove(key);
                }
                if p.feats & proto::FEAT_FILES != 0 {
                    p.out.send(&m);
                } else {
                    // An older app can't be told: it connects again by itself and gets the
                    // list as it is now.
                    let _ = p.stream.shutdown(std::net::Shutdown::Both);
                }
            }
        }
        (files, bytes, busy)
    }

    /// "Quick clean" in an app (0.6.5 to 0.6.8 had a files inspector). Only for the host: it's their disk, and it can't be undone.
    fn clean_for(&mut self, from: u32, key: Option<&str>) {
        if !self.peers.get(&from).is_some_and(|p| p.local) {
            return;
        }
        let (files, bytes, busy) = self.clean(|k| key.is_none_or(|one| one == k));
        if let Some(p) = self.peers.get(&from) {
            p.out.send(&Msg::Cleaned { files, bytes, busy });
        }
        self.send_files(from);
    }

    /// Let `from` upload this file, continuing what's already here.
    fn begin_upload(&mut self, key: &str, from: u32) -> io::Result<()> {
        let max_len = self.store.media(key).map_or(0, |m| m.info.size).min(MAX_MEDIA_SIZE);
        let part = self.store.part_path(key);
        if let Some(d) = part.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut file = File::options().create(true).append(true).open(&part)?;
        let got = file.seek(SeekFrom::End(0))?;
        self.uploads.insert(key.to_string(), Upload { from, file, got, max_len, checked_at: got });
        if let Some(p) = self.peers.get(&from) {
            p.out.send(&Msg::NeedMedia { key: key.to_string(), from: got });
        }
        Ok(())
    }

    /// Nobody is sending this file now: the next one who has it, or ask around.
    fn next_upload(&mut self, key: &str) {
        while let Some(id) = self.offers.get_mut(key).and_then(|v| v.pop()) {
            if self.peers.contains_key(&id) && self.begin_upload(key, id).is_ok() {
                return;
            }
        }
        self.offers.remove(key);
        self.send_all(&Msg::MediaLost { key: key.to_string() });
    }

    /// `key` can't come from these people (they shouldn't offer it again).
    fn fail(&self, key: &str, reason: &str, who: impl Fn(&Peer) -> bool) {
        for p in self.peers.values().filter(|p| who(p)) {
            p.out.send(&Msg::MediaFailed { key: key.to_string(), reason: reason.to_string() });
        }
    }
}

struct Core {
    root: PathBuf,
    rooms: BTreeMap<String, Room>,
    /// Apps that just want the list of boards.
    lobby: BTreeMap<u32, Peer>,
    /// Where each connection is (None = the lobby).
    place: HashMap<u32, Option<String>>,
    next_peer: u32,
    copy: Sender<CopyJob>,
    downloads: Sender<DownloadJob>,
    checks: Sender<CheckJob>,
    status: Arc<Mutex<Status>>,
    changed: Arc<dyn Fn() + Send + Sync>,
    boards_sent: Vec<BoardInfo>,
    /// The boards' own codes (shared with `Gate`).
    invites: Arc<Mutex<Vec<Invite>>>,
    members: Vec<Member>,
    /// Keys of removed members: they don't come in again.
    removed: Vec<String>,
    /// The members' keys for `Gate`.
    gate_members: Arc<Mutex<Vec<(String, [u8; 32])>>>,
    /// The studio link's code.
    code: Arc<Mutex<String>>,
    error: Option<String>,
    problem: Option<String>,
    keep_deleted: Duration,
}

impl Core {
    fn run(mut self, rx: Receiver<Ev>, stop: Arc<AtomicBool>) {
        let mut tick = Instant::now();
        let mut tidied: Option<Instant> = None;
        while !stop.load(Ordering::Relaxed) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ev) => self.handle(ev),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
            if tick.elapsed() >= Duration::from_millis(100) {
                tick = Instant::now();
                for r in self.rooms.values_mut() {
                    r.clean_deleted(self.keep_deleted);
                }
                self.save(SAVE_AFTER);
                self.publish();
                if tidied.is_none_or(|t| t.elapsed() >= TIDY_EVERY) {
                    tidied = Some(tick);
                    self.tidy();
                }
            }
        }
        self.save(Duration::ZERO);
        for p in self.rooms.values().flat_map(|r| r.peers.values()).chain(self.lobby.values()) {
            let _ = p.stream.shutdown(std::net::Shutdown::Both);
        }
        log::info!("server: stopped");
    }

    /// Remove files that no item has used for `KEEP_UNUSED`, on boards nobody has open now.
    fn tidy(&mut self) {
        for r in self.rooms.values_mut().filter(|r| r.peers.is_empty() && r.working.is_empty() && r.uploads.is_empty()) {
            let (changed, files, bytes) = r.store.tidy(SystemTime::now(), KEEP_UNUSED);
            if files > 0 {
                log::info!("server: \"{}\": removed {files} files of deleted items ({:.1} MB)", r.store.name, bytes as f64 / 1e6);
            }
            if changed {
                r.dirty.get_or_insert_with(Instant::now);
            }
        }
    }

    fn save(&mut self, older: Duration) {
        for r in self.rooms.values_mut() {
            if r.dirty.is_none_or(|t| t.elapsed() < older) {
                continue;
            }
            match r.save() {
                Ok(()) => self.error = None,
                Err(e) => {
                    let msg = format!("Can't save \"{}\": {e}", r.store.name);
                    if self.error.as_ref() != Some(&msg) {
                        log::warn!("server: {msg}");
                    }
                    self.error = Some(msg);
                    r.dirty = Some(Instant::now()); // again in a moment
                }
            }
        }
    }

    /// Bring the status (server window) and the lobby lists up to date.
    fn publish(&mut self) {
        let mut boards: Vec<BoardStatus> = self
            .rooms
            .values()
            .map(|r| (r, r.store.used()))
            .map(|(r, used)| BoardStatus {
                id: r.store.id.clone(),
                name: r.store.name.clone(),
                shared: r.store.shared,
                archived: r.store.archived,
                bytes: r.store.bytes(),
                unused: r.store.unused_bytes(),
                files: used.len(),
                arriving: r.store.media.iter().filter(|m| !m.info.ready && used.contains(&m.info.key)).count(),
                people: r.people(),
                dir: r.store.dir.clone(),
            })
            .collect();
        boards.sort_by_key(|b| b.name.to_lowercase());
        let members = self.member_list();
        let now = Status { open: boards.iter().map(|b| b.people.len()).sum(), boards, members, error: self.error.clone(), problem: self.problem.clone() };
        let infos = infos(&now);
        if infos != self.boards_sent {
            for p in self.lobby.values() {
                p.out.send(&Msg::Boards { boards: seen_by(&infos, p.guest.as_deref()) });
            }
            self.boards_sent = infos;
        }
        let mut st = self.status.lock().unwrap();
        if *st != now {
            *st = now;
            drop(st);
            (self.changed)();
        }
    }

    /// Copies that a restart interrupted go on.
    fn resume_copies(&mut self) {
        for (id, r) in &mut self.rooms {
            for m in r.store.media.iter().filter(|m| !m.info.ready) {
                if let Some(src) = &m.source {
                    let key = m.info.key.clone();
                    r.working.insert(key.clone());
                    let part = r.store.part_path(&key);
                    let _ = self.copy.send(CopyJob { board: id.clone(), key, src: src.clone(), part });
                }
            }
        }
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Join { name, look, local, feats, open, guest, member, out, stream, reply } => {
                let id = self.join((name, look), (local, guest, member), feats, open, out, stream);
                let _ = reply.send(id);
            }
            Ev::Left(id) => self.leave(id),
            Ev::Chunk(from, key, offset, data) => {
                let Some(r) = self.room_of(from) else { return };
                let dir = r.store.dir.clone();
                let Some(u) = r.uploads.get_mut(&key).filter(|u| u.from == from && u.got == offset) else { return };
                let next_got = u.got.saturating_add(data.len() as u64);
                // Reject writes exceeding the declared media size or server cap.
                if next_got > u.max_len || next_got > MAX_MEDIA_SIZE {
                    log::warn!("server: upload of \"{key}\" exceeded declared size ({} > {})", next_got, u.max_len);
                    r.uploads.remove(&key);
                    let _ = std::fs::remove_file(r.store.part_path(&key));
                    r.fail(&key, "The file is larger than declared", |p| p.info.id == from);
                    return;
                }
                // Periodically re-check free disk space every 16 MB during streaming uploads.
                if next_got.saturating_sub(u.checked_at) >= (16 << 20) {
                    u.checked_at = next_got;
                    if super::net::free_space(&dir).is_some_and(|f| f < KEEP_FREE) {
                        log::warn!("server: disk low while receiving \"{key}\"");
                        r.uploads.remove(&key);
                        r.fail(&key, "The server's disk is full", |p| p.info.id == from);
                        return;
                    }
                }
                match u.file.write_all(&data) {
                    Ok(()) => u.got = next_got,
                    Err(e) => {
                        log::warn!("server: can't write an upload for \"{}\": {e}", r.store.name);
                        r.uploads.remove(&key);
                        r.fail(&key, &format!("The server can't save it: {e}"), |p| p.info.id == from);
                    }
                }
            }
            Ev::Msg(from, m) => self.on_msg(from, m),
            Ev::Arrived { board, key, from, result } => self.arrived(&board, key, from, result),
            Ev::SetShared(id, shared) => {
                let Some(r) = self.rooms.get_mut(&id) else { return };
                r.store.shared = shared;
                r.store.archived &= !shared;
                r.touch();
                log::info!("server: \"{}\" is {}", r.store.name, if shared { "shared" } else { "not shared any more" });
                if !shared {
                    self.clear_room(&id);
                }
            }
            Ev::Clean(id) => {
                let Some(r) = self.rooms.get_mut(&id) else { return };
                let (_, _, busy) = r.clean(|_| true);
                let name = &r.store.name;
                self.problem = (busy > 0).then(|| {
                    let files = if busy == 1 { "1 file is".to_string() } else { format!("{busy} files are") };
                    format!("Couldn't clean all of \"{name}\": {files} in use right now. Try again in a moment")
                });
            }
            Ev::SetArchived(id, archived) => {
                let Some(r) = self.rooms.get_mut(&id) else { return };
                (r.store.archived, r.store.shared) = (archived, r.store.shared && !archived);
                r.touch();
                log::info!("server: \"{}\" is {}", r.store.name, if archived { "archived" } else { "back from the archive" });
                if archived {
                    self.clear_room(&id);
                }
            }
            Ev::Delete(id) => {
                self.delete(&id);
                self.set_invite(&id, None);
            }
            Ev::CodeReset => {
                // (Guests came with their board's own code, members come with their own key: that still works.
                // Members' apps learn the new link.)
                let code = self.code.lock().unwrap().clone();
                let ids: Vec<u32> = self.place.keys().copied().collect();
                for id in ids {
                    match self.peer(id) {
                        Some(p) if p.guest.is_some() => {}
                        Some(p) if p.member.is_some() => {
                            if p.feats & proto::FEAT_MEMBERS != 0 {
                                p.out.send(&Msg::Member { code: code.clone() });
                            }
                        }
                        _ => self.dismiss(id, RefuseKind::Code, "The host made a new studio link: ask for it."),
                    }
                }
            }
            Ev::Remove(id) => self.remove(&id),
        }
    }

    /// Everyone has to leave this board.
    fn clear_room(&mut self, board: &str) {
        let Some(r) = self.rooms.get(board) else { return };
        let reason = gone(&r.store.name);
        for id in r.peers.keys().copied().collect::<Vec<u32>>() {
            self.dismiss(id, RefuseKind::Gone, &reason);
        }
    }

    fn delete(&mut self, id: &str) {
        self.clear_room(id);
        let Some(mut r) = self.rooms.remove(id) else { return };
        r.uploads.clear(); // (closes their files)
        let name = r.store.name.clone();
        let result = if r.working.is_empty() {
            // A file may be open for a moment longer (someone was just downloading it).
            let mut tries = 0;
            loop {
                match r.store.delete() {
                    Err(_) if tries < 4 => std::thread::sleep(Duration::from_millis(150)),
                    other => break other.map_err(|e| format!("one of its files is in use ({e}). Close the board in the app and try again")),
                }
                tries += 1;
            }
        } else {
            Err("files are still being copied into it. Try again in a moment".to_string())
        };
        match result {
            Ok(_) => {
                log::info!("server: \"{name}\" was deleted ({:.1} MB)", r.store.bytes() as f64 / 1e6);
                self.problem = None;
                let root = self.root.clone();
                std::thread::spawn(move || store::remove_deleted(&root));
            }
            Err(e) => {
                let msg = format!("Couldn't delete \"{name}\": {e}");
                log::warn!("server: {msg}");
                self.problem = Some(msg);
                r.store.shared = false;
                r.touch();
                self.rooms.insert(id.to_string(), r);
            }
        }
    }

    fn room_of(&mut self, peer: u32) -> Option<&mut Room> {
        let id = self.place.get(&peer)?.as_ref()?;
        self.rooms.get_mut(id)
    }

    /// Say goodbye with a reason; the connection closes once that's been sent.
    fn dismiss(&mut self, id: u32, kind: RefuseKind, reason: &str) {
        let peers = match self.place.get(&id) {
            Some(Some(room)) => self.rooms.get(room).map(|r| &r.peers),
            Some(None) => Some(&self.lobby),
            None => None,
        };
        if let Some(p) = peers.and_then(|p| p.get(&id)) {
            p.out.send(&Msg::Refused { reason: reason.into(), kind });
        }
        self.leave(id);
    }

    #[allow(clippy::type_complexity)]
    fn join(
        &mut self,
        (name, look): (String, proto::Look),
        (local, guest, member): (bool, Option<String>, Option<(String, [u8; 32])>),
        feats: u32,
        open: Option<String>,
        out: Outbox,
        stream: TcpStream,
    ) -> Option<u32> {
        let member = match member {
            Some((key, _)) if self.removed.contains(&key) => {
                log::info!("server: a removed member ({name}) tried to come in");
                out.send(&Msg::Refused { reason: REMOVED.into(), kind: RefuseKind::Code });
                return None;
            }
            Some((key, psk)) => self.note_member(key, psk, &name),
            None => None,
        };
        if member.is_some() && feats & proto::FEAT_MEMBERS != 0 {
            out.send(&Msg::Member { code: self.code.lock().unwrap().clone() });
        }
        let id = self.next_peer;
        self.next_peer += 1;
        // A guest opens only their board.
        let open = match (open, &guest) {
            (Some(b), Some(g)) if b != *g => Some(String::new()), // (no such board: "gone")
            (open, _) => open,
        };
        let mut peer = Peer { info: PeerInfo { id, name, look }, out, stream, local, guest, member, feats, seq: 0, saved: 0, known: HashSet::new() };
        let here = if local { ", this PC" } else if peer.guest.is_some() { ", guest" } else { "" };
        let Some(board) = open else {
            self.publish();
            peer.out.send(&Msg::Boards { boards: seen_by(&self.boards_sent, peer.guest.as_deref()) });
            log::info!("server: {} is here (peer {id}{here})", peer.info.name);
            self.lobby.insert(id, peer);
            self.place.insert(id, None);
            return Some(id);
        };
        let name = self.rooms.get(&board).map_or("This board".to_string(), |r| r.store.name.clone());
        let Some(r) = self.rooms.get_mut(&board).filter(|r| r.store.shared) else {
            peer.out.send(&Msg::Refused { reason: gone(&name), kind: RefuseKind::Gone });
            return None; // dropping `peer` closes the connection after that
        };
        // Files of deleted items stay on the server for a while: nobody needs to get them.
        let used = r.store.used();
        peer.out.send(&Msg::Welcome {
            peer: id,
            board: name.clone(),
            peers: r.peers.values().map(|p| p.info.clone()).collect(),
            items: for_app(&r.store.items, feats),
            media: r.store.media.iter().filter(|m| used.contains(&m.info.key)).map(|m| m.info.clone()).collect(),
            feats: proto::FEATS,
        });
        r.send_others(id, &Msg::PeerJoined { peer: peer.info.clone() });
        log::info!("server: {} opened \"{name}\" (peer {id}{here})", peer.info.name);
        if local {
            r.peers.insert(id, peer);
            for m in r.store.media.iter().filter(|m| m.info.ready && used.contains(&m.info.key)) {
                r.send_ready(&m.info.key, Some(id));
            }
            if let Some(p) = r.peers.get_mut(&id) {
                p.known = used;
            }
        } else {
            peer.known = used;
            r.peers.insert(id, peer);
        }
        self.place.insert(id, Some(board));
        Some(id)
    }

    fn leave(&mut self, id: u32) {
        let Some(place) = self.place.remove(&id) else { return };
        let Some(r) = place.and_then(|b| self.rooms.get_mut(&b)) else {
            if let Some(key) = self.lobby.remove(&id).and_then(|p| p.member) {
                self.seen(&key);
            }
            return;
        };
        let mut key = None;
        if let Some(p) = r.peers.remove(&id) {
            log::info!("server: {} left \"{}\"", p.info.name, r.store.name);
            key = p.member;
        }
        r.send_all(&Msg::PeerLeft { peer: id });
        // What they were uploading stays in .parts; somebody else (or they, when they're
        // back) goes on from there.
        let cut: Vec<String> = r.uploads.iter().filter(|(_, u)| u.from == id).map(|(k, _)| k.clone()).collect();
        for key in cut {
            r.uploads.remove(&key);
            r.next_upload(&key);
        }
        if let Some(key) = key {
            self.seen(&key);
        }
    }

    /// A member came in (`key` from their app): remembered, with the name they have now.
    fn note_member(&mut self, key: String, psk: [u8; 32], name: &str) -> Option<String> {
        let now = now_secs();
        let full = self.members.len() >= MAX_MEMBERS;
        match self.members.iter_mut().find(|m| m.key == key) {
            Some(m) => (m.name, m.last) = (name.to_string(), now),
            None if !full => {
                log::info!("server: {name} is a member now");
                self.members.push(Member { key: key.clone(), name: name.to_string(), first: now, last: now, psk });
            }
            None => return None,
        }
        self.save_members();
        Some(key)
    }

    /// A member left: when that was.
    fn seen(&mut self, key: &str) {
        if let Some(m) = self.members.iter_mut().find(|m| m.key == key) {
            m.last = now_secs();
            self.save_members();
        }
    }

    fn save_members(&self) {
        *self.gate_members.lock().unwrap() = self.members.iter().map(|m| (m.key.clone(), m.psk)).collect();
        let saved = SavedMembers { members: self.members.clone(), removed: self.removed.clone() };
        let r = serde_json::to_vec_pretty(&saved).map_err(io::Error::other).and_then(|b| store::write_whole(&members_file(&self.root), &b));
        if let Err(e) = r {
            log::warn!("server: can't write members.json: {e}");
        }
    }

    fn peer(&self, id: u32) -> Option<&Peer> {
        let peers = match self.place.get(&id)? {
            Some(room) => &self.rooms.get(room)?.peers,
            None => &self.lobby,
        };
        peers.get(&id)
    }

    /// Everyone connected, and the board they have open (None = the list of boards).
    fn connected(&self) -> Vec<(&Peer, Option<&str>)> {
        let in_rooms = self.rooms.values().flat_map(|r| r.peers.values().map(move |p| (p, Some(r.store.name.as_str()))));
        in_rooms.chain(self.lobby.values().map(|p| (p, None))).collect()
    }

    /// The server window's list: members (online first), then who's connected without a key.
    fn member_list(&self) -> Vec<MemberStatus> {
        let on = self.connected();
        let board_of = |ps: &[&(&Peer, Option<&str>)]| ps.iter().find_map(|(_, b)| b.map(str::to_string)).or(ps.first().map(|_| String::new()));
        let mut list: Vec<MemberStatus> = self
            .members
            .iter()
            .map(|m| {
                let mine: Vec<&(&Peer, Option<&str>)> = on.iter().filter(|(p, _)| p.member.as_ref() == Some(&m.key)).collect();
                MemberStatus { id: member_id(&m.key), name: m.name.clone(), kind: MemberKind::Member, online: !mine.is_empty(), board: board_of(&mine), last: m.last }
            })
            .collect();
        // Without a key: by name and kind (one app has the list of boards and each board open, all connections).
        let mut others: BTreeMap<(String, u8), Vec<&(&Peer, Option<&str>)>> = BTreeMap::new();
        for c in on.iter().filter(|(p, _)| p.member.is_none()) {
            let kind = if c.0.local { 0 } else if c.0.guest.is_some() { 1 } else { 2 };
            others.entry((c.0.info.name.clone(), kind)).or_default().push(c);
        }
        for ((name, kind), ps) in others {
            let ids: Vec<String> = ps.iter().map(|(p, _)| p.info.id.to_string()).collect();
            let kind = [MemberKind::ThisPc, MemberKind::Guest, MemberKind::Older][kind as usize];
            list.push(MemberStatus { id: format!("p:{}", ids.join(",")), name, kind, online: true, board: board_of(&ps), last: 0 });
        }
        list.sort_by(|a, b| b.online.cmp(&a.online).then((a.kind != MemberKind::ThisPc).cmp(&(b.kind != MemberKind::ThisPc))).then(b.last.cmp(&a.last)).then(a.name.cmp(&b.name)));
        list
    }

    /// The host removes someone: a member's key stops working; a guest's board gets no invite link any more
    /// (all who came with it leave); an older app is sent away (it comes back with the studio link, unless
    /// that's new).
    fn remove(&mut self, id: &str) {
        if let Some(i) = self.members.iter().position(|m| member_id(&m.key) == id) {
            let m = self.members.remove(i);
            log::info!("server: {} was removed", m.name);
            self.removed.push(m.key.clone());
            if self.removed.len() > MAX_REMOVED {
                self.removed.remove(0);
            }
            self.save_members();
            let ids: Vec<u32> = self.connected().iter().filter(|(p, _)| p.member.as_ref() == Some(&m.key)).map(|(p, _)| p.info.id).collect();
            for id in ids {
                self.dismiss(id, RefuseKind::Code, REMOVED);
            }
            return;
        }
        let Some(ids) = id.strip_prefix("p:") else { return };
        for id in ids.split(',').filter_map(|n| n.parse::<u32>().ok()) {
            match self.peer(id).map(|p| (p.local, p.guest.clone())) {
                Some((true, _)) | None => {}
                Some((_, Some(board))) => {
                    self.set_invite(&board, None);
                }
                Some(_) => self.dismiss(id, RefuseKind::Code, REMOVED),
            }
        }
    }

    fn arrived(&mut self, board: &str, key: String, from: Option<u32>, result: Result<(), String>) {
        let Some(r) = self.rooms.get_mut(board) else { return };
        r.working.remove(&key);
        r.touch();
        match result.and_then(|()| r.store.finish_part(&key).map_err(|e| e.to_string())) {
            Ok(_) => {
                r.offers.remove(&key);
                r.send_ready(&key, None);
            }
            Err(e) => {
                if let Some(m) = r.store.media_mut(&key) {
                    m.source = None;
                    log::warn!("server: \"{}\" didn't arrive: {e}", m.info.name);
                }
                // Whoever it came from shouldn't offer it again (that would go in circles).
                r.fail(&key, &e, |p| from.map_or(p.local, |id| p.info.id == id));
                r.next_upload(&key);
            }
        }
    }

    fn on_msg(&mut self, from: u32, msg: Msg) {
        if let Msg::CreateBoard { name, size } = msg {
            self.create(from, &name, size);
            return;
        }
        if let Msg::MakeInvite { new } = msg {
            self.make_invite(from, new);
            return;
        }
        let (copy, downloads, checks) = (self.copy.clone(), self.downloads.clone(), self.checks.clone());
        let Some(r) = self.room_of(from) else { return };
        match msg {
            Msg::Ops { seq, mut upserts, removes, order } => {
                // Guard against oversized notes, strokes, or board bloat.
                for u in &mut upserts {
                    if let Some(n) = &mut u.note
                        && n.text.len() > MAX_NOTE_BYTES
                    {
                        let cut = n.text.floor_char_boundary(MAX_NOTE_BYTES);
                        n.text.truncate(cut);
                    }
                    if let Some(s) = &mut u.stroke
                        && s.p.len() > MAX_STROKE_COORDS
                    {
                        s.p.truncate(MAX_STROKE_COORDS & !1);
                    }
                    if let Some(c) = u.comment.take() {
                        u.comment = Some(c.checked());
                    }
                    u.links = u.links.take().map(crate::pdf::checked).filter(|l| !l.is_empty());
                }
                let existing: HashSet<u64> = r.store.items.iter().map(|it| it.id).collect();
                let new_items = upserts.iter().filter(|u| !existing.contains(&u.id)).count();
                if r.store.items.len().saturating_sub(removes.len()).saturating_add(new_items) > MAX_BOARD_ITEMS {
                    log::warn!("server: board \"{}\" hit item limit ({MAX_BOARD_ITEMS})", r.store.name);
                    return;
                }
                let feats = r.peers.get(&from).map_or(0, |p| p.feats);
                r.apply(&mut upserts, &removes, order.as_deref(), feats);
                r.touch();
                r.introduce(from, &upserts);
                if let Some(p) = r.peers.get_mut(&from) {
                    p.seq = p.seq.max(seq);
                    p.out.send(&Msg::Ack { seq });
                }
                r.send_remote(from, upserts, removes, order);
            }
            Msg::AddMedia { media, local } => add_media(r, from, media, local, &copy),
            Msg::UploadDone { key } => {
                if r.uploads.get(&key).is_none_or(|u| u.from != from) {
                    return;
                }
                let Some(u) = r.uploads.remove(&key) else { return };
                r.working.insert(key.clone());
                let (board, part) = (r.store.id.clone(), r.store.part_path(&key));
                // Bounded worker pool checks finished uploads off the core thread.
                if checks.try_send(CheckJob { board, key: key.clone(), from, file: u.file, part }).is_err() {
                    r.working.remove(&key);
                    r.fail(&key, "The server is busy checking other uploads, try again", |p| p.info.id == from);
                }
            }
            Msg::GetMedia { key, from: at } => {
                let Some(p) = r.peers.get(&from) else { return };
                match r.store.media_path(&key) {
                    Some(path) => {
                        let bulk = p.out.bulk.clone();
                        if downloads.try_send(DownloadJob { bulk, key: key.clone(), path, from: at }).is_err() {
                            p.out.send(&Msg::DownloadFailed { key, reason: "server busy, try again".into() });
                        }
                    }
                    None => p.out.send(&Msg::DownloadFailed { key, reason: "not on the server yet".into() }),
                }
            }
            Msg::ListFiles => r.send_files(from),
            Msg::CleanFiles { key } => r.clean_for(from, key.as_deref()),
            Msg::Cursor { pos, view } => r.send_others(from, &Msg::PeerCursor { peer: from, pos, view }),
            Msg::Timeout { peer } => r.timeout(from, peer),
            Msg::Me { name, look } => {
                let Some(p) = r.peers.get_mut(&from) else { return };
                let name = Some(clean_name(&name)).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| p.info.name.clone());
                p.info = PeerInfo { id: from, name, look: look.checked() };
                let m = Msg::PeerChanged { peer: p.info.clone() };
                for p in r.peers.values().filter(|p| p.info.id != from && p.feats & proto::FEAT_LOOKS != 0) {
                    p.out.send(&m);
                }
            }
            _ => {}
        }
    }

    /// Which board this connection is a guest of.
    fn guest_of(&self, id: u32) -> Option<&str> {
        self.peer(id)?.guest.as_deref()
    }

    /// Someone on a board (not a guest) asks for its own code.
    fn make_invite(&mut self, from: u32, new: bool) {
        let Some(Some(board)) = self.place.get(&from).cloned() else { return };
        if self.guest_of(from).is_some() || !self.rooms.get(&board).is_some_and(|r| r.store.shared) {
            return;
        }
        let have = self.invites.lock().unwrap().iter().find(|i| i.board == board).map(|i| i.code.clone());
        let code = match have.filter(|_| !new) {
            Some(code) => code,
            None => {
                let code = super::random_code();
                if !self.set_invite(&board, Some(code.clone())) {
                    return;
                }
                let name = self.rooms.get(&board).map_or(String::new(), |r| r.store.name.clone());
                log::info!("server: \"{name}\" has a new invite link");
                code
            }
        };
        if let Some(p) = self.rooms.get(&board).and_then(|r| r.peers.get(&from)) {
            p.out.send(&Msg::Invite { code });
        }
    }

    /// A board's own code: a new one, or none. Guests with the old one have to leave.
    fn set_invite(&mut self, board: &str, code: Option<String>) -> bool {
        let mut list = self.invites.lock().unwrap();
        let had = list.iter().any(|i| i.board == board);
        if !had && code.is_none() {
            return true;
        }
        if !had && list.len() >= MAX_INVITES {
            return false;
        }
        list.retain(|i| i.board != board);
        if let Some(code) = code {
            list.push(Invite { psk: super::crypto::stretch_code(&code), board: board.to_string(), code });
        }
        let saved: Vec<SavedInvite> = list.iter().map(|i| SavedInvite { board: i.board.clone(), code: i.code.clone() }).collect();
        drop(list);
        let r = serde_json::to_vec_pretty(&saved).map_err(io::Error::other).and_then(|b| store::write_whole(&invites_file(&self.root), &b));
        if let Err(e) = r {
            log::warn!("server: can't write invites.json: {e}");
        }
        if had {
            let gone: Vec<u32> = self.place.keys().copied().filter(|id| self.guest_of(*id) == Some(board)).collect();
            for id in gone {
                self.dismiss(id, RefuseKind::Code, "This invite link doesn't work any more: ask for a new one.");
            }
        }
        true
    }

    fn create(&mut self, from: u32, name: &str, size: u64) {
        let Some(p) = self.lobby.get(&from).filter(|p| p.local) else { return };
        let free = super::net::free_space(&self.root);
        let made = if let Some(free) = free.filter(|f| *f < size.saturating_add(KEEP_FREE)) {
            let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
            Err(format!("Not enough space for the server's copy: {:.1} GB needed, {:.1} GB free", gb(size), gb(free)))
        } else {
            BoardStore::create(&self.root, name).map_err(|e| format!("Can't make a folder for the board: {e}"))
        };
        match made {
            Ok(b) => {
                log::info!("server: new board \"{name}\" in {}", b.dir.display());
                p.out.send(&Msg::Created { id: b.id.clone(), name: b.name.clone() });
                self.rooms.insert(b.id.clone(), Room::new(b));
                self.publish();
            }
            Err(reason) => p.out.send(&Msg::CreateFailed { reason }),
        }
    }
}

fn gone(name: &str) -> String {
    format!("\"{name}\" isn't shared any more")
}

fn infos(s: &Status) -> Vec<BoardInfo> {
    s.boards
        .iter()
        .filter(|b| b.shared)
        .map(|b| BoardInfo { id: b.id.clone(), name: b.name.clone(), files: b.files, people: b.people.clone() })
        .collect()
}

/// Someone has this file: take it, unless it's here already or on its way.
fn add_media(r: &mut Room, from: u32, mut media: MediaInfo, local: Option<LocalSrc>, copy: &Sender<CopyJob>) {
    if !super::valid_key(&media.key) {
        return;
    }
    // Enforce allowlisted media types and extensions so executables can never be stored or synced.
    if media.kind != "image" && media.kind != "video" {
        return;
    }
    media.ext = crate::media::safe_media_ext(&media.ext, media.kind == "video");
    media.name = super::safe_media_name(&media.name, &media.kind);
    let key = media.key.clone();
    if r.store.media(&key).is_some_and(|m| m.info.ready) {
        r.send_ready(&key, Some(from));
        return;
    }
    let Some(peer) = r.peers.get(&from) else { return };
    let local = local.filter(|_| peer.local);
    let need = local.as_ref().map_or(media.size, |l| l.len);
    if need > MAX_MEDIA_SIZE {
        r.fail(&key, "The file is larger than the server allows", |p| p.info.id == from);
        return;
    }
    if r.store.media(&key).is_none() {
        media.ready = false;
        media.size = need;
        r.send_others(from, &Msg::MediaAdded { media: media.clone() });
        for p in r.peers.values_mut() {
            p.known.insert(key.clone());
        }
        r.store.media.push(Stored { info: media, file: None, source: None, unused_since: None });
        r.touch();
        // Items that were here before their file (it was cleaned just as someone used it
        // again): now the others can show them.
        let late: Vec<proto::ItemRec> = r.store.items.iter().filter(|it| it.media.as_ref() == Some(&key)).cloned().collect();
        if !late.is_empty() {
            let order = Some(r.store.items.iter().map(|it| it.id).collect());
            r.send_others(from, &Msg::Remote { from, upserts: late, removes: vec![], order });
        }
    }
    if r.working.contains(&key) {
        return;
    }
    if r.uploads.contains_key(&key) {
        let v = r.offers.entry(key).or_default();
        if !v.contains(&from) {
            v.push(from);
        }
        return;
    }
    // (It stays in the list, so it's asked for again once there's space.)
    if super::net::free_space(&r.store.dir).is_some_and(|f| f < need.saturating_add(KEEP_FREE)) {
        log::warn!("server: no space for a file of \"{}\"", r.store.name);
        r.fail(&key, "The server's disk is full", |p| p.info.id == from);
        return;
    }
    if let Some(src) = local {
        let part = r.store.part_path(&key);
        if let Some(m) = r.store.media_mut(&key) {
            m.source = Some(src.clone());
        }
        r.working.insert(key.clone());
        r.touch();
        let _ = copy.send(CopyJob { board: r.store.id.clone(), key, src, part });
    } else if let Err(e) = r.begin_upload(&key, from) {
        log::warn!("server: can't take an upload for \"{}\": {e}", r.store.name);
        r.fail(&key, &format!("The server can't save it: {e}"), |p| p.info.id == from);
    }
}

struct CopyJob {
    board: String,
    key: String,
    src: LocalSrc,
    part: PathBuf,
}

struct DownloadJob {
    bulk: Sender<Vec<u8>>,
    key: String,
    path: PathBuf,
    from: u64,
}

struct CheckJob {
    board: String,
    key: String,
    from: u32,
    file: File,
    part: PathBuf,
}

/// Copy a file (or the part of an .elmb that holds it) from this PC, continuing an earlier
/// attempt, and check that it's what its key says.
fn copy_in(src: &LocalSrc, part: &Path, key: &str, stop: &AtomicBool) -> io::Result<()> {
    if let Some(d) = part.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut from = File::open(&src.path)?;
    let mut to = File::options().read(true).write(true).create(true).truncate(false).open(part)?;
    let mut have = to.metadata()?.len();
    if have > src.len {
        to.set_len(0)?;
        have = 0;
    }
    let mut h = blake3::Hasher::new();
    h.update_reader(&mut to)?; // leaves us at the end of what's there
    from.seek(SeekFrom::Start(src.offset + have))?;
    let mut buf = vec![0u8; 1 << 20];
    while have < src.len {
        if stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("the server is stopping"));
        }
        let n = (src.len - have).min(buf.len() as u64) as usize;
        from.read_exact(&mut buf[..n])?;
        to.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        have += n as u64;
    }
    to.sync_all()?;
    drop(to);
    if h.finalize().to_hex().as_str() != key {
        let _ = std::fs::remove_file(part);
        return Err(io::Error::other("the file changed while it was being copied"));
    }
    Ok(())
}

/// Stream a file from byte `from` on as pieces, then DownloadDone. Blocks on the bounded bulk
/// queue, so only a few pieces are ever in memory.
fn send_file(bulk: &Sender<Vec<u8>>, key: &str, path: &Path, from: u64) {
    let result = (|| -> io::Result<bool> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let mut pos = from.min(len);
        f.seek(SeekFrom::Start(pos))?;
        let mut buf = vec![0u8; CHUNK];
        while pos < len {
            let n = (len - pos).min(CHUNK as u64) as usize;
            f.read_exact(&mut buf[..n])?;
            if bulk.send(proto::encode_chunk(key, pos, &buf[..n])).is_err() {
                return Ok(false); // they left
            }
            pos += n as u64;
        }
        Ok(true)
    })();
    let done = match result {
        Ok(true) => Msg::DownloadDone { key: key.into() },
        Ok(false) => return,
        Err(e) => Msg::DownloadFailed { key: key.into(), reason: e.to_string() },
    };
    let _ = bulk.send(proto::encode_msg(&done));
}

/// What an app that knows `feats` can be sent: one that doesn't know pen strokes or comments
/// would show them as frames.
fn for_app(items: &[proto::ItemRec], feats: u32) -> Vec<proto::ItemRec> {
    let strokes = feats & proto::FEAT_DRAW != 0;
    let comments = feats & proto::FEAT_COMMENT != 0;
    items.iter().filter(|it| (strokes || it.stroke.is_none()) && (comments || it.comment.is_none())).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_apps_get_no_comments_or_lines() {
        let rec = |id| proto::ItemRec { id, media: None, x: 0.0, y: 0.0, w: 1.0, h: 1.0, color: None, note: None, crop: None, stroke: None, comment: None, links: None };
        let c = crate::comments::Comment { text: "x".into(), name: "a".into(), color: [0; 3], owner: Some(1), area: [0.0, 0.0, 1.0, 1.0] };
        let items = vec![rec(1), proto::ItemRec { comment: Some(c), ..rec(2) }, proto::ItemRec { stroke: Some(crate::draw::Stroke { w: 0.01, p: vec![0, 0, 1, 1], ..Default::default() }), ..rec(3) }];
        let ids = |feats| for_app(&items, feats).iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(proto::FEATS), [1, 2, 3]);
        assert_eq!(ids(proto::FEAT_DRAW), [1, 3]);
        assert_eq!(ids(0), [1]);
    }

    #[test]
    fn wrong_codes_are_slowed_down() {
        let g = Gate {
            code: Arc::new(Mutex::new("K7Q2XM9P4T".into())),
            invites: Arc::default(),
            members: Arc::default(),
            token: String::new(),
            wrong: Mutex::default(),
            greeting: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
        };
        let (bad, good): (IpAddr, IpAddr) = ("1.2.3.4".parse().unwrap(), "5.6.7.8".parse().unwrap());
        let kind = |v, code: &str, ip| g.check(v, code, ip, "K7Q2XM9P4T").map_err(|e| e.0);
        let v = proto::VERSION;
        for _ in 0..WRONG_CODES {
            assert_eq!(kind(v, "AAAAAAAAAA", bad), Err(RefuseKind::Code));
        }
        assert_eq!(kind(v, "K7Q2XM9P4T", bad), Err(RefuseKind::Busy), "even the right one has to wait");
        assert_eq!(kind(v, "k7q2xm9p4t", good), Ok(()), "others don't notice");
        g.wrong.lock().unwrap().get_mut(&bad).unwrap().1 = Instant::now() - LOCKED_FOR;
        assert_eq!(kind(v, "K7Q2XM9P4T", bad), Ok(()));
        assert_eq!(kind(v - 1, "K7Q2X", good), Err(RefuseKind::AppOld));
        assert_eq!(kind(v + 1, "K7Q2XM9P4T", good), Err(RefuseKind::HostOld));
    }

    #[test]
    fn copies_continue_and_are_checked() {
        let dir = std::env::temp_dir().join(format!("elmntl-copy-{:016x}", super::super::random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        let mut elmb = vec![9u8; 500];
        elmb.extend(&bytes);
        elmb.extend([7u8; 99]);
        std::fs::write(dir.join("a.elmb"), &elmb).unwrap();
        let key = blake3::hash(&bytes).to_hex().to_string();
        let src = LocalSrc { path: dir.join("a.elmb"), offset: 500, len: bytes.len() as u64 };
        let part = store::part_path(&dir, &key);
        let go = AtomicBool::new(false);
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes[..1_234_567]).unwrap();
        copy_in(&src, &part, &key, &go).unwrap();
        assert!(std::fs::read(&part).unwrap() == bytes);
        std::fs::write(&part, b"something else").unwrap();
        assert!(copy_in(&src, &part, &key, &go).is_err());
        assert!(!part.exists(), "a bad start isn't kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
