//! Online board protocol: frames over TCP.
//!
//! Frame = u32 LE length of the rest + u8 kind + payload.
//! - kind 0: a JSON `Msg`.
//! - kind 1: a piece of a media file: u16 LE key length, key, u64 LE offset, bytes.
//!
//! Board items travel as whole records (`ItemRec`); the last write to an item wins. The host's
//! server keeps the master copy and relays every change to everyone else.

#[cfg(test)]
use std::io::Read;
use std::io::{self, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bumped when the messages change in a way older apps can't read.
/// 2: heartbeat (`Ping`), invite links with several addresses.
/// 3: the board server: many boards behind one studio link, resumable files.
pub const VERSION: u32 = 3;
/// What this version can do on top of `VERSION`, told in `Hello` and `Welcome` (older apps and
/// servers say 0). A message the other side doesn't know ends the connection, so the newer ones
/// only go to those who said they know them.
/// 1: `FilesGone` (and `ListFiles`, `CleanFiles`: the files inspector of 0.6.5 to 0.6.8).
/// 2: cropped photos (`ItemRec::crop`).
/// 4: `Me` and `PeerChanged`: a new name, colour or cursor while connected.
/// 8: pen strokes (`ItemRec::stroke`). Apps without it never get them (they'd show a stroke as
/// a frame), and the server keeps the line when such an app moves one.
/// 16: comments (`ItemRec::comment`). Apps without it never get them, nor are they sent to a
/// server without it.
/// 32: `Timeout` / `TimedOut`: a teammate can't change the board for a while.
/// 64: links on pictures (`ItemRec::links`): kept by the server when an app without it moves one.
/// 128: `MakeInvite` / `Invite`: a link to just one board (its own code, `server::Gate`).
/// 256: members (`Hello::member`, `Member`): each app has its own key for the studio, so the host sees who's in
/// and can remove someone.
pub const FEATS: u32 = FEAT_FILES | FEAT_CROP | FEAT_LOOKS | FEAT_DRAW | FEAT_COMMENT | FEAT_TIMEOUT | FEAT_LINKS | FEAT_INVITES | FEAT_MEMBERS | FEAT_PETS;
pub const FEAT_FILES: u32 = 1;
pub const FEAT_CROP: u32 = 2;
pub const FEAT_LOOKS: u32 = 4;
pub const FEAT_DRAW: u32 = 8;
pub const FEAT_COMMENT: u32 = 16;
pub const FEAT_TIMEOUT: u32 = 32;
pub const FEAT_LINKS: u32 = 64;
pub const FEAT_INVITES: u32 = 128;
pub const FEAT_MEMBERS: u32 = 256;
/// The server passes `Look::pet` on (older ones drop it).
pub const FEAT_PETS: u32 = 512;
/// The web page an invite link opens (it hands the rest of the link to the app):
/// `<JOIN_PAGE>#<address>/<code>`. The part after # never leaves the browser.
pub const JOIN_PAGE: &str = "https://contactilliahowl-lang.github.io/elmntl-board-online/join/";
/// How long a timeout lasts.
pub const TIMEOUT_SECS: u32 = 45;
pub const DEFAULT_PORT: u16 = 47800;

/// The port we use (ELMNTL_PORT: another one, for test copies on one PC).
pub fn port() -> u16 {
    std::env::var("ELMNTL_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}
/// Media files travel in pieces this big (keeps memory flat however big the clip is).
pub const CHUNK: usize = 256 * 1024;
/// Upper bound for any single control/data frame (chunks are 256 KB; 16 MB handles huge boards).
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// Before someone has shown the code they can't make us read more than this.
pub const MAX_HELLO: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NoteRec {
    pub text: String,
    pub size: f32,
    pub color: [u8; 4],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ItemRec {
    pub id: u64,
    /// Media key; None for notes and solid items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<NoteRec>,
    /// The part of a photo that shows (see `board::Item::crop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<[f64; 4]>,
    /// A line drawn with the pen (see `draw`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<crate::draw::Stroke>,
    /// A comment on an area (see `comments`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<crate::comments::Comment>,
    /// Web links on a picture (a PDF's slides, see `pdf`). Older apps don't read them; the
    /// server keeps them when such an app moves the picture (`FEAT_LINKS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<crate::pdf::Link>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub key: String,
    pub name: String,
    /// "image" or "video".
    pub kind: String,
    pub ext: String,
    pub size: u64,
    /// The host has all of its bytes (can be downloaded).
    #[serde(default)]
    pub ready: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PeerInfo {
    pub id: u32,
    pub name: String,
    /// (Older apps don't look at it.)
    #[serde(default)]
    pub look: Look,
}

/// What someone picked in their preferences.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Look {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
    /// Their cursor (`prefs::SKINS`; one we don't know is drawn as the arrow).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin: Option<String>,
    /// The pet by their cursor (`pets::PETS`; one we don't know isn't drawn). Older apps don't
    /// look at it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pet: Option<String>,
}

impl Look {
    /// It goes on to everyone: nothing but a plain name.
    pub fn checked(mut self) -> Look {
        let fine = |s: &String| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        self.skin = self.skin.filter(fine);
        self.pet = self.pet.filter(fine);
        self
    }
}

/// Where the host's own app keeps a media file (served straight from there, no copy).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LocalSrc {
    pub path: PathBuf,
    pub offset: u64,
    pub len: u64,
}

/// A shared board in the studio's list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct BoardInfo {
    pub id: String,
    pub name: String,
    pub files: usize,
    /// Who has it open.
    pub people: Vec<String>,
}

/// Why the server said no. Only `Busy` is worth trying again by itself.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RefuseKind {
    /// Wrong code: the studio link was reset.
    Code,
    /// That board isn't shared any more.
    Gone,
    /// The app is too old / the server is.
    AppOld,
    HostOld,
    /// Too many wrong codes from this address: wait a little.
    Busy,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // ---- app -> server
    Hello {
        version: u32,
        code: String,
        name: String,
        /// Only programs on the server's own PC know this (they may point at local files).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_token: Option<String>,
        /// The board to open. None = the lobby: just the list of boards.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        open: Option<String>,
        /// See `FEATS`.
        #[serde(default)]
        feats: u32,
        #[serde(default)]
        look: Look,
        /// Came in with the studio link: the key this app made for the studio (`FEAT_MEMBERS`). Once the
        /// server answered `Member`, the app comes in with that key instead of the link.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<String>,
    },
    /// I changed my name, colour or cursor.
    Me { name: String, look: Look },
    /// Lobby, from the server's own PC: start sharing a new, empty board (its media come to
    /// about `size` bytes). Answered with `Created` or `CreateFailed`.
    CreateBoard { name: String, size: u64 },
    Ops {
        seq: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        upserts: Vec<ItemRec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removes: Vec<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<Vec<u64>>,
    },
    /// "I have this file": answered with `MediaReady` (already there) or `NeedMedia`.
    AddMedia {
        media: MediaInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local: Option<LocalSrc>,
    },
    UploadDone { key: String },
    /// Send me this file, from byte `from` on.
    GetMedia {
        key: String,
        #[serde(default)]
        from: u64,
    },
    Cursor {
        pos: Option<[f64; 2]>,
        /// What they see: centre and size of their window, in board units (since 0.6.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<[f64; 4]>,
    },
    /// Which files does this board have on the server? Answered with `Files`.
    ListFiles,
    /// Remove files that no item uses from the server's disk for good (from the server's own
    /// PC): this one, or all of them. Answered with `Cleaned`.
    CleanFiles {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Both ways, every few seconds when nothing else is said (a silent link = gone).
    Ping,
    /// Put this teammate in timeout (`FEAT_TIMEOUT`).
    Timeout { peer: u32 },
    /// The code that opens just this board (`FEAT_INVITES`), a new one if `new` (the old one
    /// stops working). Answered with `Invite`.
    MakeInvite {
        #[serde(default)]
        new: bool,
    },

    // ---- server -> app
    /// Lobby: the studio's boards (again whenever something changes).
    Boards { boards: Vec<BoardInfo> },
    Created { id: String, name: String },
    CreateFailed { reason: String },
    /// This board's own code (`MakeInvite`).
    Invite { code: String },
    /// The server knows this app's key (`Hello::member`): come in with it from now on. `code` = the studio
    /// link's code now (it changes when the host resets the link; members keep coming in).
    Member { code: String },
    Welcome {
        peer: u32,
        board: String,
        peers: Vec<PeerInfo>,
        items: Vec<ItemRec>,
        media: Vec<MediaInfo>,
        /// See `FEATS`.
        #[serde(default)]
        feats: u32,
    },
    Refused {
        reason: String,
        #[serde(default)]
        kind: RefuseKind,
    },
    Remote {
        from: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        upserts: Vec<ItemRec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removes: Vec<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<Vec<u64>>,
    },
    /// Your change is in (in this order, everyone sees it) ...
    Ack { seq: u64 },
    /// ... and on the server's disk. Until then the app must be ready to send it again.
    Saved { seq: u64 },
    MediaAdded { media: MediaInfo },
    /// Upload this file, from byte `from` on.
    NeedMedia { key: String, from: u64 },
    /// All of it is on the server now. `path` only for apps on the server's PC.
    MediaReady {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
    },
    /// Whoever was sending this file left: whoever has it, offer it again (`AddMedia`).
    MediaLost { key: String },
    /// The server can't take this file (disk full ...).
    MediaFailed { key: String, reason: String },
    /// `clean`: you may remove unused ones.
    Files { files: Vec<MediaInfo>, clean: bool },
    /// These files were removed from the server: whoever uses one again has to offer it again.
    FilesGone { keys: Vec<String> },
    /// How many files went, and their size. `busy`: files in use, still there.
    Cleaned { files: usize, bytes: u64, busy: usize },
    DownloadDone { key: String },
    DownloadFailed { key: String, reason: String },
    PeerJoined { peer: PeerInfo },
    PeerLeft { peer: u32 },
    /// Another name, colour or cursor.
    PeerChanged { peer: PeerInfo },
    /// `peer` can't change the board for `secs` seconds, `by` says so (`FEAT_TIMEOUT`).
    TimedOut { peer: u32, by: u32, secs: u32 },
    PeerCursor {
        peer: u32,
        pos: Option<[f64; 2]>,
        /// What they see: centre and size of their window, in board units (since 0.6.1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<[f64; 4]>,
    },
}

pub enum Frame {
    Msg(Msg),
    Chunk { key: String, offset: u64, data: Vec<u8> },
}

/// A whole frame, ready to write.
pub fn encode_msg(m: &Msg) -> Vec<u8> {
    let json = serde_json::to_vec(m).expect("messages always serialize");
    let mut out = Vec::with_capacity(json.len() + 5);
    out.extend_from_slice(&((json.len() + 1) as u32).to_le_bytes());
    out.push(0);
    out.extend_from_slice(&json);
    out
}

pub fn encode_chunk(key: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let k = key.as_bytes();
    let len = 1 + 2 + k.len() + 8 + data.len();
    let mut out = Vec::with_capacity(len + 4);
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out.push(1);
    out.extend_from_slice(&(k.len() as u16).to_le_bytes());
    out.extend_from_slice(k);
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(data);
    out
}

pub fn write_msg(w: &mut impl Write, m: &Msg) -> io::Result<()> {
    w.write_all(&encode_msg(m))?;
    w.flush()
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
pub fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    read_frame_max(r, MAX_FRAME)
}

#[cfg(test)]
pub fn read_frame_max(r: &mut impl Read, max: usize) -> io::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > max {
        return Err(bad("bad frame length"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    decode_body(buf)
}

/// Parse an already-extracted (or decrypted) frame body `[kind][payload]`.
pub fn decode_body(mut buf: Vec<u8>) -> io::Result<Frame> {
    if buf.is_empty() {
        return Err(bad("empty frame"));
    }
    match buf[0] {
        0 => serde_json::from_slice(&buf[1..]).map(Frame::Msg).map_err(|e| bad(&format!("bad message: {e}"))),
        1 => {
            if buf.len() < 3 {
                return Err(bad("short chunk"));
            }
            let klen = u16::from_le_bytes([buf[1], buf[2]]) as usize;
            if buf.len() < 3 + klen + 8 {
                return Err(bad("short chunk"));
            }
            let key = String::from_utf8_lossy(&buf[3..3 + klen]).into_owned();
            let mut off = [0u8; 8];
            off.copy_from_slice(&buf[3 + klen..3 + klen + 8]);
            let data = buf.split_off(3 + klen + 8);
            Ok(Frame::Chunk { key, offset: u64::from_le_bytes(off), data })
        }
        _ => Err(bad("unknown frame kind")),
    }
}

/// Apply a change to an ordered list of items (same rules as `Board::apply_remote`):
/// removes, then upserts (update in place or add on top), then the new order if any.
pub fn apply_ops(items: &mut Vec<ItemRec>, upserts: &[ItemRec], removes: &[u64], order: Option<&[u64]>) {
    if !removes.is_empty() {
        items.retain(|it| !removes.contains(&it.id));
    }
    for u in upserts {
        match items.iter_mut().find(|it| it.id == u.id) {
            Some(it) => *it = u.clone(),
            None => items.push(u.clone()),
        }
    }
    if let Some(order) = order {
        let rank: std::collections::HashMap<u64, usize> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        items.sort_by_key(|it| rank.get(&it.id).copied().unwrap_or(usize::MAX));
    }
}

/// The studio link (0.8.16): the web page's, `<JOIN_PAGE>#s/<packed>`, or the one it hands to the app,
/// `elmntl://studio/<packed>` (`pack`: the address isn't readable in it). Also the older
/// `elmntl://<address or web name>[:port]/<code>`, with or without the scheme.
pub fn parse_link(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    if let Some(p) = packed(s, 's') {
        return unpack(p);
    }
    let s = s.strip_prefix("elmntl://").unwrap_or(s).trim_end_matches('/');
    // (Board invites and web links are never read as an address.)
    if s.starts_with("board/") || s.starts_with("studio/") || s.contains('#') {
        return None;
    }
    let (addr, code) = s.rsplit_once('/')?;
    let odd = |t: &str| t.is_empty() || t.contains(|c: char| c.is_whitespace() || c == '/');
    // (Links from before the board server listed several addresses with commas.)
    if odd(addr) || odd(code) || addr.contains(',') {
        return None;
    }
    let addr = if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_PORT}") };
    addr.rsplit_once(':').filter(|(h, p)| !h.is_empty() && p.parse::<u16>().is_ok())?;
    Some((addr, code.to_ascii_uppercase()))
}

/// The studio link teammates get: a web page that opens the app (`JOIN_PAGE`).
pub fn link(addr: &str, code: &str) -> String {
    format!("{JOIN_PAGE}#s/{}", pack(addr, code))
}

/// The part of a new link after `#s/` / `#b/` (web page) or `elmntl://studio/` / `elmntl://board/` (`kind` s or b).
fn packed(s: &str, kind: char) -> Option<&str> {
    let app = if kind == 's' { "elmntl://studio/" } else { "elmntl://board/" };
    let rest = match s.get(..app.len()).filter(|p| p.eq_ignore_ascii_case(app)) {
        Some(_) => &s[app.len()..],
        None => s.strip_prefix(JOIN_PAGE).or_else(|| s.strip_prefix(JOIN_PAGE.trim_end_matches('/')))?.strip_prefix('#')?.strip_prefix(kind)?.strip_prefix('/')?,
    };
    let rest = rest.trim_end_matches('/');
    (!rest.is_empty() && rest.len() <= MAX_PACKED && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(rest)
}

const MAX_PACKED: usize = 400;
/// Mixes the bytes so the address can't be read off the link. Not a secret (this code is public): whoever
/// joins connects to that address anyway.
const PACK_MIX: &[u8] = b"ELMNTL-studio-link/1";
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// `address/code` (no usual port), mixed, as URL-safe base64.
pub fn pack(addr: &str, code: &str) -> String {
    let addr = addr.strip_suffix(&format!(":{DEFAULT_PORT}")).unwrap_or(addr);
    let mut b: Vec<u8> = format!("1{addr}/{code}").into_bytes();
    for (i, x) in b.iter_mut().enumerate() {
        *x ^= PACK_MIX[i % PACK_MIX.len()];
    }
    let mut out = String::with_capacity(b.len() * 4 / 3 + 3);
    for c in b.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &x)| n | (x as u32) << (16 - 8 * i));
        for i in 0..=c.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn unpack(p: &str) -> Option<(String, String)> {
    if p.len() > MAX_PACKED {
        return None;
    }
    let mut bits = 0u32;
    let mut n = 0;
    let mut b = Vec::with_capacity(p.len() * 3 / 4);
    for c in p.bytes() {
        bits = bits << 6 | B64.iter().position(|&x| x == c)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            b.push((bits >> n) as u8);
        }
    }
    for (i, x) in b.iter_mut().enumerate() {
        *x ^= PACK_MIX[i % PACK_MIX.len()];
    }
    let s = String::from_utf8(b).ok()?;
    let rest = s.strip_prefix('1')?;
    if !rest.chars().all(|c| c.is_ascii_alphanumeric() || ".:-/".contains(c)) {
        return None;
    }
    let (addr, code) = rest.rsplit_once('/')?;
    if !(4..=32).contains(&code.len()) {
        return None;
    }
    parse_link(&format!("elmntl://{addr}/{code}"))
}

/// A link the app opens (paste, browser): a studio link or an invite to one board.
pub fn is_join_link(s: &str) -> bool {
    let s = s.trim();
    s.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("elmntl:")) || parse_link(s).is_some() && s.starts_with(JOIN_PAGE) || parse_invite(s).is_some()
}

/// A link to one board: the web page's (`invite_link`), or the one it hands to the app,
/// `elmntl://board/<address>/<code>`. Studio links never look like these.
/// A key an app made for a studio (`Hello::member`).
pub fn valid_member_key(k: &str) -> bool {
    (16..=40).contains(&k.len()) && k.chars().all(|c| c.is_ascii_alphanumeric())
}

pub fn parse_invite(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    if let Some(p) = packed(s, 'b') {
        return unpack(p);
    }
    let rest = match s.strip_prefix("elmntl://board/") {
        Some(rest) => rest,
        None => s.strip_prefix(JOIN_PAGE).or_else(|| s.strip_prefix(JOIN_PAGE.trim_end_matches('/')))?.strip_prefix('#')?,
    };
    // (`s/...`, `b/...`: new links, read above.)
    if rest.starts_with("s/") || rest.starts_with("b/") || !rest.chars().all(|c| c.is_ascii_alphanumeric() || ".:-/".contains(c)) {
        return None;
    }
    parse_link(rest)
}

pub fn invite_link(addr: &str, code: &str) -> String {
    format!("{JOIN_PAGE}#b/{}", pack(addr, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.6.0 and older don't know `view`: they still understand us, and we them.
    #[test]
    fn cursors_of_older_apps() {
        let old = r#"{"t":"peer_cursor","peer":3,"pos":[1.0,2.0]}"#;
        let new = serde_json::to_value(Msg::PeerCursor { peer: 3, pos: Some([1.0, 2.0]), view: None }).unwrap();
        assert!(new.get("view").is_none(), "nothing new in it unless there's a view: {new}");
        let tagged: serde_json::Value = serde_json::from_str(old).unwrap();
        assert_eq!(new["pos"], tagged["pos"]);
        let mut with = new.clone();
        with["something_newer"] = true.into();
        let got: Msg = serde_json::from_value(with).unwrap();
        assert_eq!(got, Msg::PeerCursor { peer: 3, pos: Some([1.0, 2.0]), view: None });
    }

    #[test]
    fn frames_round_trip() {
        let m = Msg::Cursor { pos: Some([1.5, -2.0]), view: Some([1.0, 2.0, 1440.0, 900.0]) };
        let mut buf = encode_msg(&m);
        buf.extend(encode_chunk("p1-7", 42, b"hello"));
        let mut r = &buf[..];
        match read_frame(&mut r).unwrap() {
            Frame::Msg(got) => assert_eq!(got, m),
            _ => panic!(),
        }
        match read_frame(&mut r).unwrap() {
            Frame::Chunk { key, offset, data } => {
                assert_eq!((key.as_str(), offset, data.as_slice()), ("p1-7", 42, &b"hello"[..]))
            }
            _ => panic!(),
        }
    }

    #[test]
    fn links_parse() {
        let code = "K7Q2XM9P4T";
        assert_eq!(parse_link("elmntl://178.54.1.2/K7Q2XM9P4T"), Some(("178.54.1.2:47800".into(), code.into())));
        assert_eq!(parse_link(" board.example.com/k7q2xm9p4t/ "), Some(("board.example.com:47800".into(), code.into())));
        assert_eq!(parse_link("elmntl://10.0.0.2:5000/K7Q2XM9P4T"), Some(("10.0.0.2:5000".into(), code.into())));
        for bad in ["hello", "elmntl://", "elmntl:///X", "elmntl://1.2.3.4/", "elmntl://1.2.3.4:x/A", "elmntl://1.2.3.4:47800,192.168.0.5:47800/A"] {
            assert_eq!(parse_link(bad), None, "{bad}");
        }
        // The new link: a web page; the address can't be read in it.
        for addr in ["178.54.1.2:47800", "178.54.1.2:5000", "board.example.com:47800"] {
            let l = link(addr, code);
            assert!(l.starts_with(&format!("{JOIN_PAGE}#s/")) && !l.contains("178.54") && !l.contains(code), "{l}");
            assert_eq!(parse_link(&l), Some((addr.into(), code.into())));
            let app = l.replace(&format!("{JOIN_PAGE}#s/"), "elmntl://studio/");
            assert_eq!(parse_link(&app), Some((addr.into(), code.into())));
            assert_eq!(parse_invite(&l), None);
            assert!(is_join_link(&l) && is_join_link(&app));
        }
        for bad in ["elmntl://studio/", "elmntl://studio/AAAA", "elmntl://studio/a b", &format!("{JOIN_PAGE}#s/{}", "A".repeat(500))] {
            assert_eq!(parse_link(bad), None, "{bad}");
        }
        assert!(!is_join_link("https://example.com/") && !is_join_link("hello"));
    }

    #[test]
    fn invite_links_parse() {
        let web = invite_link("178.54.1.2:47800", "K7Q2XM9P4T");
        assert!(web.starts_with(&format!("{JOIN_PAGE}#b/")) && !web.contains("178.54"), "{web}");
        let want = Some(("178.54.1.2:47800".to_string(), "K7Q2XM9P4T".to_string()));
        assert_eq!(parse_invite(&web), want);
        assert_eq!(parse_link(&web), None);
        assert_eq!(parse_invite(&web.replace(&format!("{JOIN_PAGE}#b/"), "elmntl://board/")), want);
        // (Links from 0.8.11 to 0.8.15.)
        assert_eq!(parse_invite(&format!("{JOIN_PAGE}#178.54.1.2/K7Q2XM9P4T")), want);
        assert_eq!(parse_invite("elmntl://board/178.54.1.2/k7q2xm9p4t/"), want);
        assert_eq!(parse_invite("elmntl://board/10.0.0.2:5000/K7Q2XM9P4T"), Some(("10.0.0.2:5000".into(), "K7Q2XM9P4T".into())));
        // A board link is never a studio link, and the other way round.
        assert_eq!(parse_link("elmntl://board/178.54.1.2/K7Q2XM9P4T"), None);
        for bad in ["elmntl://178.54.1.2/K7Q2XM9P4T", "https://example.com/join/#1.2.3.4/AAAAAAAAAA", "elmntl://board/", "elmntl://board/1.2.3.4/A?x=<b>"] {
            assert_eq!(parse_invite(bad), None, "{bad}");
        }
    }

    /// An app from before the server (0.4.2) says Hello without `open`, and must be able to
    /// read our answer.
    #[test]
    fn old_hello_is_readable() {
        let old = br#"{"t":"hello","version":2,"code":"K7Q2X","name":"Max"}"#;
        assert!(matches!(serde_json::from_slice::<Msg>(old).unwrap(), Msg::Hello { version: 2, open: None, .. }));
        let no = serde_json::to_value(Msg::Refused { reason: "update".into(), kind: RefuseKind::AppOld }).unwrap();
        assert_eq!((no["t"].as_str(), no["reason"].as_str()), (Some("refused"), Some("update")));
        let future = br#"{"t":"refused","reason":"x","kind":"something_new"}"#;
        assert!(matches!(serde_json::from_slice::<Msg>(future).unwrap(), Msg::Refused { kind: RefuseKind::Other, .. }));
    }
}
