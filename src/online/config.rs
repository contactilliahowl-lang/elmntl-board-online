//! Small settings files in the app's folder:
//! - server.json: this PC's board server (written by the server; the app on the same PC
//!   reads it to connect directly).
//! - studios.json: the studios this PC joined by link.
//! - shared.json: which .elmb files were shared, to offer their live version.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{proto, random_code, random_u64};

fn file(name: &str) -> PathBuf {
    crate::ffmpeg::app_dir().join(name)
}

fn read<T: for<'a> Deserialize<'a>>(name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(file(name)).ok()?).ok()
}

fn write<T: Serialize>(name: &str, value: &T) {
    let r = serde_json::to_vec_pretty(value).map_err(std::io::Error::other).and_then(|b| super::store::write_whole(&file(name), &b));
    if let Err(e) = r {
        log::warn!("can't write {name}: {e}");
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ServerConfig {
    /// The studio code: stays until "Reset link".
    pub code: String,
    /// Shown by programs of this user on this PC.
    pub token: String,
    /// Folder with the boards.
    pub root: PathBuf,
    /// A web name typed by the host, used in the link instead of the public address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_name: Option<String>,
    /// The public address as last seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_ip: Option<String>,
    /// The public address changed since the link was last copied.
    #[serde(default)]
    pub address_changed: bool,
}

/// studio.json in the boards folder: the link's code stays with the boards, so it survives
/// reinstalling or moving to a new PC.
#[derive(Serialize, Deserialize)]
struct Studio {
    code: String,
    #[serde(default)]
    web_name: Option<String>,
}

impl ServerConfig {
    pub fn load() -> Option<ServerConfig> {
        read("server.json")
    }

    pub fn new(root: PathBuf) -> ServerConfig {
        let token = format!("{:016x}{:016x}", random_u64(), random_u64());
        ServerConfig { code: random_code(), token, root, web_name: None, public_ip: None, address_changed: false }
    }

    /// Set up in this folder: a studio that's already there keeps its link.
    pub fn adopt(root: PathBuf) -> ServerConfig {
        let was: Option<Studio> = std::fs::read(root.join("studio.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let mut cfg = ServerConfig::new(root);
        if let Some(s) = was.filter(|s| s.code.len() >= 8) {
            (cfg.code, cfg.web_name) = (s.code, s.web_name);
        }
        cfg
    }

    pub fn save(&self) {
        write("server.json", self);
        let s = Studio { code: self.code.clone(), web_name: self.web_name.clone() };
        let r = serde_json::to_vec_pretty(&s).map_err(std::io::Error::other);
        if let Err(e) = r.and_then(|b| super::store::write_whole(&self.root.join("studio.json"), &b)) {
            log::warn!("can't write studio.json: {e}");
        }
    }

    /// The studio link (None until the public address is known).
    pub fn link(&self) -> Option<String> {
        let host = self.web_name.as_ref().or(self.public_ip.as_ref())?;
        Some(proto::link(&format!("{host}:{}", proto::port()), &self.code))
    }
}

/// A studio this PC joined: its server's address and code.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Joined {
    pub addr: String,
    pub code: String,
    /// An invite to one board (its own code), not the studio.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guest: bool,
    /// The key this app made for the studio (`proto::Hello::member`): the host sees who's in by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The server knows the key (`Msg::Member`): the app comes in with it instead of the link.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub member: bool,
}

impl Joined {
    pub fn new(addr: String, code: String, guest: bool) -> Joined {
        Joined { addr, code, guest, key: None, member: false }
    }
}

/// Every studio (not an invite) gets its own key. True if one was made.
pub fn give_keys(list: &mut [Joined]) -> bool {
    let mut made = false;
    for j in list.iter_mut().filter(|j| !j.guest && j.key.is_none()) {
        j.key = Some(format!("{}{}", super::random_code(), super::random_code()));
        made = true;
    }
    made
}

pub fn load_joined() -> Vec<Joined> {
    read("studios.json").unwrap_or_default()
}

pub fn save_joined(list: &[Joined]) {
    write("studios.json", &list);
}

/// Add a studio. A new link for one we know (same address, or same code at a new address)
/// takes its place.
/// A new studio link replaces the old one of that studio (reset, or a web name); boards one was
/// invited to stay (several can be on one studio).
pub fn join(list: &mut Vec<Joined>, mut new: Joined) {
    // (The same link again: the same key.)
    if let Some(old) = list.iter().find(|j| !j.guest && !new.guest && j.code.eq_ignore_ascii_case(&new.code)) {
        (new.key, new.member) = (old.key.clone(), old.member);
    }
    list.retain(|j| !j.code.eq_ignore_ascii_case(&new.code) && (j.guest || new.guest || !j.addr.eq_ignore_ascii_case(&new.addr)));
    list.push(new);
}

/// An .elmb that was shared from this PC.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SharedFile {
    pub path: PathBuf,
    /// Recognizes the file after it was renamed or moved.
    pub print: String,
    pub board: String,
}

/// Length + hash of the file's end (where an .elmb keeps its board data).
fn print(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024))).ok()?;
    let mut end = Vec::new();
    f.read_to_end(&mut end).ok()?;
    Some(format!("{len}-{}", blake3::hash(&end).to_hex()))
}

pub fn remember_shared(path: &Path, board: &str) {
    let Some(print) = print(path) else { return };
    let mut all: Vec<SharedFile> = read("shared.json").unwrap_or_default();
    all.retain(|s| s.path != path && s.print != print);
    all.push(SharedFile { path: path.to_path_buf(), print, board: board.to_string() });
    write("shared.json", &all);
}

/// The live board this file was shared as.
pub fn shared_as(path: &Path) -> Option<String> {
    let all: Vec<SharedFile> = read("shared.json")?;
    if let Some(s) = all.iter().find(|s| crate::recent::same(&s.path, path)) {
        return Some(s.board.clone());
    }
    let print = print(path)?;
    all.into_iter().find(|s| s.print == print).map(|s| s.board)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_link_replaces_the_old_one() {
        let j = |a: &str, c: &str| Joined::new(a.into(), c.into(), false);
        let mut v = vec![j("1.2.3.4:47800", "OLDCODE111"), j("other.com:47800", "OTHER11111")];
        join(&mut v, j("1.2.3.4:47800", "NEWCODE111")); // link was reset
        join(&mut v, j("board.example.com:47800", "newcode111")); // got a web name
        assert_eq!(v, vec![j("other.com:47800", "OTHER11111"), j("board.example.com:47800", "newcode111")]);
        // Invites to two boards of one studio, and the studio itself: all stay.
        let g = |c: &str| Joined::new("other.com:47800".into(), c.into(), true);
        join(&mut v, g("BOARDA1111"));
        join(&mut v, g("BOARDB1111"));
        assert_eq!(v.len(), 4);
        assert_eq!(v.iter().filter(|j| j.guest).count(), 2);
    }

    #[test]
    fn link_uses_the_web_name() {
        let mut c = ServerConfig::new("x".into());
        assert_eq!(c.link(), None);
        c.code = "K7Q2XM9P4T".into();
        c.public_ip = Some("178.54.1.2".into());
        let read = |c: &ServerConfig| proto::parse_link(&c.link().unwrap()).unwrap();
        assert_eq!(read(&c), ("178.54.1.2:47800".into(), "K7Q2XM9P4T".into()));
        c.web_name = Some("board.example.com".into());
        assert_eq!(read(&c), ("board.example.com:47800".into(), "K7Q2XM9P4T".into()));
        let back: ServerConfig = serde_json::from_slice(&serde_json::to_vec(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn the_link_stays_with_the_folder() {
        let dir = std::env::temp_dir().join(format!("elmntl-adopt-{:016x}", random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = ServerConfig::adopt(dir.clone());
        let s = Studio { code: first.code.clone(), web_name: Some("board.example.com".into()) };
        std::fs::write(dir.join("studio.json"), serde_json::to_vec(&s).unwrap()).unwrap();
        let again = ServerConfig::adopt(dir.clone());
        assert_eq!((&again.code, again.web_name.as_deref()), (&first.code, Some("board.example.com")));
        assert_ne!(again.token, first.token);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_are_recognized_after_moving() {
        let dir = std::env::temp_dir().join(format!("elmntl-print-{:016x}", random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.elmb"), vec![5u8; 200_000]).unwrap();
        let p = print(&dir.join("a.elmb")).unwrap();
        std::fs::rename(dir.join("a.elmb"), dir.join("b.elmb")).unwrap();
        assert_eq!(print(&dir.join("b.elmb")), Some(p.clone()));
        std::fs::write(dir.join("b.elmb"), vec![6u8; 200_000]).unwrap();
        assert_ne!(print(&dir.join("b.elmb")), Some(p));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
