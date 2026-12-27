//! One connection from an app to the board server: to the lobby (list of boards) or to one
//! board. Connects on a background thread; everything the server says arrives as `Event`s.
//! Files go straight between the disk and the connection, and continue where an earlier
//! connection stopped.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use super::proto::{self, CHUNK, Frame, Msg, RefuseKind};
use super::{Outbox, outbox, spawn_writer};

/// Files sent at the same time.
const UPLOADS: usize = 3;
/// Maximum size a client will write for a single downloaded media file (10 GB).
const MAX_DOWNLOAD_SIZE: u64 = 10 * (1u64 << 30);

#[cfg_attr(test, derive(Debug))]
pub enum Event {
    Msg(Msg),
    /// A requested media file is complete on disk, and checked.
    Downloaded { key: String, path: PathBuf },
    DownloadFailed { key: String, reason: String },
    /// Connection ended (or never started). Text for the user.
    Closed(String),
    /// The server said no.
    Refused { reason: String, kind: RefuseKind },
}

#[derive(Clone)]
pub enum UploadSrc {
    /// A file, or a byte range of one (media inside an .elmb).
    File { path: PathBuf, offset: u64, len: u64 },
    Bytes(Arc<Vec<u8>>),
}

/// Where the server is: its address from the studio link, and (if `find`) wherever the
/// search in the local network finds it. Whatever answers first is used.
#[derive(Clone, Debug)]
pub struct Target {
    pub addr: String,
    pub find: bool,
    /// The studio link's code for the search in the local network (when the handshake uses a member's key).
    pub lan: Option<String>,
}

struct Download {
    folder: PathBuf,
    name: String,
    kind: String,
    part: PathBuf,
    file: Option<File>,
    written: u64,
}

type Downloads = Arc<Mutex<HashMap<String, Download>>>;
type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct Teller {
    tx: Sender<Event>,
    wake: Wake,
}

impl Teller {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        (self.wake)();
    }
}

pub struct Conn {
    pub events: Receiver<Event>,
    out: Outbox,
    downloads: Downloads,
    uploads: Sender<(String, UploadSrc, u64)>,
    stream: Arc<Mutex<Option<TcpStream>>>,
    /// Bytes of media received so far (for progress).
    pub received: Arc<AtomicU64>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(s) = self.stream.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Conn {
    /// Start connecting; `wake` is called whenever an event arrives.
    pub fn connect(target: Target, hello: Msg, wake: Wake) -> Conn {
        let (ev_tx, events) = crossbeam_channel::unbounded();
        let (out, out_rx) = outbox();
        let downloads = Downloads::default();
        let slot: Arc<Mutex<Option<TcpStream>>> = Arc::default();
        let received = Arc::new(AtomicU64::new(0));
        let (up_tx, up_rx) = crossbeam_channel::unbounded();
        for _ in 0..UPLOADS {
            let (rx, bulk): (Receiver<(String, UploadSrc, u64)>, _) = (up_rx.clone(), out.bulk.clone());
            std::thread::spawn(move || rx.iter().for_each(|(key, src, from)| upload(&bulk, key, src, from)));
        }
        let conn = Conn { events, out, downloads: downloads.clone(), uploads: up_tx, stream: slot.clone(), received: received.clone() };
        let tell = Teller { tx: ev_tx, wake };
        std::thread::Builder::new()
            .name("online-client".into())
            .spawn(move || {
                let (mut stream, cr, cw) = match open(&target, &hello) {
                    Ok(ok) => ok,
                    Err(OpenErr::Refused { reason, kind }) => return tell.send(Event::Refused { reason, kind }),
                    Err(OpenErr::Closed(e)) => return tell.send(Event::Closed(e)),
                };
                match (stream.try_clone(), stream.try_clone()) {
                    (Ok(w), Ok(keep)) => {
                        spawn_writer(w, out_rx, cw);
                        *slot.lock().unwrap() = Some(keep);
                    }
                    _ => return tell.send(Event::Closed("Connection failed".into())),
                }
                let _ = stream.set_read_timeout(Some(super::server::SILENT));
                let end = read_loop(&mut stream, cr, &downloads, &received, &tell);
                // What's unfinished stays in its .parts file: the next connection goes on.
                downloads.lock().unwrap().clear();
                tell.send(end);
            })
            .expect("spawn thread");
        conn
    }

    pub fn send(&self, m: &Msg) {
        self.out.send(m);
    }

    /// Ask for a media file. It collects in `<folder>\.parts`, and ends up in `folder` under
    /// `name` (sanitized to an allowlisted media extension, or "name (2)" ... if taken).
    pub fn download(&self, key: &str, folder: &Path, name: &str, kind: &str) {
        if !super::valid_key(key) {
            return;
        }
        let part = super::store::part_path(folder, key);
        let from = std::fs::metadata(&part).map_or(0, |m| m.len());
        let d = Download { folder: folder.to_path_buf(), name: name.to_string(), kind: kind.to_string(), part, file: None, written: from };
        self.downloads.lock().unwrap().insert(key.to_string(), d);
        self.send(&Msg::GetMedia { key: key.to_string(), from });
    }

    /// Send a file of ours from byte `from` on (the server's `NeedMedia`).
    pub fn upload(&self, key: String, src: UploadSrc, from: u64) {
        let _ = self.uploads.send((key, src, from));
    }
}

enum OpenErr {
    Refused { reason: String, kind: RefuseKind },
    Closed(String),
}

/// Try the link's address and the local network at once; the first that answers wins.
fn open(target: &Target, hello: &Msg) -> Result<(TcpStream, super::crypto::CipherReader, super::crypto::CipherWriter), OpenErr> {
    let code = match hello {
        Msg::Hello { code, .. } => code.as_str(),
        _ => "",
    };
    let lan = target.lan.as_deref().unwrap_or(code);
    let (tx, rx) = crossbeam_channel::unbounded::<Result<TcpStream, (io::ErrorKind, String)>>();
    {
        let (tx, a) = (tx.clone(), target.addr.clone());
        std::thread::spawn(move || {
            let _ = tx.send(dial(&a));
        });
    }
    if target.find && !lan.is_empty() {
        let port = target.addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok()).unwrap_or(proto::DEFAULT_PORT);
        let (tx, code) = (tx.clone(), lan.to_string());
        std::thread::spawn(move || {
            // (Says nothing when there's no server here: the other try explains why.)
            if let Some(a) = super::net::find_on_lan(&code, port, Duration::from_secs(4))
                && let Ok(s) = TcpStream::connect_timeout(&a, Duration::from_secs(4))
            {
                let _ = tx.send(Ok(s));
            }
        });
    }
    drop(tx);
    let mut why = None;
    for r in rx.iter() {
        match r {
            Ok(mut s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
                let (cr, mut cw) = match super::crypto::client_handshake(&mut s, code) {
                    Ok(c) => c,
                    Err(super::crypto::HandshakeError::Refused(kind, reason)) => return Err(OpenErr::Refused { reason, kind }),
                    Err(super::crypto::HandshakeError::Io(e)) => return Err(OpenErr::Closed(format!("Connection failed ({e})"))),
                };
                let _ = s.set_write_timeout(None);
                cw.write_msg(&mut s, hello).map_err(|e| OpenErr::Closed(e.to_string()))?;
                return Ok((s, cr, cw));
            }
            Err(e) => why = Some(e),
        }
    }
    Err(OpenErr::Closed(match why {
        Some((io::ErrorKind::ConnectionRefused, _)) => "The studio's server isn't running".into(),
        Some((io::ErrorKind::TimedOut, _)) => "No answer from the studio's server".into(),
        Some((_, e)) => format!("Can't connect: {e}"),
        None => "Can't connect".into(),
    }))
}

fn dial(addr: &str) -> Result<TcpStream, (io::ErrorKind, String)> {
    let addrs = addr.to_socket_addrs().map_err(|e| (io::ErrorKind::NotFound, format!("can't find {addr} ({e})")))?;
    let mut err = (io::ErrorKind::NotFound, format!("can't find {addr}"));
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(8)) {
            Ok(s) => return Ok(s),
            Err(e) => err = (e.kind(), e.to_string()),
        }
    }
    Err(err)
}

fn read_loop(stream: &mut TcpStream, mut cr: super::crypto::CipherReader, downloads: &Downloads, received: &AtomicU64, tell: &Teller) -> Event {
    let mut r = BufReader::with_capacity(512 * 1024, stream);
    loop {
        match cr.read_frame(&mut r) {
            Ok(Frame::Chunk { key, offset, data }) => {
                received.fetch_add(data.len() as u64, Ordering::Relaxed);
                let mut dl = downloads.lock().unwrap();
                let Some(d) = dl.get_mut(&key) else { continue };
                if let Err(e) = write_piece(d, offset, &data) {
                    dl.remove(&key);
                    tell.send(Event::DownloadFailed { key, reason: e.to_string() });
                }
            }
            Ok(Frame::Msg(Msg::DownloadDone { key })) => {
                let Some(d) = downloads.lock().unwrap().remove(&key) else { continue };
                let tell = tell.clone();
                // Checking a big file takes a moment: changes keep coming in meanwhile.
                std::thread::spawn(move || {
                    tell.send(match finish(d, &key) {
                        Ok(path) => Event::Downloaded { key, path },
                        Err(e) => Event::DownloadFailed { key, reason: e.to_string() },
                    });
                });
            }
            Ok(Frame::Msg(Msg::DownloadFailed { key, reason })) => {
                downloads.lock().unwrap().remove(&key);
                tell.send(Event::DownloadFailed { key, reason });
            }
            Ok(Frame::Msg(Msg::Refused { reason, kind })) => return Event::Refused { reason, kind },
            Ok(Frame::Msg(Msg::Ping)) => {}
            Ok(Frame::Msg(m)) => tell.send(Event::Msg(m)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Event::Closed("The studio's server closed the connection".into()),
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Event::Closed("No answer from the studio's server for 20 s".into());
            }
            Err(e) => return Event::Closed(format!("Connection lost ({e})")),
        }
    }
}

fn write_piece(d: &mut Download, offset: u64, data: &[u8]) -> io::Result<()> {
    // Reject non-contiguous jumps (prevents sparse-file bombs) and oversized downloads.
    let end = offset.checked_add(data.len() as u64).ok_or_else(|| io::Error::other("download offset overflow"))?;
    if offset > d.written || end > MAX_DOWNLOAD_SIZE {
        return Err(io::Error::other("bad download offset or size"));
    }
    if d.file.is_none() {
        if let Some(dir) = d.part.parent() {
            std::fs::create_dir_all(dir)?;
        }
        d.file = Some(File::options().create(true).write(true).truncate(false).open(&d.part)?);
    }
    let f = d.file.as_mut().expect("just opened");
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(data)?;
    d.written = d.written.max(end);
    Ok(())
}

/// Check a finished download and give it its name (allowlisted media extension only).
fn finish(d: Download, key: &str) -> io::Result<PathBuf> {
    static NAMING: Mutex<()> = Mutex::new(());
    match d.file {
        Some(f) => f.sync_all()?,
        None if d.part.exists() => {} // it was complete before
        None => {
            std::fs::create_dir_all(d.part.parent().unwrap_or(&d.folder))?;
            File::create(&d.part)?; // an empty file
        }
    }
    if !super::check_hash(&d.part, key)? {
        let _ = std::fs::remove_file(&d.part);
        return Err(io::Error::other("it arrived damaged"));
    }
    let _one_at_a_time = NAMING.lock().unwrap();
    let safe = super::safe_media_name(&d.name, &d.kind);
    let dest = super::unique_path(&d.folder, &safe);
    std::fs::rename(&d.part, &dest)?;
    Ok(dest)
}

fn upload(bulk: &Sender<Vec<u8>>, key: String, src: UploadSrc, from: u64) {
    let piece = |pos: u64, data: &[u8]| bulk.send(proto::encode_chunk(&key, pos, data)).is_ok();
    let sent = match src {
        UploadSrc::Bytes(b) => b
            .chunks(CHUNK)
            .enumerate()
            .map(|(i, c)| ((i * CHUNK) as u64, c))
            .filter(|(pos, c)| pos + c.len() as u64 > from)
            .all(|(pos, c)| {
                let skip = from.saturating_sub(pos) as usize;
                piece(pos + skip as u64, &c[skip..])
            }),
        UploadSrc::File { path, offset, len } => {
            let r = (|| -> io::Result<bool> {
                let mut f = File::open(&path)?;
                let mut pos = from.min(len);
                f.seek(SeekFrom::Start(offset + pos))?;
                let mut buf = vec![0u8; CHUNK];
                while pos < len {
                    let n = (len - pos).min(CHUNK as u64) as usize;
                    f.read_exact(&mut buf[..n])?;
                    if !piece(pos, &buf[..n]) {
                        return Ok(false);
                    }
                    pos += n as u64;
                }
                Ok(true)
            })();
            r.unwrap_or_else(|e| {
                log::warn!("online: can't send {}: {e}", path.display());
                true // UploadDone: the server sees it's incomplete and looks for someone else
            })
        }
    };
    if sent {
        let _ = bulk.send(proto::encode_msg(&Msg::UploadDone { key }));
    }
}

#[cfg(test)]
mod tests {
    use super::super::proto::{ItemRec, LocalSrc, MediaInfo};
    use super::super::server::{self, Options, Server};
    use super::super::{random_u64, store};
    use super::*;
    use std::time::Instant;

    const CODE: &str = "K7Q2XM9P4T";

    struct Studio {
        dir: PathBuf,
        srv: Option<Server>,
        port: u16,
        keep: Duration,
    }

    impl Studio {
        fn new() -> Studio {
            Studio::keeping(server::KEEP_DELETED)
        }

        fn keeping(keep: Duration) -> Studio {
            let dir = std::env::temp_dir().join(format!("elmntl-online-{:016x}", random_u64()));
            let mut s = Studio { dir, srv: None, port: 0, keep };
            s.start();
            s
        }

        fn start(&mut self) {
            let o = || Options { root: self.dir.join("boards"), code: CODE.into(), port: self.port, token: "tok".into(), keep_deleted: self.keep, changed: Arc::new(|| {}) };
            // The port of a server that just stopped may take a moment to be free again.
            let end = Instant::now() + Duration::from_secs(10);
            let srv = loop {
                match server::start(o()) {
                    Ok(s) => break s,
                    Err(e) if Instant::now() > end => panic!("{e}"),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            };
            self.port = srv.port;
            self.srv = Some(srv);
        }

        fn stop(&mut self) {
            self.srv = None;
        }

        fn conn(&self, name: &str, local: bool, open: Option<&str>) -> Conn {
            self.conn_code(name, local, open, CODE)
        }

        fn conn_code(&self, name: &str, local: bool, open: Option<&str>, code: &str) -> Conn {
            let hello = Msg::Hello {
                version: proto::VERSION,
                code: code.into(),
                name: name.into(),
                local_token: local.then(|| "tok".into()),
                open: open.map(str::to_string),
                feats: proto::FEATS,
                look: Default::default(),
                member: None,
            };
            Conn::connect(Target { addr: format!("127.0.0.1:{}", self.port), find: false, lan: None }, hello, Arc::new(|| {}))
        }

        /// An app with its own key: `code` for the handshake (the link's, or the key), `member` to hand it over.
        fn conn_member(&self, name: &str, open: Option<&str>, code: &str, member: Option<&str>) -> Conn {
            let hello = Msg::Hello {
                version: proto::VERSION,
                code: code.into(),
                name: name.into(),
                local_token: None,
                open: open.map(str::to_string),
                feats: proto::FEATS,
                look: Default::default(),
                member: member.map(str::to_string),
            };
            Conn::connect(Target { addr: format!("127.0.0.1:{}", self.port), find: false, lan: None }, hello, Arc::new(|| {}))
        }

        /// A new board, made from the lobby like the app does.
        fn board(&self, name: &str) -> String {
            let l = self.conn("Host", true, None);
            l.send(&Msg::CreateBoard { name: name.into(), size: 0 });
            let Msg::Created { id, .. } = msg(&l, |m| matches!(m, Msg::Created { .. })) else { unreachable!() };
            id
        }

        fn open_code(&self, name: &str, board: &str, code: &str) -> (Conn, Vec<ItemRec>, Vec<MediaInfo>) {
            let c = self.conn_code(name, false, Some(board), code);
            let Msg::Welcome { items, media, .. } = msg(&c, |m| matches!(m, Msg::Welcome { .. })) else { unreachable!() };
            (c, items, media)
        }

        fn open(&self, name: &str, local: bool, board: &str) -> (Conn, Vec<ItemRec>, Vec<MediaInfo>) {
            let c = self.conn(name, local, Some(board));
            let Msg::Welcome { items, media, .. } = msg(&c, |m| matches!(m, Msg::Welcome { .. })) else { unreachable!() };
            (c, items, media)
        }
    }

    impl Drop for Studio {
        fn drop(&mut self) {
            self.srv = None;
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn event(c: &Conn, mut f: impl FnMut(&Event) -> bool) -> Event {
        let end = Instant::now() + Duration::from_secs(15);
        let mut seen = Vec::new();
        loop {
            let e = match c.events.recv_deadline(end) {
                Ok(e) => e,
                Err(why) => panic!("{why}; got only {seen:?}"),
            };
            if f(&e) {
                return e;
            }
            seen.push(format!("{e:.300?}"));
        }
    }

    fn msg(c: &Conn, f: impl Fn(&Msg) -> bool) -> Msg {
        match event(c, |e| matches!(e, Event::Msg(m) if f(m))) {
            Event::Msg(m) => m,
            _ => unreachable!(),
        }
    }

    fn refusal(c: &Conn) -> RefuseKind {
        match event(c, |e| matches!(e, Event::Refused { .. })) {
            Event::Refused { kind, .. } => kind,
            _ => unreachable!(),
        }
    }

    fn data(len: usize) -> (Vec<u8>, String) {
        let b: Vec<u8> = (0..len).map(|i| (i % 251) as u8 ^ (i / 1000) as u8).collect();
        let key = blake3::hash(&b).to_hex().to_string();
        (b, key)
    }

    fn info(key: &str, name: &str, len: usize) -> MediaInfo {
        MediaInfo { key: key.into(), name: name.into(), kind: "video".into(), ext: "mp4".into(), size: len as u64, ready: false }
    }

    fn item(id: u64, key: Option<&str>) -> ItemRec {
        ItemRec { id, media: key.map(str::to_string), x: 1.0, y: 2.0, w: 3.0, h: 4.0, color: None, note: None, crop: None, stroke: None, comment: None, links: None }
    }

    fn ops(seq: u64, upserts: Vec<ItemRec>) -> Msg {
        Msg::Ops { seq, upserts, removes: vec![], order: None }
    }

    /// The everyday case: the host puts a board in, a teammate opens it, both edit.
    #[test]
    fn host_and_teammate_sync() {
        let s = Studio::new();
        let lobby = s.conn("Max", false, None);
        msg(&lobby, |m| matches!(m, Msg::Boards { boards } if boards.is_empty()));
        let board = s.board("Finals");
        msg(&lobby, |m| matches!(m, Msg::Boards { boards } if boards.len() == 1 && boards[0].name == "Finals"));

        // A clip from inside the host's .elmb is copied into the server's folder.
        let (bytes, key) = data(CHUNK * 2 + 123);
        let elmb = s.dir.join("old.elmb");
        std::fs::write(&elmb, [&[1u8; 10][..], &bytes[..], &[2u8; 10][..]].concat()).unwrap();
        let (host, _, _) = s.open("Host", true, &board);
        let local = Some(LocalSrc { path: elmb.clone(), offset: 10, len: bytes.len() as u64 });
        host.send(&Msg::AddMedia { media: info(&key, "clip.mp4", 0), local });
        host.send(&ops(1, vec![item(5, Some(&key))]));
        let Msg::MediaReady { path: Some(p), .. } = msg(&host, |m| matches!(m, Msg::MediaReady { .. })) else { panic!() };
        assert!(p.starts_with(s.dir.join("boards")) && std::fs::read(&p).unwrap() == bytes);
        std::fs::remove_file(elmb).unwrap(); // not needed any more

        let (max, items, media) = s.open("Max", false, &board);
        assert_eq!(items, vec![item(5, Some(&key))]);
        assert!(media[0].ready && media[0].size == bytes.len() as u64);
        msg(&lobby, |m| matches!(m, Msg::Boards { boards } if boards[0].people == ["Host", "Max"]));
        max.download(&key, &s.dir.join("max"), &media[0].name, &media[0].kind);
        let Event::Downloaded { path, .. } = event(&max, |e| matches!(e, Event::Downloaded { .. } | Event::DownloadFailed { .. })) else { panic!() };
        assert!(std::fs::read(&path).unwrap() == bytes && path.ends_with("clip.mp4"));

        let moved = ItemRec { x: 100.0, ..items[0].clone() };
        max.send(&ops(1, vec![moved.clone()]));
        let Msg::Remote { upserts, .. } = msg(&host, |m| matches!(m, Msg::Remote { .. })) else { panic!() };
        assert_eq!(upserts, vec![moved]);

        // A teammate's picture goes the other way; teammates never learn the server's paths.
        let (pic, pkey) = data(3);
        max.send(&Msg::AddMedia { media: info(&pkey, "pic.png", 3), local: Some(LocalSrc { path: "C:/secret.txt".into(), offset: 0, len: 3 }) });
        msg(&max, |m| matches!(m, Msg::NeedMedia { from: 0, .. }));
        max.upload(pkey.clone(), UploadSrc::Bytes(Arc::new(pic.clone())), 0);
        let Msg::MediaReady { path: Some(p), .. } = msg(&host, |m| matches!(m, Msg::MediaReady { key, .. } if *key == pkey)) else { panic!() };
        assert_eq!(std::fs::read(p).unwrap(), pic);
        assert!(matches!(msg(&max, |m| matches!(m, Msg::MediaReady { .. })), Msg::MediaReady { path: None, .. }));

        max.send(&Msg::Cursor { pos: Some([1.0, 2.0]), view: Some([0.0, 0.0, 800.0, 600.0]) });
        msg(&host, |m| matches!(m, Msg::PeerCursor { view: Some([_, _, 800.0, 600.0]), .. }));
        drop(max);
        msg(&host, |m| matches!(m, Msg::PeerLeft { .. }));
    }

    /// A new name, colour or cursor gets to those who are there and those who come later; an
    /// app from before that isn't told (it would hang up).
    /// A board's own code opens just that board; a new one shuts the old one out.
    #[test]
    fn guests_see_only_their_board() {
        let mut s = Studio::new();
        let (a, b) = (s.board("A"), s.board("B"));
        let (h, _, _) = s.open("Host", false, &a);
        h.send(&Msg::MakeInvite { new: false });
        let Msg::Invite { code } = msg(&h, |m| matches!(m, Msg::Invite { .. })) else { unreachable!() };
        assert_ne!(code, CODE);
        h.send(&Msg::MakeInvite { new: false });
        let Msg::Invite { code: again } = msg(&h, |m| matches!(m, Msg::Invite { .. })) else { unreachable!() };
        assert_eq!(again, code, "the same link until a new one is asked for");

        let lobby = s.conn_code("Guest", false, None, &code);
        let Msg::Boards { boards } = msg(&lobby, |m| matches!(m, Msg::Boards { .. })) else { unreachable!() };
        assert_eq!(boards.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), [a.as_str()]);
        assert_eq!(refusal(&s.conn_code("Guest", false, Some(&b), &code)), RefuseKind::Gone);
        let g = s.conn_code("Guest", true, Some(&a), &code); // (a guest is never "this PC")
        msg(&g, |m| matches!(m, Msg::Welcome { .. }));
        g.send(&Msg::MakeInvite { new: true }); // guests can't make links
        msg(&h, |m| matches!(m, Msg::PeerJoined { .. }));

        // The studio's link changes: guests stay.
        s.srv.as_ref().unwrap().set_code("NEWCODE234".into());
        assert_eq!(refusal(&h), RefuseKind::Code);
        let (h, _, _) = s.open_code("Host", &a, "NEWCODE234");
        h.send(&Msg::MakeInvite { new: true });
        let Msg::Invite { code: fresh } = msg(&h, |m| matches!(m, Msg::Invite { .. })) else { unreachable!() };
        assert_ne!(fresh, code);
        assert_eq!(refusal(&g), RefuseKind::Code, "the old link stops working");
        assert_eq!(refusal(&s.conn_code("Guest", false, Some(&a), &code)), RefuseKind::Code);
        // ... also after a restart.
        s.stop();
        s.start();
        assert_eq!(refusal(&s.conn_code("Guest", false, Some(&a), &code)), RefuseKind::Code);
        let g = s.conn_code("Guest", false, Some(&a), &fresh);
        msg(&g, |m| matches!(m, Msg::Welcome { .. }));
    }

    #[test]
    fn members_have_their_own_key() {
        let mut s = Studio::new();
        let a = s.board("A");
        let (key, other) = ("MEMBERKEY23456789ABC", "OTHERKEY23456789ABCD");
        let srv = |s: &Studio| s.srv.as_ref().unwrap().status();
        // Comes with the studio link and hands over its key: a member, told the link's code.
        let m = s.conn_member("Mia", None, CODE, Some(key));
        let Msg::Member { code } = msg(&m, |m| matches!(m, Msg::Member { .. })) else { unreachable!() };
        assert_eq!(code, CODE);
        let old = s.conn_member("Old", None, CODE, None); // (an app from before members)
        msg(&old, |m| matches!(m, Msg::Boards { .. }));
        let wait = |s: &Studio, f: &dyn Fn(&server::Status) -> bool| {
            let end = Instant::now() + Duration::from_secs(5);
            while !f(&srv(s)) {
                assert!(Instant::now() < end, "{:?}", srv(s).members);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait(&s, &|st| st.members.len() == 2);
        let mia = srv(&s).members.iter().find(|x| x.name == "Mia").cloned().unwrap();
        assert!(mia.online && mia.kind == server::MemberKind::Member);
        assert_eq!(srv(&s).members.iter().find(|x| x.name == "Old").map(|x| x.kind), Some(server::MemberKind::Older));
        // Its own key opens the door too; the studio link is reset: members stay (and learn the new code), others go.
        let k = s.conn_member("Mia", Some(&a), key, None);
        msg(&k, |m| matches!(m, Msg::Welcome { .. }));
        s.srv.as_ref().unwrap().set_code("NEWCODE234".into());
        assert_eq!(refusal(&old), RefuseKind::Code);
        let Msg::Member { code } = msg(&m, |m| matches!(m, Msg::Member { .. })) else { unreachable!() };
        assert_eq!(code, "NEWCODE234");
        // ... also after a restart (the test server has the first link again then).
        s.stop();
        s.start();
        let k = s.conn_member("Mia", Some(&a), key, None);
        msg(&k, |m| matches!(m, Msg::Welcome { .. }));
        let o = s.conn_member("Otto", None, CODE, Some(other));
        msg(&o, |m| matches!(m, Msg::Member { .. }));
        // Removed: sent away, the key doesn't open the door, nor does handing it over again with the link.
        wait(&s, &|st| st.members.iter().any(|x| x.name == "Mia" && x.online));
        s.srv.as_ref().unwrap().remove_member(&mia.id);
        assert_eq!(refusal(&k), RefuseKind::Code);
        assert_eq!(refusal(&s.conn_member("Mia", None, key, None)), RefuseKind::Code);
        let again = s.conn_member("Mia", None, CODE, Some(key));
        let Event::Refused { reason, .. } = event(&again, |e| matches!(e, Event::Refused { .. })) else { unreachable!() };
        assert!(reason.contains("removed"), "{reason}");
        wait(&s, &|st| st.members.iter().all(|x| x.name != "Mia"));
        let o2 = s.conn_member("Otto", None, other, None); // (the others are fine)
        msg(&o2, |m| matches!(m, Msg::Boards { .. }));
    }

    #[test]
    fn looks_reach_everyone() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (host, _, _) = s.open("Host", true, &board);
        let hello = Msg::Hello {
            version: proto::VERSION,
            code: CODE.into(),
            name: "Old".into(),
            local_token: None,
            open: Some(board.clone()),
            feats: proto::FEAT_FILES,
            look: Default::default(),
            member: None,
        };
        let old = Conn::connect(Target { addr: format!("127.0.0.1:{}", s.port), find: false, lan: None }, hello, Arc::new(|| {}));
        msg(&old, |m| matches!(m, Msg::Welcome { .. }));
        let (max, _, _) = s.open("Max", false, &board);
        let look = proto::Look { color: Some([1, 2, 3]), skin: Some("spark".into()), pet: Some("red-panda".into()) };
        max.send(&Msg::Me { name: "Maxim".into(), look: look.clone() });
        let Msg::PeerChanged { peer } = msg(&host, |m| matches!(m, Msg::PeerChanged { .. })) else { unreachable!() };
        assert_eq!((peer.name.as_str(), &peer.look), ("Maxim", &look));
        let late = s.conn("Late", false, Some(&board));
        let Msg::Welcome { peers, .. } = msg(&late, |m| matches!(m, Msg::Welcome { .. })) else { unreachable!() };
        assert!(peers.contains(&peer));
        // Strange cursor names and empty names aren't passed on.
        max.send(&Msg::Me { name: " ".into(), look: proto::Look { color: None, skin: Some("../x".into()), pet: Some("C:\\x".into()) } });
        let Msg::PeerChanged { peer } = msg(&host, |m| matches!(m, Msg::PeerChanged { .. })) else { unreachable!() };
        assert_eq!((peer.name.as_str(), peer.look), ("Maxim", proto::Look::default()));
        max.send(&Msg::Cursor { pos: None, view: None });
        msg(&old, |m| {
            assert!(!matches!(m, Msg::PeerChanged { .. }));
            matches!(m, Msg::PeerCursor { .. })
        });
    }

    #[test]
    fn changes_are_saved_and_survive_a_restart() {
        let mut s = Studio::new();
        let board = s.board("Finals");
        let (c, _, _) = s.open("Max", false, &board);
        let t = Instant::now();
        c.send(&ops(1, vec![item(5, None)]));
        c.send(&ops(2, vec![item(6, None)]));
        msg(&c, |m| matches!(m, Msg::Saved { seq: 2 }));
        assert!(t.elapsed() < Duration::from_secs(2), "on disk within 2 s");
        let on_disk = store::load_all(&s.dir.join("boards"));
        assert_eq!(on_disk[0].items.len(), 2, "\"Saved\" means it's really there");
        s.stop();
        event(&c, |e| matches!(e, Event::Closed(_)));
        s.start();
        let (_c, items, _) = s.open("Max", false, &board);
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn downloads_continue() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(CHUNK * 5 + 77);
        let (host, _, _) = s.open("Host", true, &board);
        std::fs::write(s.dir.join("a.mp4"), &bytes).unwrap();
        host.send(&Msg::AddMedia { media: info(&key, "a.mp4", 0), local: Some(LocalSrc { path: s.dir.join("a.mp4"), offset: 0, len: bytes.len() as u64 }) });
        msg(&host, |m| matches!(m, Msg::MediaReady { .. }));

        let folder = s.dir.join("max");
        let part = store::part_path(&folder, &key);
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes[..CHUNK + 1000]).unwrap(); // an earlier connection got this far
        let (max, _, _) = s.open("Max", false, &board);
        max.download(&key, &folder, "a.mp4", "video");
        let Event::Downloaded { path, .. } = event(&max, |e| matches!(e, Event::Downloaded { .. } | Event::DownloadFailed { .. })) else { panic!() };
        assert!(std::fs::read(path).unwrap() == bytes);
        assert_eq!(max.received.load(Ordering::Relaxed), (bytes.len() - CHUNK - 1000) as u64, "only the rest was sent");

        // A damaged start is noticed, thrown away, and the next try works.
        std::fs::write(&part, b"rubbish").unwrap();
        max.download(&key, &folder, "a.mp4", "video");
        assert!(matches!(event(&max, |e| matches!(e, Event::Downloaded { .. } | Event::DownloadFailed { .. })), Event::DownloadFailed { .. }));
        max.download(&key, &folder, "a.mp4", "video");
        let Event::Downloaded { path, .. } = event(&max, |e| matches!(e, Event::Downloaded { .. } | Event::DownloadFailed { .. })) else { panic!() };
        assert!(path.ends_with("a (2).mp4"), "doesn't replace the first one");
    }

    /// Files of deleted items aren't sent to people who open the board; an undo brings them.
    #[test]
    fn deleted_items_files_are_not_sent() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(1000);
        let (anna, _, _) = s.open("Anna", false, &board);
        anna.send(&Msg::AddMedia { media: info(&key, "a.mp4", bytes.len()), local: None });
        msg(&anna, |m| matches!(m, Msg::NeedMedia { .. }));
        anna.upload(key.clone(), UploadSrc::Bytes(Arc::new(bytes)), 0);
        msg(&anna, |m| matches!(m, Msg::MediaReady { .. }));
        anna.send(&ops(1, vec![item(1, Some(&key)), item(2, None)]));
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 1 }));
        let (_old, _, media) = s.open("Old", false, &board);
        assert_eq!(media.len(), 1);

        anna.send(&Msg::Ops { seq: 2, upserts: vec![], removes: vec![1], order: None });
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 2 }));
        let (max, items, media) = s.open("Max", false, &board);
        assert!(items.len() == 1 && media.is_empty(), "nothing to download");

        anna.send(&ops(3, vec![item(1, Some(&key))])); // undo
        let mut order = Vec::new();
        event(&max, |e| {
            match e {
                Event::Msg(Msg::MediaAdded { media }) => order.push(format!("added {}", media.ready)),
                Event::Msg(Msg::MediaReady { .. }) => order.push("ready".into()),
                Event::Msg(Msg::Remote { .. }) => order.push("item".into()),
                _ => {}
            }
            order.last().is_some_and(|o| o == "item")
        });
        assert_eq!(order, ["added true", "ready", "item"], "the file is known before its item comes");
        let (_x, items, media) = s.open("Anton", false, &board);
        assert!(items.len() == 2 && media.len() == 1);
    }

    /// Delete an item and its file goes after a while, unless an undo was quicker.
    #[test]
    fn files_go_with_their_items() {
        let s = Studio::keeping(Duration::from_millis(1500));
        let board = s.board("Finals");
        let (a, key_a) = data(70_000);
        let (b, key_b) = data(1234);
        let (anna, _, _) = s.open("Anna", false, &board);
        for (bytes, key, name) in [(&a, &key_a, "a.mp4"), (&b, &key_b, "b.mp4")] {
            anna.send(&Msg::AddMedia { media: info(key, name, bytes.len()), local: None });
            msg(&anna, |m| matches!(m, Msg::NeedMedia { .. }));
            anna.upload(key.clone(), UploadSrc::Bytes(Arc::new(bytes.clone())), 0);
            msg(&anna, |m| matches!(m, Msg::MediaReady { .. }));
        }
        // a.mp4 is on the board twice: deleting one of them changes nothing.
        anna.send(&ops(1, vec![item(1, Some(&key_a)), item(2, Some(&key_b)), item(3, Some(&key_a))]));
        anna.send(&Msg::Ops { seq: 2, upserts: vec![], removes: vec![1, 2], order: None });
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 2 }));
        anna.send(&ops(3, vec![item(2, Some(&key_b))])); // undo
        std::thread::sleep(Duration::from_millis(2500));
        let left = || s.srv.as_ref().unwrap().status().boards[0].bytes;
        assert_eq!(left(), 71_234);
        anna.send(&Msg::Ops { seq: 4, upserts: vec![], removes: vec![3], order: None });
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 4 }));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(left(), 71_234, "not at once");
        msg(&anna, |m| matches!(m, Msg::FilesGone { keys } if *keys == [key_a.clone()]));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(left(), 1234);
    }

    /// An app from before crops moves a cropped photo: it stays cropped.
    #[test]
    fn crops_survive_older_apps() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(1234);
        let (anna, _, _) = s.open("Anna", false, &board);
        anna.send(&Msg::AddMedia { media: info(&key, "a.png", bytes.len()), local: None });
        let crop = Some([0.25, 0.0, 1.0, 0.5]);
        anna.send(&ops(1, vec![ItemRec { crop, ..item(1, Some(&key)) }]));
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 1 }));
        let hello = Msg::Hello { version: proto::VERSION, code: CODE.into(), name: "Old".into(), local_token: None, open: Some(board.clone()), feats: proto::FEAT_FILES, look: Default::default(), member: None };
        let old = Conn::connect(Target { addr: format!("127.0.0.1:{}", s.port), find: false, lan: None }, hello, Arc::new(|| {}));
        msg(&old, |m| matches!(m, Msg::Welcome { .. }));
        old.send(&ops(1, vec![ItemRec { x: 50.0, ..item(1, Some(&key)) }]));
        msg(&anna, |m| matches!(m, Msg::Remote { upserts, .. } if upserts[0].x == 50.0 && upserts[0].crop == crop));
        anna.send(&ops(2, vec![item(1, Some(&key))])); // the new app takes the crop off
        msg(&old, |m| matches!(m, Msg::Remote { upserts, .. } if upserts[0].crop.is_none()));
    }

    /// Apps from before the pen never see strokes (they'd show them as frames), and a line they
    /// move anyway stays a line.
    #[test]
    fn strokes_skip_older_apps() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (anna, _, _) = s.open("Anna", false, &board);
        let stroke = Some(crate::draw::Stroke { w: 0.1, p: vec![0, 0, 65535, 65535], ..Default::default() });
        let line = ItemRec { stroke: stroke.clone(), ..item(1, None) };
        anna.send(&ops(1, vec![line.clone()]));
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 1 }));
        let hello = |name: &str, feats| Msg::Hello { version: proto::VERSION, code: CODE.into(), name: name.into(), local_token: None, open: Some(board.clone()), feats, look: Default::default(), member: None };
        let target = || Target { addr: format!("127.0.0.1:{}", s.port), find: false, lan: None };
        let old = Conn::connect(target(), hello("Old", proto::FEAT_FILES | proto::FEAT_CROP), Arc::new(|| {}));
        msg(&old, |m| matches!(m, Msg::Welcome { items, .. } if items.is_empty()));
        let new = Conn::connect(target(), hello("Max", proto::FEATS), Arc::new(|| {}));
        msg(&new, |m| matches!(m, Msg::Welcome { items, .. } if items.len() == 1 && items[0].stroke == stroke));
        // A new line and a note: the old app gets only the note.
        anna.send(&ops(2, vec![ItemRec { id: 2, ..line.clone() }, ItemRec { note: Some(proto::NoteRec { text: "hi".into(), size: 20.0, color: [255; 4] }), ..item(3, None) }]));
        msg(&old, |m| matches!(m, Msg::Remote { upserts, .. } if upserts.len() == 1 && upserts[0].id == 3));
        msg(&new, |m| matches!(m, Msg::Remote { upserts, .. } if upserts.len() == 2));
        // The old app sends the line back without it (it can't know it): it stays.
        old.send(&ops(1, vec![ItemRec { x: 50.0, color: Some([1.0; 3]), ..item(1, None) }]));
        msg(&anna, |m| matches!(m, Msg::Remote { upserts, .. } if upserts[0].x == 50.0 && upserts[0].stroke == stroke));
    }

    /// Quick clean: files of deleted items go at once, with people on the board, and an undo by
    /// someone who still has the file brings it back for everyone.
    #[test]
    fn unused_files_are_cleaned_on_request() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (a, key_a) = data(70_000);
        let (b, key_b) = data(1234);
        let (host, _, _) = s.open("Host", true, &board);
        let (anna, _, _) = s.open("Anna", false, &board);
        for (bytes, key, name) in [(&a, &key_a, "a.mp4"), (&b, &key_b, "b.mp4")] {
            anna.send(&Msg::AddMedia { media: info(key, name, bytes.len()), local: None });
            msg(&anna, |m| matches!(m, Msg::NeedMedia { .. }));
            anna.upload(key.clone(), UploadSrc::Bytes(Arc::new(bytes.clone())), 0);
            msg(&anna, |m| matches!(m, Msg::MediaReady { .. }));
        }
        anna.send(&ops(1, vec![item(1, Some(&key_a)), item(2, Some(&key_b))]));
        msg(&host, |m| matches!(m, Msg::Remote { .. }));
        let files = |c: &Conn| {
            c.send(&Msg::ListFiles);
            let Msg::Files { files, clean } = msg(c, |m| matches!(m, Msg::Files { .. })) else { unreachable!() };
            let mut v: Vec<_> = files.into_iter().map(|f| (f.name, f.size)).collect();
            v.sort();
            (v, clean)
        };
        let both = vec![("a.mp4".to_string(), 70_000), ("b.mp4".to_string(), 1234)];
        assert_eq!(files(&host), (both.clone(), true));

        // Everything is in use: nothing goes.
        host.send(&Msg::CleanFiles { key: None });
        msg(&host, |m| matches!(m, Msg::Cleaned { files: 0, bytes: 0, busy: 0 }));
        msg(&host, |m| matches!(m, Msg::Files { .. })); // (the list comes with the answer)
        assert_eq!(files(&host).0, both);

        anna.send(&Msg::Ops { seq: 2, upserts: vec![], removes: vec![1], order: None });
        msg(&host, |m| matches!(m, Msg::Remote { .. }));
        // Teammates can look, but the disk is the host's.
        anna.send(&Msg::CleanFiles { key: None });
        assert_eq!(files(&anna), (both, false));

        // An app from before this feature is on the board too.
        let hello =
            Msg::Hello { version: proto::VERSION, code: CODE.into(), name: "Old".into(), local_token: None, open: Some(board.clone()), feats: 0, look: Default::default(), member: None };
        let old = Conn::connect(Target { addr: format!("127.0.0.1:{}", s.port), find: false, lan: None }, hello, Arc::new(|| {}));
        msg(&old, |m| matches!(m, Msg::Welcome { .. }));
        host.send(&Msg::CleanFiles { key: None });
        msg(&host, |m| matches!(m, Msg::Cleaned { files: 1, bytes: 70_000, busy: 0 }));
        msg(&anna, |m| matches!(m, Msg::FilesGone { keys } if *keys == [key_a.clone()]));
        event(&old, |e| matches!(e, Event::Closed(_))); // it connects again by itself
        msg(&host, |m| matches!(m, Msg::Files { files, .. } if files.len() == 1));
        let media = std::fs::read_dir(s.dir.join("boards")).unwrap().flatten().next().unwrap().path().join("media");
        let there = || std::fs::read_dir(&media).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(there(), ["b.mp4"]);

        // Anna undoes the delete: her app offers the file again. Even if the item is first,
        // the others get it once its file is known.
        anna.send(&ops(3, vec![item(1, Some(&key_a))]));
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 3 }));
        anna.send(&Msg::AddMedia { media: info(&key_a, "a.mp4", a.len()), local: None });
        msg(&host, |m| matches!(m, Msg::MediaAdded { media } if media.key == key_a));
        msg(&host, |m| matches!(m, Msg::Remote { upserts, .. } if upserts.len() == 1 && upserts[0].id == 1));
        msg(&anna, |m| matches!(m, Msg::NeedMedia { from: 0, .. }));
        anna.upload(key_a.clone(), UploadSrc::Bytes(Arc::new(a)), 0);
        msg(&host, |m| matches!(m, Msg::MediaReady { path: Some(_), .. }));
        assert_eq!(there().len(), 2);

        // Quick clean in the server window, on a board that isn't shared (nobody is on it).
        anna.send(&Msg::Ops { seq: 4, upserts: vec![], removes: vec![2], order: None });
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 4 }));
        let srv = s.srv.as_ref().unwrap();
        let unused = |want: u64| {
            let end = Instant::now() + Duration::from_secs(5);
            while srv.status().boards[0].unused != want {
                assert!(Instant::now() < end, "{:?}", srv.status());
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        unused(1234);
        srv.set_shared(&board, false);
        srv.clean(&board);
        unused(0);
        assert_eq!((there(), srv.status().problem.clone()), (vec!["a.mp4".to_string()], None));
    }

    /// The uploader drops half way; a second person has the same file and finishes it.
    #[test]
    fn uploads_continue_by_anyone() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(CHUNK * 4 + 5);
        let (anna, _, _) = s.open("Anna", false, &board);
        let (max, _, _) = s.open("Max", false, &board);
        anna.send(&Msg::AddMedia { media: info(&key, "a.mp4", bytes.len()), local: None });
        msg(&anna, |m| matches!(m, Msg::NeedMedia { from: 0, .. }));
        let _ = anna.out.ctrl.send(proto::encode_chunk(&key, 0, &bytes[..CHUNK]));
        let _ = anna.out.ctrl.send(proto::encode_chunk(&key, CHUNK as u64, &bytes[CHUNK..CHUNK * 2]));
        anna.send(&ops(1, vec![]));
        msg(&anna, |m| matches!(m, Msg::Ack { seq: 1 })); // both pieces are in
        max.send(&Msg::AddMedia { media: info(&key, "a.mp4", bytes.len()), local: None }); // an offer
        max.send(&ops(1, vec![]));
        msg(&max, |m| matches!(m, Msg::Ack { seq: 1 }));
        drop(anna);
        let Msg::NeedMedia { from, .. } = msg(&max, |m| matches!(m, Msg::NeedMedia { .. })) else { panic!() };
        assert_eq!(from, CHUNK as u64 * 2);
        max.upload(key.clone(), UploadSrc::Bytes(Arc::new(bytes.clone())), from);
        msg(&max, |m| matches!(m, Msg::MediaReady { .. }));
        let b = &store::load_all(&s.dir.join("boards"))[0];
        assert!(std::fs::read(b.dir.join("media").join("a.mp4")).unwrap() == bytes);
    }

    /// Nobody else has it: the same person is asked to go on after a server restart.
    #[test]
    fn uploads_continue_after_a_server_restart() {
        let mut s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(CHUNK * 3);
        std::fs::write(s.dir.join("a.mp4"), &bytes).unwrap();
        let (max, _, _) = s.open("Max", false, &board);
        max.send(&Msg::AddMedia { media: info(&key, "a.mp4", bytes.len()), local: None });
        msg(&max, |m| matches!(m, Msg::NeedMedia { .. }));
        let _ = max.out.ctrl.send(proto::encode_chunk(&key, 0, &bytes[..CHUNK]));
        max.send(&ops(1, vec![item(1, Some(&key))]));
        msg(&max, |m| matches!(m, Msg::Saved { seq: 1 }));
        s.stop();
        s.start();
        let (max, items, media) = s.open("Max", false, &board);
        assert!(items.len() == 1 && !media[0].ready, "known, but not here yet");
        max.send(&Msg::AddMedia { media: media[0].clone(), local: None });
        let Msg::NeedMedia { from, .. } = msg(&max, |m| matches!(m, Msg::NeedMedia { .. })) else { panic!() };
        assert_eq!(from, CHUNK as u64);
        max.upload(key, UploadSrc::File { path: s.dir.join("a.mp4"), offset: 0, len: bytes.len() as u64 }, from);
        msg(&max, |m| matches!(m, Msg::MediaReady { .. }));
    }

    /// A file that changed on the uploader's disk isn't stored under the old fingerprint.
    #[test]
    fn wrong_content_is_refused() {
        let s = Studio::new();
        let board = s.board("Finals");
        let (bytes, key) = data(5000);
        let (max, _, _) = s.open("Max", false, &board);
        max.send(&Msg::AddMedia { media: info(&key, "a.mp4", 5000), local: None });
        msg(&max, |m| matches!(m, Msg::NeedMedia { .. }));
        max.upload(key.clone(), UploadSrc::Bytes(Arc::new(vec![0; 5000])), 0);
        msg(&max, |m| matches!(m, Msg::MediaFailed { .. }));
        max.send(&Msg::AddMedia { media: info(&key, "a.mp4", 5000), local: None });
        msg(&max, |m| matches!(m, Msg::NeedMedia { from: 0, .. }));
        max.upload(key.clone(), UploadSrc::Bytes(Arc::new(bytes)), 0);
        msg(&max, |m| matches!(m, Msg::MediaReady { .. }));
        // Names that aren't fingerprints are ignored.
        max.send(&Msg::AddMedia { media: info("../../evil", "x", 1), local: None });
        max.send(&ops(1, vec![item(1, Some(&key))]));
        msg(&max, |m| matches!(m, Msg::Saved { .. })); // (the status is refreshed by then)
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.srv.as_ref().unwrap().status().boards[0].files, 1);
    }

    #[test]
    fn refusals_say_why() {
        let s = Studio::new();
        let board = s.board("Finals");
        assert_eq!(refusal(&s.conn_code("X", false, None, "AAAAAAAAAA")), RefuseKind::Code);
        assert_eq!(refusal(&s.conn("X", false, Some("nope"))), RefuseKind::Gone);

        let (max, _, _) = s.open("Max", false, &board);
        let srv = s.srv.as_ref().unwrap();
        srv.set_shared(&board, false);
        assert_eq!(refusal(&max), RefuseKind::Gone);
        assert_eq!(refusal(&s.conn("Max", false, Some(&board))), RefuseKind::Gone);
        srv.set_shared(&board, true);
        let (max, _, _) = s.open("Max", false, &board);

        // Archived: not shared either; sharing it takes it out of the archive.
        srv.set_archived(&board, true);
        assert_eq!(refusal(&max), RefuseKind::Gone);
        assert_eq!(refusal(&s.conn("Max", false, Some(&board))), RefuseKind::Gone);
        std::thread::sleep(Duration::from_millis(300));
        let b = srv.status().boards[0].clone();
        assert!(b.archived && !b.shared);
        srv.set_shared(&board, true);
        let (max, _, _) = s.open("Max", false, &board);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!srv.status().boards[0].archived);

        // Deleted, also with someone on it: they're told, and its folder is gone.
        let other = s.board("Old one");
        let (anna, _, _) = s.open("Anna", false, &other);
        srv.delete(&other);
        assert_eq!(refusal(&anna), RefuseKind::Gone);
        assert_eq!(refusal(&s.conn("Anna", false, Some(&other))), RefuseKind::Gone);
        std::thread::sleep(Duration::from_millis(500));
        let st = srv.status();
        assert_eq!((st.boards.len(), st.boards[0].id == board, st.problem), (1, true, None));

        srv.set_code("BBBBBBBBBB".into());
        assert_eq!(refusal(&max), RefuseKind::Code);
        let again = s.conn_code("Max", false, None, "bbbbbbbbbb");
        msg(&again, |m| matches!(m, Msg::Boards { .. }));
        // Only the server's own PC can put boards in.
        again.send(&Msg::CreateBoard { name: "Mine".into(), size: 0 });
        again.send(&Msg::Ping);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(srv.status().boards.len(), 1);
    }
}
