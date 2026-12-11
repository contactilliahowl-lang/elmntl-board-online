//! One app's connection to the host (guests, and the host's own app over localhost).
//! Connects on a background thread; everything the host says arrives as `Event`s. Media
//! downloads are written straight to disk by the reader thread (never held in memory).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use super::proto::{self, CHUNK, Frame, Msg};
use super::{Outbox, outbox, spawn_writer};

pub enum Event {
    Msg(Msg),
    /// A requested media file is complete on disk.
    Downloaded { key: String, path: PathBuf },
    DownloadFailed { key: String, reason: String },
    /// Connection ended (or never started). Text for the user.
    Closed(String),
}

pub enum UploadSrc {
    /// A file, or a byte range of one (media inside an .elmb).
    File { path: PathBuf, offset: u64, len: u64 },
    Bytes(Arc<Vec<u8>>),
}

struct Download {
    dest: PathBuf,
    part: PathBuf,
    file: Option<File>,
}

pub struct Conn {
    pub events: Receiver<Event>,
    out: Outbox,
    downloads: Arc<Mutex<HashMap<String, Download>>>,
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
    /// Start connecting to `addr` ("host:port"); `wake` is called whenever an event arrives.
    pub fn connect(addr: String, hello: Msg, wake: Arc<dyn Fn() + Send + Sync>) -> Conn {
        let (ev_tx, events) = crossbeam_channel::unbounded();
        let (out, out_rx) = outbox();
        let downloads: Arc<Mutex<HashMap<String, Download>>> = Arc::default();
        let stream_slot: Arc<Mutex<Option<TcpStream>>> = Arc::default();
        let received = Arc::new(AtomicU64::new(0));
        let conn = Conn { events, out, downloads: downloads.clone(), stream: stream_slot.clone(), received: received.clone() };
        std::thread::Builder::new()
            .name("online-client".into())
            .spawn(move || {
                let send = |e: Event| {
                    let _ = ev_tx.send(e);
                    wake();
                };
                let mut stream = match open(&addr, &hello) {
                    Ok(s) => s,
                    Err(e) => {
                        send(Event::Closed(e));
                        return;
                    }
                };
                match (stream.try_clone(), stream.try_clone()) {
                    (Ok(w), Ok(keep)) => {
                        spawn_writer(w, out_rx);
                        *stream_slot.lock().unwrap() = Some(keep);
                    }
                    _ => {
                        send(Event::Closed("connection failed".into()));
                        return;
                    }
                }
                let reason = read_loop(&mut stream, &downloads, &received, &send);
                for (_, d) in downloads.lock().unwrap().drain() {
                    drop(d.file);
                    let _ = std::fs::remove_file(&d.part);
                }
                send(Event::Closed(reason));
            })
            .expect("spawn thread");
        conn
    }

    pub fn send(&self, m: &Msg) {
        self.out.send(m);
    }

    /// Ask the host for a media file; it's written to `dest` (via `dest.part`).
    pub fn download(&self, key: &str, dest: PathBuf) {
        let mut part = dest.clone().into_os_string();
        part.push(".part");
        self.downloads.lock().unwrap().insert(key.to_string(), Download { dest, part: part.into(), file: None });
        self.send(&Msg::GetMedia { key: key.to_string() });
    }

    /// Send our media file to the host, piece by piece, on a background thread.
    pub fn upload(&self, key: String, src: UploadSrc) {
        let bulk = self.out.bulk.clone();
        std::thread::spawn(move || {
            let sent = match src {
                UploadSrc::File { path, offset, len } => send_range(&bulk, &key, &path, offset, len),
                UploadSrc::Bytes(b) => b.chunks(CHUNK).enumerate().all(|(i, c)| {
                    bulk.send(proto::encode_chunk(&key, (i * CHUNK) as u64, c)).is_ok()
                }),
            };
            if sent {
                let _ = bulk.send(proto::encode_msg(&Msg::UploadDone { key }));
            }
        });
    }
}

fn open(addr: &str, hello: &Msg) -> Result<TcpStream, String> {
    let addrs: Vec<_> = addr.to_socket_addrs().map_err(|e| format!("Can't find {addr}: {e}"))?.collect();
    let mut last = format!("Can't find {addr}");
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(6)) {
            Ok(mut s) => {
                let _ = s.set_nodelay(true);
                proto::write_msg(&mut s, hello).map_err(|e| e.to_string())?;
                return Ok(s);
            }
            Err(e) => {
                last = match e.kind() {
                    io::ErrorKind::TimedOut => format!("No answer from {addr} (is the host online? Same network or Tailscale?)"),
                    io::ErrorKind::ConnectionRefused => format!("{addr} isn't hosting a board right now"),
                    _ => format!("Can't connect to {addr}: {e}"),
                }
            }
        }
    }
    Err(last)
}

fn read_loop(
    stream: &mut TcpStream,
    downloads: &Mutex<HashMap<String, Download>>,
    received: &AtomicU64,
    send: &dyn Fn(Event),
) -> String {
    let mut r = BufReader::with_capacity(512 * 1024, stream);
    loop {
        match proto::read_frame(&mut r) {
            Ok(Frame::Chunk { key, offset, data }) => {
                received.fetch_add(data.len() as u64, Ordering::Relaxed);
                let mut dl = downloads.lock().unwrap();
                let Some(d) = dl.get_mut(&key) else { continue };
                let ok = (|| -> io::Result<()> {
                    if d.file.is_none() {
                        if let Some(dir) = d.part.parent() {
                            std::fs::create_dir_all(dir)?;
                        }
                        d.file = Some(File::create(&d.part)?);
                    }
                    let f = d.file.as_mut().expect("just opened");
                    f.seek(SeekFrom::Start(offset))?;
                    f.write_all(&data)
                })();
                if let Err(e) = ok {
                    let d = dl.remove(&key).expect("present");
                    drop(d.file);
                    let _ = std::fs::remove_file(&d.part);
                    send(Event::DownloadFailed { key, reason: e.to_string() });
                }
            }
            Ok(Frame::Msg(Msg::DownloadDone { key })) => {
                let Some(d) = downloads.lock().unwrap().remove(&key) else { continue };
                let result = (|| -> io::Result<()> {
                    match d.file {
                        Some(f) => f.sync_all()?,
                        None => drop(File::create(&d.part)?), // empty file
                    }
                    std::fs::rename(&d.part, &d.dest)
                })();
                send(match result {
                    Ok(()) => Event::Downloaded { key, path: d.dest },
                    Err(e) => Event::DownloadFailed { key, reason: e.to_string() },
                });
            }
            Ok(Frame::Msg(Msg::DownloadFailed { key, reason })) => {
                if let Some(d) = downloads.lock().unwrap().remove(&key) {
                    drop(d.file);
                    let _ = std::fs::remove_file(&d.part);
                }
                send(Event::DownloadFailed { key, reason });
            }
            Ok(Frame::Msg(Msg::Refused { reason })) => return reason,
            Ok(Frame::Msg(m)) => send(Event::Msg(m)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return "The host closed the board".into(),
            Err(_) => return "Connection to the host lost".into(),
        }
    }
}

fn send_range(bulk: &Sender<Vec<u8>>, key: &str, path: &std::path::Path, offset: u64, len: u64) -> bool {
    let r = (|| -> io::Result<bool> {
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; CHUNK];
        let mut pos = 0u64;
        while pos < len {
            let n = (len - pos).min(CHUNK as u64) as usize;
            f.read_exact(&mut buf[..n])?;
            if bulk.send(proto::encode_chunk(key, pos, &buf[..n])).is_err() {
                return Ok(false);
            }
            pos += n as u64;
        }
        Ok(true)
    })();
    match r {
        Ok(ok) => ok,
        Err(e) => {
            log::warn!("online: upload of {} failed: {e}", path.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::proto::{ItemRec, MediaInfo};
    use super::*;

    fn wait(c: &Conn, mut f: impl FnMut(&Event) -> bool) -> Event {
        loop {
            let e = c.events.recv_timeout(Duration::from_secs(10)).expect("event in time");
            if f(&e) {
                return e;
            }
        }
    }

    fn hello(code: &str, name: &str, token: Option<String>) -> Msg {
        Msg::Hello { version: proto::VERSION, code: code.into(), name: name.into(), local_token: token }
    }

    /// Host + guest through a real server on localhost: edits relay both ways, a guest's
    /// upload lands in the host's media folder, the host's local file streams to the guest.
    #[test]
    fn host_and_guest_sync() {
        let dir = std::env::temp_dir().join(format!("elmntl-online-test-{}", super::super::random_u64()));
        let srv = super::super::server::start("Test board".into(), dir.join("host media"), "K7Q2X".into()).unwrap();
        let addr = format!("127.0.0.1:{}", srv.port);
        let nop: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});

        let host = Conn::connect(addr.clone(), hello("K7Q2X", "Host", Some(srv.token.clone())), nop.clone());
        let Event::Msg(Msg::Welcome { peer: hp, .. }) = wait(&host, |e| matches!(e, Event::Msg(Msg::Welcome { .. }))) else { panic!() };

        // Host shares a local file + an item using it.
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.bin");
        let bytes: Vec<u8> = (0..(CHUNK * 2 + 123)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&clip, &bytes).unwrap();
        let info = MediaInfo { key: "1-1".into(), name: "clip.bin".into(), kind: "video".into(), ext: "bin".into(), size: 0, ready: false };
        host.send(&Msg::AddMedia { media: info, local: Some(proto::LocalSrc { path: clip.clone(), offset: 0, len: bytes.len() as u64 }) });
        let item = ItemRec { id: 5, media: Some("1-1".into()), x: 1.0, y: 2.0, w: 3.0, h: 4.0, color: None, note: None };
        host.send(&Msg::Ops { seq: 1, upserts: vec![item.clone()], removes: vec![], order: None });
        wait(&host, |e| matches!(e, Event::Msg(Msg::Ack { seq: 1 })));
        host.send(&Msg::HostReady);

        // Wrong code is refused.
        let bad = Conn::connect(addr.clone(), hello("NOPE1", "X", None), nop.clone());
        assert!(matches!(wait(&bad, |e| matches!(e, Event::Closed(_))), Event::Closed(r) if r.contains("Wrong invite")));

        let guest = Conn::connect(addr.clone(), hello("k7q2x", "Guest", None), nop.clone());
        let Event::Msg(Msg::Welcome { items, media, peers, .. }) = wait(&guest, |e| matches!(e, Event::Msg(Msg::Welcome { .. }))) else { panic!() };
        assert_eq!(items, vec![item]);
        assert!(media[0].ready && media[0].size == bytes.len() as u64);
        assert_eq!(peers.len(), 1);
        wait(&host, |e| matches!(e, Event::Msg(Msg::PeerJoined { .. })));

        // Guest downloads the clip.
        let dest = dir.join("guest").join("clip.bin");
        guest.download("1-1", dest.clone());
        let Event::Downloaded { path, .. } = wait(&guest, |e| matches!(e, Event::Downloaded { .. } | Event::DownloadFailed { .. })) else { panic!() };
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        // Guest moves the item; host sees it.
        let moved = ItemRec { x: 100.0, ..items[0].clone() };
        guest.send(&Msg::Ops { seq: 1, upserts: vec![moved.clone()], removes: vec![], order: None });
        let Event::Msg(Msg::Remote { upserts, .. }) = wait(&host, |e| matches!(e, Event::Msg(Msg::Remote { .. }))) else { panic!() };
        assert_eq!(upserts, vec![moved]);

        // Guest uploads a picture; the host's app gets the stored path.
        let info = MediaInfo { key: "2-1".into(), name: "pic.png".into(), kind: "image".into(), ext: "png".into(), size: 3, ready: false };
        guest.send(&Msg::AddMedia { media: info, local: None });
        guest.upload("2-1".into(), UploadSrc::Bytes(Arc::new(vec![1, 2, 3])));
        let Event::Msg(Msg::MediaReady { path: Some(p), .. }) = wait(&host, |e| matches!(e, Event::Msg(Msg::MediaReady { .. }))) else { panic!() };
        assert_eq!(std::fs::read(&p).unwrap(), vec![1, 2, 3]);
        assert!(p.starts_with(dir.join("host media")));

        // Cursor relays; host leaving tells the guest.
        guest.send(&Msg::Cursor { pos: Some([1.0, 2.0]) });
        wait(&host, |e| matches!(e, Event::Msg(Msg::PeerCursor { peer, .. }) if *peer != hp));
        drop(srv);
        wait(&guest, |e| matches!(e, Event::Closed(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
