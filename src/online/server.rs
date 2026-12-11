//! The host's server: keeps the master copy of the board (items + media list), relays every
//! change to everyone else, stores media uploaded by guests (in the board's media folder)
//! and streams media to guests piece by piece, straight from disk.
//!
//! One thread owns all the state (`Core`) and handles events in order; each connection has
//! a reader thread (feeds the core) and a writer thread (`Outbox`).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use super::proto::{self, CHUNK, Frame, ItemRec, LocalSrc, MediaInfo, Msg, PeerInfo};
use super::{Outbox, outbox, spawn_writer};

/// No word from a connection for this long (heartbeats come every 4 s) = it's gone.
pub const SILENT: Duration = Duration::from_secs(20);

pub struct Server {
    pub port: u16,
    /// Proves a connection is the host's own app (it may point at local files).
    pub token: String,
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Start hosting on the first free port from `DEFAULT_PORT`. Guests' media are saved into
/// `media_dir` (created when the first one arrives).
pub fn start(board: String, media_dir: PathBuf, code: String) -> io::Result<Server> {
    let mut listener = None;
    let mut last_err = None;
    // The usual port first (the one forwarded on the router); it may take a moment to be
    // free again right after sharing stopped.
    for _ in 0..15 {
        match TcpListener::bind(("0.0.0.0", proto::DEFAULT_PORT)) {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => last_err = Some(e),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for port in proto::DEFAULT_PORT + 1..proto::DEFAULT_PORT + 20 {
        if listener.is_some() {
            break;
        }
        match TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let listener = listener.ok_or_else(|| last_err.unwrap_or_else(|| io::Error::other("no free port")))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let token = format!("{:016x}", super::random_u64());
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = crossbeam_channel::unbounded::<Ev>();

    let core = Core {
        board,
        dir: media_dir,
        peers: BTreeMap::new(),
        next_peer: 1,
        items: Vec::new(),
        media: Vec::new(),
        index: HashMap::new(),
        ready: false,
        waiting: Vec::new(),
    };
    {
        let stop = stop.clone();
        std::thread::Builder::new().name("online-core".into()).spawn(move || core.run(rx, stop))?;
    }
    {
        let (stop, token) = (stop.clone(), token.clone());
        std::thread::Builder::new().name("online-accept".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (tx, code, token) = (tx.clone(), code.clone(), token.clone());
                        std::thread::spawn(move || handle(stream, tx, &code, &token));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => {
                        log::warn!("online: accept failed: {e}");
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        })?;
    }
    log::info!("online: hosting on port {port}");
    Ok(Server { port, token, stop })
}

enum Ev {
    Join { name: String, local: bool, out: Outbox, stream: TcpStream, reply: Sender<u32> },
    Msg(u32, Msg),
    Chunk(u32, String, u64, Vec<u8>),
    Left(u32),
}

/// One connection: check its Hello, join it, then pass everything it says to the core.
fn handle(mut stream: TcpStream, tx: Sender<Ev>, code: &str, token: &str) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(Frame::Msg(Msg::Hello { version, code: their_code, name, local_token })) = proto::read_frame(&mut stream) else {
        return;
    };
    let refuse = |stream: &mut TcpStream, reason: &str| {
        let _ = proto::write_msg(stream, &Msg::Refused { reason: reason.into() });
    };
    if version != proto::VERSION {
        refuse(&mut stream, "Different app versions: update ELMNTL Board Online on both PCs.");
        return;
    }
    if !their_code.eq_ignore_ascii_case(code) {
        refuse(&mut stream, "Wrong invite code (the host may have started sharing again: ask for a new link).");
        return;
    }
    let local = local_token.as_deref() == Some(token) && stream.peer_addr().is_ok_and(|a| a.ip().is_loopback());
    let _ = stream.set_read_timeout(Some(SILENT));
    let (Ok(w), Ok(keep)) = (stream.try_clone(), stream.try_clone()) else { return };
    let (out, out_rx) = outbox();
    spawn_writer(w, out_rx);
    let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
    let name = name.chars().take(40).collect::<String>();
    if tx.send(Ev::Join { name, local, out, stream: keep, reply: reply_tx }).is_err() {
        return;
    }
    let Ok(peer) = reply_rx.recv() else { return };
    let mut r = io::BufReader::with_capacity(512 * 1024, stream);
    loop {
        let ev = match proto::read_frame(&mut r) {
            Ok(Frame::Msg(m)) => Ev::Msg(peer, m),
            Ok(Frame::Chunk { key, offset, data }) => Ev::Chunk(peer, key, offset, data),
            Err(_) => break,
        };
        if tx.send(ev).is_err() {
            return;
        }
    }
    let _ = tx.send(Ev::Left(peer));
}

struct Peer {
    info: PeerInfo,
    out: Outbox,
    stream: TcpStream,
    local: bool,
}

enum Src {
    Local(LocalSrc),
    Stored(PathBuf),
    Uploading { path: PathBuf, file: File, got: u64 },
    Failed,
}

struct SMedia {
    info: MediaInfo,
    src: Src,
    owner: u32,
}

struct Core {
    board: String,
    dir: PathBuf,
    peers: BTreeMap<u32, Peer>,
    next_peer: u32,
    items: Vec<ItemRec>,
    media: Vec<SMedia>,
    index: HashMap<String, usize>,
    /// The host's app has sent the board; until then guests wait (they'd see it half-empty).
    ready: bool,
    waiting: Vec<Ev>,
}

impl Core {
    fn run(mut self, rx: Receiver<Ev>, stop: Arc<AtomicBool>) {
        while !stop.load(Ordering::Relaxed) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(ev) => self.handle(ev),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        for p in self.peers.values() {
            let _ = p.stream.shutdown(std::net::Shutdown::Both);
        }
        log::info!("online: stopped hosting");
    }

    fn others(&self, except: u32) -> impl Iterator<Item = &Peer> {
        self.peers.values().filter(move |p| p.info.id != except)
    }

    fn broadcast(&self, except: u32, m: &Msg) {
        let frame = proto::encode_msg(m);
        for p in self.others(except) {
            let _ = p.out.ctrl.send(frame.clone());
        }
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Join { local: false, .. } if !self.ready => self.waiting.push(ev),
            Ev::Join { name, local, out, stream, reply } => {
                let id = self.next_peer;
                self.next_peer += 1;
                let info = PeerInfo { id, name };
                out.send(&Msg::Welcome {
                    peer: id,
                    board: self.board.clone(),
                    peers: self.peers.values().map(|p| p.info.clone()).collect(),
                    items: self.items.clone(),
                    media: self.media.iter().map(|m| m.info.clone()).collect(),
                });
                self.broadcast(id, &Msg::PeerJoined { peer: info.clone() });
                log::info!("online: {} joined (peer {id}{})", info.name, if local { ", host" } else { "" });
                self.peers.insert(id, Peer { info, out, stream, local });
                let _ = reply.send(id);
            }
            Ev::Left(id) => {
                if let Some(p) = self.peers.remove(&id) {
                    log::info!("online: {} left", p.info.name);
                }
                // Unfinished uploads from them can't complete.
                for m in self.media.iter_mut().filter(|m| m.owner == id) {
                    if let Src::Uploading { path, .. } = &m.src {
                        let _ = std::fs::remove_file(path);
                        m.src = Src::Failed;
                    }
                }
                self.broadcast(id, &Msg::PeerLeft { peer: id });
            }
            Ev::Chunk(from, key, offset, data) => {
                let Some(&i) = self.index.get(&key) else { return };
                let m = &mut self.media[i];
                if m.owner != from {
                    return;
                }
                if let Src::Uploading { file, got, path } = &mut m.src {
                    let ok = (*got == offset || file.seek(SeekFrom::Start(offset)).is_ok()) && file.write_all(&data).is_ok();
                    if ok {
                        *got = offset + data.len() as u64;
                    } else {
                        log::warn!("online: couldn't write {}", path.display());
                        let _ = std::fs::remove_file(&*path);
                        m.src = Src::Failed;
                    }
                }
            }
            Ev::Msg(from, msg) => self.on_msg(from, msg),
        }
    }

    fn on_msg(&mut self, from: u32, msg: Msg) {
        match msg {
            Msg::Ops { seq, upserts, removes, order } => {
                proto::apply_ops(&mut self.items, &upserts, &removes, order.as_deref());
                if let Some(p) = self.peers.get(&from) {
                    p.out.send(&Msg::Ack { seq });
                }
                self.broadcast(from, &Msg::Remote { from, upserts, removes, order });
            }
            Msg::AddMedia { mut media, local } => {
                if self.index.contains_key(&media.key) {
                    return;
                }
                let is_local = self.peers.get(&from).is_some_and(|p| p.local);
                let src = match local {
                    Some(l) if is_local => {
                        media.size = l.len;
                        media.ready = true;
                        Src::Local(l)
                    }
                    _ => {
                        media.ready = false;
                        let _ = std::fs::create_dir_all(&self.dir);
                        let path = super::unique_path(&self.dir, &media.name);
                        match File::create(&path) {
                            Ok(file) => Src::Uploading { path, file, got: 0 },
                            Err(e) => {
                                log::warn!("online: can't store {} in {}: {e}", media.name, self.dir.display());
                                Src::Failed
                            }
                        }
                    }
                };
                self.index.insert(media.key.clone(), self.media.len());
                self.broadcast(from, &Msg::MediaAdded { media: media.clone() });
                self.media.push(SMedia { info: media, src, owner: from });
            }
            Msg::UploadDone { key } => {
                let Some(&i) = self.index.get(&key) else { return };
                let m = &mut self.media[i];
                if m.owner != from {
                    return;
                }
                let Src::Uploading { path, file, got } = std::mem::replace(&mut m.src, Src::Failed) else { return };
                drop(file);
                m.info.size = got;
                m.info.ready = true;
                m.src = Src::Stored(path.clone());
                for p in self.others(from) {
                    p.out.send(&Msg::MediaReady { key: key.clone(), path: p.local.then(|| path.clone()) });
                }
            }
            Msg::GetMedia { key } => {
                let Some(p) = self.peers.get(&from) else { return };
                let src = self.index.get(&key).and_then(|&i| match &self.media[i].src {
                    Src::Local(l) => Some((l.path.clone(), l.offset, l.len)),
                    Src::Stored(path) => Some((path.clone(), 0, self.media[i].info.size)),
                    _ => None,
                });
                match src {
                    Some((path, offset, len)) => {
                        let bulk = p.out.bulk.clone();
                        std::thread::spawn(move || send_file(&bulk, &key, &path, offset, len));
                    }
                    None => p.out.send(&Msg::DownloadFailed { key, reason: "not on the host (yet)".into() }),
                }
            }
            Msg::Cursor { pos } => self.broadcast(from, &Msg::PeerCursor { peer: from, pos }),
            Msg::HostReady if self.peers.get(&from).is_some_and(|p| p.local) => {
                self.ready = true;
                for ev in std::mem::take(&mut self.waiting) {
                    self.handle(ev);
                }
            }
            _ => {}
        }
    }
}

/// Stream a file (or a byte range of one, e.g. inside an .elmb) as pieces, then DownloadDone.
/// Blocks on the bounded bulk queue, so only a few pieces are ever in memory.
pub fn send_file(bulk: &Sender<Vec<u8>>, key: &str, path: &std::path::Path, offset: u64, len: u64) {
    let result = (|| -> io::Result<bool> {
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; CHUNK];
        let mut pos = 0u64;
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
