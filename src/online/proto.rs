//! Online board protocol: frames over TCP.
//!
//! Frame = u32 LE length of the rest + u8 kind + payload.
//! - kind 0: a JSON `Msg`.
//! - kind 1: a piece of a media file: u16 LE key length, key, u64 LE offset, bytes.
//!
//! Board items travel as whole records (`ItemRec`); the last write to an item wins. The host's
//! server keeps the master copy and relays every change to everyone else.

use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bumped when the messages change in a way older apps can't read.
/// 2: heartbeat (`Ping`), invite links with several addresses.
pub const VERSION: u32 = 2;
pub const DEFAULT_PORT: u16 = 47800;
/// Media files travel in pieces this big (keeps memory flat however big the clip is).
pub const CHUNK: usize = 256 * 1024;
const MAX_FRAME: usize = 256 * 1024 * 1024;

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
}

/// Where the host's own app keeps a media file (served straight from there, no copy).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LocalSrc {
    pub path: PathBuf,
    pub offset: u64,
    pub len: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    // ---- app -> host
    Hello {
        version: u32,
        code: String,
        name: String,
        /// Only the host's own app knows this (it may then point at local files).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_token: Option<String>,
    },
    Ops {
        seq: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        upserts: Vec<ItemRec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removes: Vec<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<Vec<u64>>,
    },
    AddMedia {
        media: MediaInfo,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local: Option<LocalSrc>,
    },
    UploadDone { key: String },
    /// The host's own app has sent the whole board: guests may join now.
    HostReady,
    GetMedia { key: String },
    Cursor { pos: Option<[f64; 2]> },
    /// Both ways, every few seconds when nothing else is said (a silent link = gone).
    Ping,

    // ---- host -> app
    Welcome { peer: u32, board: String, peers: Vec<PeerInfo>, items: Vec<ItemRec>, media: Vec<MediaInfo> },
    Refused { reason: String },
    Remote {
        from: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        upserts: Vec<ItemRec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        removes: Vec<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<Vec<u64>>,
    },
    Ack { seq: u64 },
    MediaAdded { media: MediaInfo },
    /// All bytes are on the host now. `path` only for the host's own app (the stored file).
    MediaReady {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<PathBuf>,
    },
    DownloadDone { key: String },
    DownloadFailed { key: String, reason: String },
    PeerJoined { peer: PeerInfo },
    PeerLeft { peer: u32 },
    PeerCursor { peer: u32, pos: Option<[f64; 2]> },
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

pub fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(bad("bad frame length"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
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

/// Invite link: `elmntl://<host>:<port>/<code>` (also accepted without the scheme).
pub fn parse_invite(s: &str) -> Option<(String, String)> {
    let s = s.trim().trim_start_matches("elmntl://").trim_end_matches('/');
    let (addrs, code) = s.rsplit_once('/')?;
    // Several addresses (internet, same network, Tailscale), comma separated: the app tries
    // them all at once and uses the first that answers.
    let mut list = Vec::new();
    for a in addrs.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        if a.contains(char::is_whitespace) {
            return None;
        }
        list.push(if a.contains(':') { a.to_string() } else { format!("{a}:{DEFAULT_PORT}") });
    }
    if list.is_empty() || code.is_empty() || code.contains(char::is_whitespace) {
        return None;
    }
    Some((list.join(","), code.to_string()))
}

pub fn invite(addr: &str, code: &str) -> String {
    format!("elmntl://{addr}/{code}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let m = Msg::Cursor { pos: Some([1.5, -2.0]) };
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
    fn invites_parse() {
        assert_eq!(parse_invite("elmntl://192.168.1.5:47801/K7Q2"), Some(("192.168.1.5:47801".into(), "K7Q2".into())));
        assert_eq!(parse_invite(" 100.64.0.3/AB12 "), Some(("100.64.0.3:47800".into(), "AB12".into())));
        assert_eq!(parse_invite("hello"), None);
        assert_eq!(
            parse_invite("elmntl://178.54.1.2:47800,192.168.0.5/K7Q2X"),
            Some(("178.54.1.2:47800,192.168.0.5:47800".into(), "K7Q2X".into()))
        );
    }
}
