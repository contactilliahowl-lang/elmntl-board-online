//! Working on boards together, live (like Figma): the board server (`server`, its own process,
//! see `server_app.rs`) keeps the shared boards on disk (`store`), everyone's app connects to
//! it (`client`, the host's own app too). `proto` is what they say to each other, `net` the
//! address helpers. The app side lives in `app/sync.rs` and `app/studio.rs`.

pub mod client;
pub mod config;
pub mod crypto;
pub mod net;
pub mod proto;
pub mod server;
pub mod store;

use std::io::{BufWriter, Write};
use std::net::TcpStream;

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

/// Maximum queued control frames per peer before disconnecting a slow/stalled peer.
const MAX_CTRL_QUEUE: usize = 2048;

pub fn outbox() -> (Outbox, OutboxRx) {
    let (ctrl, ctrl_rx) = crossbeam_channel::bounded(MAX_CTRL_QUEUE);
    let (bulk, bulk_rx) = crossbeam_channel::bounded(8);
    (Outbox { ctrl, bulk }, OutboxRx { ctrl: ctrl_rx, bulk: bulk_rx })
}

impl Outbox {
    pub fn send(&self, m: &proto::Msg) {
        let _ = self.ctrl.try_send(proto::encode_msg(m));
    }
}

/// Writes queued frames to the stream (AEAD-encrypted) until the outbox is dropped or the connection breaks.
pub fn spawn_writer(stream: TcpStream, rx: OutboxRx, mut cipher: crypto::CipherWriter) {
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
                            // (Closing: a last word, like why they're refused, may still wait.)
                            recv(rx.bulk) -> f => match f.or_else(|_| rx.ctrl.try_recv()) { Ok(f) => f, Err(_) => break },
                            // Heartbeat: the other side drops us after 20 s of silence.
                            default(std::time::Duration::from_secs(4)) => proto::encode_msg(&proto::Msg::Ping),
                        }
                    }
                },
            };
            if cipher.write_encoded(&mut w, frame).is_err() {
                break;
            }
        }
        let _ = w.flush();
        if let Some(s) = shutdown {
            close_gently(&s);
        }
    });
}

/// Everyone may connect; test copies only listen to this PC (no firewall questions).
pub fn listen_on() -> &'static str {
    if cfg!(test) || crate::ffmpeg::test_copy() { "127.0.0.1" } else { "0.0.0.0" }
}

/// Close, but let the other side read our last words first (closing at once while something
/// of theirs is unread makes the system throw them away).
pub fn close_gently(s: &TcpStream) {
    let _ = s.shutdown(std::net::Shutdown::Write);
    std::thread::sleep(std::time::Duration::from_secs(1));
    let _ = s.shutdown(std::net::Shutdown::Both);
}

pub fn random_u64() -> u64 {
    u64::from_le_bytes(crypto::random_bytes::<8>())
}

/// The studio code: 10 letters and digits that can't be mixed up (no 0/O, 1/I), generated with
/// OS cryptographic randomness (50 bits of uniform entropy, further stretched by ELM4).
pub fn random_code() -> String {
    const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // 32 chars = 5 bits each
    let raw = crypto::random_bytes::<10>();
    raw.iter().map(|b| ABC[(b & 31) as usize] as char).collect()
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

/// Like `safe_name`, but guarantees the file has an allowlisted image/video extension so a
/// remote peer can never plant `.exe`, `.bat`, `.lnk`, `.ps1`, etc. in shared/team folders.
pub fn safe_media_name(name: &str, kind: &str) -> String {
    let base = safe_name(name);
    let is_video = kind == "video";
    let p = std::path::Path::new(&base);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let allowed = if is_video { crate::media::VIDEO_EXTENSIONS } else { crate::media::IMAGE_EXTENSIONS };
    if allowed.contains(&ext.as_str()) {
        return base;
    }
    let fallback = if is_video { "mp4" } else { "png" };
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "media".into());
    format!("{stem}.{fallback}")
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
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub tag: u64,
    /// Picked in the preferences; None: others see one the app picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<String>,
    /// The pet that runs after my cursor (`pets::PETS`), seen by me and the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pet: Option<String>,
    /// My own pointer is my cursor too (it's only for the others otherwise).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_skin: bool,
    /// As it is on disk.
    #[serde(skip)]
    saved: Option<Box<Profile>>,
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
            let saved = Some(Box::new(p.clone()));
            return Profile { saved, ..p };
        }
        let name = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "Me".into());
        let mut p = Profile { name, tag: random_u64() % ((1 << 23) - 1) + 1, color: None, skin: None, pet: None, own_skin: false, saved: None };
        p.save();
        p
    }

    pub fn save(&mut self) {
        self.saved = None;
        if let Ok(b) = serde_json::to_vec_pretty(self)
            && let Err(e) = std::fs::write(profile_path(), b)
        {
            log::warn!("can't write the profile: {e}");
        }
        self.saved = Some(Box::new(self.clone()));
    }

    pub fn save_if_changed(&mut self) {
        let saved = self.saved.take();
        if saved.as_deref() == Some(self) {
            self.saved = saved;
        } else {
            self.save();
        }
    }

    pub fn look(&self) -> proto::Look {
        proto::Look { color: self.color, skin: self.skin.clone(), pet: self.pet.clone() }
    }
}

/// Where team copies of live boards are: Documents\ELMNTL Board Online\<board>.
pub fn team_root() -> std::path::PathBuf {
    crate::ffmpeg::documents_dir().join("ELMNTL Board Online")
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
        // Non-media extensions must never survive into shared/team folders.
        assert_eq!(safe_media_name("payload.exe", "image"), "payload.png");
        assert_eq!(safe_media_name("invoice.pdf.bat", "video"), "invoice.pdf.mp4");
        assert_eq!(safe_media_name("..\\..\\evil.lnk", "image"), "_.._evil.png");
        assert_eq!(safe_media_name("photo.jpg", "image"), "photo.jpg");
        assert_eq!(safe_media_name("clip.mp4", "video"), "clip.mp4");
    }
}
