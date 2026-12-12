//! Working on boards together, live (like Figma): the board server (`server`, its own process,
//! see `server_app.rs`) keeps the shared boards on disk (`store`), everyone's app connects to
//! it (`client`, the host's own app too). `proto` is what they say to each other, `net` the
//! address helpers. The app side lives in `app/sync.rs` and `app/studio.rs`.

pub mod client;
pub mod net;
pub mod proto;
pub mod server;
pub mod store;

use std::io::{BufWriter, Write};
use std::net::{IpAddr, TcpStream, UdpSocket};

use crossbeam_channel::{Receiver, Sender, TryRecvError};

/// Frames waiting to be written to one connection. `ctrl` (board changes, cursors) always
/// goes first; `bulk` (media pieces) fills the gaps and is bounded, so a big file never sits
/// in memory and cursors stay live while clips transfer.
#[derive(Clone)]
pub struct Outbox {
    pub ctrl: Sender<Vec<u8>>,
    pub bulk: Sender<Vec<u8>>,
}

pub struct OutboxRx {
    ctrl: Receiver<Vec<u8>>,
    bulk: Receiver<Vec<u8>>,
}

pub fn outbox() -> (Outbox, OutboxRx) {
    let (ctrl, ctrl_rx) = crossbeam_channel::unbounded();
    let (bulk, bulk_rx) = crossbeam_channel::bounded(8);
    (Outbox { ctrl, bulk }, OutboxRx { ctrl: ctrl_rx, bulk: bulk_rx })
}

impl Outbox {
    pub fn send(&self, m: &proto::Msg) {
        let _ = self.ctrl.send(proto::encode_msg(m));
    }
}

/// Writes queued frames to the stream until the outbox is dropped or the connection breaks.
pub fn spawn_writer(stream: TcpStream, rx: OutboxRx) {
    std::thread::spawn(move || {
        let shutdown = stream.try_clone().ok();
        let mut w = BufWriter::with_capacity(512 * 1024, stream);
        loop {
            let frame = match rx.ctrl.try_recv() {
                Ok(f) => f,
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => match rx.bulk.try_recv() {
                    Ok(f) => f,
                    Err(_) => {
                        if w.flush().is_err() {
                            break;
                        }
                        crossbeam_channel::select! {
                            recv(rx.ctrl) -> f => match f { Ok(f) => f, Err(_) => break },
                            recv(rx.bulk) -> f => match f { Ok(f) => f, Err(_) => break },
                            // Heartbeat: the other side drops us after 20 s of silence.
                            default(std::time::Duration::from_secs(4)) => proto::encode_msg(&proto::Msg::Ping),
                        }
                    }
                },
            };
            if w.write_all(&frame).is_err() {
                break;
            }
        }
        let _ = w.flush();
        if let Some(s) = shutdown {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    });
}

pub fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.write_u32(std::process::id());
    h.finish()
}

/// The studio code: 10 letters and digits that can't be mixed up (no 0/O, 1/I).
pub fn random_code() -> String {
    const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut n = random_u64();
    (0..10)
        .map(|_| {
            let c = ABC[(n % ABC.len() as u64) as usize] as char;
            n /= ABC.len() as u64;
            c
        })
        .collect()
}

/// This PC's addresses teammates can reach: (label, ip). The local network one, and the
/// Tailscale one (100.64.0.0/10) when Tailscale is running. Found by asking the OS which
/// address it would send from (no packets are sent).
pub fn reachable_addresses() -> Vec<(&'static str, IpAddr)> {
    let probe = |target: &str| -> Option<IpAddr> {
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect(target).ok()?;
        Some(s.local_addr().ok()?.ip())
    };
    let is_tailscale = |ip: &IpAddr| matches!(ip, IpAddr::V4(v) if v.octets()[0] == 100 && (v.octets()[1] & 0xc0) == 64);
    let mut out = Vec::new();
    if let Some(ip) = probe("100.100.100.100:53").filter(is_tailscale) {
        out.push(("Tailscale", ip));
    }
    if let Some(ip) = probe("8.8.8.8:53").filter(|ip| !ip.is_loopback() && !ip.is_unspecified() && !is_tailscale(ip)) {
        out.push(("Same network", ip));
    }
    if out.is_empty() {
        out.push(("This PC only", IpAddr::from([127, 0, 0, 1])));
    }
    out
}

/// A file name that's safe on every OS (the original name comes from someone else's PC).
pub fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
        .collect();
    let s = s.trim().trim_matches('.').trim();
    let (stem, ext) = match s.rsplit_once('.') {
        Some((a, b)) if !a.is_empty() && b.chars().count() <= 10 => (a, format!(".{b}")),
        _ => (s, String::new()),
    };
    let stem: String = stem.chars().take(100).collect();
    let stem = stem.trim_end();
    if stem.is_empty() {
        return "media".into();
    }
    // Names Windows keeps for devices ("CON", "NUL.png", "COM1").
    let up = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (up.len() == 4 && (up.starts_with("COM") || up.starts_with("LPT")) && up.ends_with(|c: char| c.is_ascii_digit()));
    format!("{}{stem}{ext}", if device { "_" } else { "" })
}

/// `dir/name`, or `dir/name (2).ext` ... if taken.
pub fn unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let name = safe_name(name);
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let p = std::path::Path::new(&name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.clone());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|i| dir.join(format!("{stem} ({i}){ext}"))).find(|p| !p.exists()).expect("some name is free")
}

/// Who I am online: the name others see, and the tag that keeps my new item ids apart
/// from everyone else's (`board::set_id_tag`). Kept in the app's settings folder.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct Profile {
    pub name: String,
    pub tag: u64,
}

fn profile_path() -> std::path::PathBuf {
    // ELMNTL_PROFILE=x: another profile (two apps on one PC for testing).
    match std::env::var("ELMNTL_PROFILE") {
        Ok(x) if !x.is_empty() => crate::ffmpeg::app_dir().join(format!("profile-{}.json", safe_name(&x))),
        _ => crate::ffmpeg::app_dir().join("profile.json"),
    }
}

impl Profile {
    pub fn load() -> Profile {
        if let Some(p) = std::fs::read(profile_path()).ok().and_then(|b| serde_json::from_slice::<Profile>(&b).ok())
            && p.tag > 0
        {
            return p;
        }
        let name = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "Me".into());
        let p = Profile { name, tag: random_u64() % ((1 << 23) - 1) + 1 };
        p.save();
        p
    }

    pub fn save(&self) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(profile_path(), b);
        }
    }
}

/// The join code for a board this PC hosts: the same every time it's shared, so teammates'
/// offline copies can push to it later. Kept per board in the settings folder.
pub fn hosting_code(board_key: &str) -> String {
    let path = crate::ffmpeg::app_dir().join("hosting.json");
    let mut map: std::collections::BTreeMap<String, String> =
        std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if let Some(c) = map.get(board_key) {
        return c.clone();
    }
    let code = random_code();
    map.insert(board_key.to_string(), code.clone());
    if let Ok(b) = serde_json::to_vec_pretty(&map) {
        let _ = std::fs::write(&path, b);
    }
    code
}

/// Where team copies of joined boards live: Documents\ELMNTL Board Online\<board>.
pub fn team_root() -> std::path::PathBuf {
    dirs::document_dir().unwrap_or_else(std::env::temp_dir).join("ELMNTL Board Online")
}

/// Is the file's content what its key (blake3, hex) says?
pub fn check_hash(path: &std::path::Path, key: &str) -> std::io::Result<bool> {
    let mut h = blake3::Hasher::new();
    h.update_reader(std::fs::File::open(path)?)?;
    Ok(h.finalize().to_hex().as_str() == key)
}

/// Media keys are blake3 hashes in hex (they come from other PCs, so they're checked).
pub fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        for (a, b) in [
            ("clip.mp4", "clip.mp4"),
            ("..\\..\\evil.exe", "_.._evil.exe"),
            ("a/b:c?.png", "a_b_c_.png"),
            ("...", "media"),
            ("NUL.png", "_NUL.png"),
            ("com1", "_com1"),
            ("Фінал 1.png", "Фінал 1.png"),
        ] {
            assert_eq!(safe_name(a), b);
        }
        let long = safe_name(&format!("{}.mov", "x".repeat(400)));
        assert!(long.len() == 104 && long.ends_with(".mov"));
        assert_eq!(random_code().len(), 10);
    }
}
