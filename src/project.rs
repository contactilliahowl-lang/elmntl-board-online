//! `.elmb` board files: one file holding the board layout and every original media file.
//!
//! Layout:
//! ```text
//! [header 16 B: "ELMBOARD" + u32 version + u32 reserved]
//! [media blob][media blob]...          original files, byte-for-byte
//! [board JSON]                          items, camera, media table (hash -> offset/len)
//! [footer 32 B: u64 json_offset, u64 json_len, u32 version, u32 reserved, "ELMBEND!"]
//! ```
//! Saving into an existing board *appends*: only media the file doesn't contain yet,
//! then a fresh JSON + footer. So re-saving a 5 GB board after moving things is instant.
//! Readers use the last valid footer; older JSON copies are dead space until
//! "Save a copy" writes a compact file.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::board::MediaId;
use crate::media::{MediaKind, Origin};

pub const EXTENSION: &str = "elmb";
const MAGIC: &[u8; 8] = b"ELMBOARD";
const FOOTER_MAGIC: &[u8; 8] = b"ELMBEND!";
const VERSION: u32 = 1;
const HEADER_LEN: u64 = 16;
const FOOTER_LEN: u64 = 32;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BoardFile {
    pub version: u32,
    #[serde(default)]
    pub app: String,
    pub camera: CameraRec,
    pub media: Vec<MediaRec>,
    pub items: Vec<ItemRec>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct CameraRec {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MediaRec {
    pub hash: String,
    pub kind: String,
    pub name: String,
    pub ext: String,
    pub offset: u64,
    pub len: u64,
    #[serde(default)]
    pub paused: bool,
    /// Paused position in seconds.
    #[serde(default)]
    pub time: f64,
    /// Playback speed (1 = normal).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub speed: f64,
    /// "Always play when out of view" (25 Dec). Not there in older files: off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always: bool,
}

fn one() -> f64 {
    1.0
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

fn is_one(v: &f64) -> bool {
    *v == 1.0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ItemRec {
    /// Stable item id (0 in boards from before ids were saved: a new one is given).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub id: u64,
    /// Media hash; None for solid-color items.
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
    /// Web links on a picture (a PDF's slides, see `pdf`). Older apps don't read them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<crate::pdf::Link>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NoteRec {
    pub text: String,
    pub size: f32,
    pub color: [u8; 4],
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

pub struct SaveMedia {
    pub id: MediaId,
    pub hash: Option<[u8; 32]>,
    pub kind: MediaKind,
    pub name: String,
    pub ext: String,
    pub origin: Origin,
    pub paused: bool,
    pub time: f64,
    pub speed: f64,
    pub always: bool,
}

pub struct SaveItem {
    pub id: u64,
    pub media: Option<MediaId>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub color: Option<[f32; 3]>,
    pub note: Option<NoteRec>,
    pub crop: Option<[f64; 4]>,
    pub stroke: Option<crate::draw::Stroke>,
    pub comment: Option<crate::comments::Comment>,
    pub links: Option<Vec<crate::pdf::Link>>,
}

pub struct SaveJob {
    pub path: PathBuf,
    /// Write a fresh compact file instead of appending.
    pub compact: bool,
    /// Media in the file that nothing on the board shows any more. Not empty = write the file
    /// anew without them; they're put aside first, so undo can still bring them back.
    pub drop: Vec<SaveMedia>,
    pub camera: CameraRec,
    pub media: Vec<SaveMedia>,
    pub items: Vec<SaveItem>,
    pub revision: u64,
}

pub struct SaveOutcome {
    pub path: PathBuf,
    pub revision: u64,
    /// Where each media now lives in the saved file.
    pub located: Vec<(MediaId, [u8; 32], u64, u64)>,
    pub bytes_written: u64,
    /// Where the ones in `SaveJob::drop` are now.
    pub aside: Vec<(MediaId, PathBuf)>,
}

fn hex(h: &[u8; 32]) -> String {
    blake3::Hash::from(*h).to_hex().to_string()
}

fn origin_hash(origin: &Origin) -> Result<[u8; 32], String> {
    let mut hasher = blake3::Hasher::new();
    match origin {
        Origin::File(p) => {
            hasher.update_reader(File::open(p).map_err(|e| format!("{}: {e}", p.display()))?).map_err(|e| e.to_string())?;
        }
        Origin::Memory(b) => {
            hasher.update(b);
        }
        Origin::Elmb { path, offset, len } => {
            let mut f = File::open(path).map_err(|e| e.to_string())?;
            f.seek(SeekFrom::Start(*offset)).map_err(|e| e.to_string())?;
            hasher.update_reader(f.take(*len)).map_err(|e| e.to_string())?;
        }
        Origin::Pending => return Err("media still loading".into()),
    }
    Ok(*hasher.finalize().as_bytes())
}

fn copy_origin(origin: &Origin, out: &mut impl Write) -> Result<u64, String> {
    match origin {
        Origin::File(p) => {
            let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
            std::io::copy(&mut f, out).map_err(|e| e.to_string())
        }
        Origin::Memory(b) => {
            out.write_all(b).map_err(|e| e.to_string())?;
            Ok(b.len() as u64)
        }
        Origin::Elmb { path, offset, len } => {
            let mut f = File::open(path).map_err(|e| e.to_string())?;
            f.seek(SeekFrom::Start(*offset)).map_err(|e| e.to_string())?;
            std::io::copy(&mut f.take(*len), out).map_err(|e| e.to_string())
        }
        Origin::Pending => Err("media still loading".into()),
    }
}

pub fn save(mut job: SaveJob) -> Result<SaveOutcome, String> {
    let drop = std::mem::take(&mut job.drop);
    if !drop.is_empty() && !job.compact {
        // Without the files of deleted items. If that doesn't work out (disk full ...), it's
        // saved the usual way.
        job.compact = true;
        match put_aside(&drop).and_then(|aside| Ok(SaveOutcome { aside, ..write_or_clear(&job)? })) {
            Ok(out) => return Ok(out),
            Err(e) => log::warn!("{}: couldn't drop deleted files: {e}", job.path.display()),
        }
        job.compact = false;
    }
    write_or_clear(&job)
}

/// Deleted media whose only copy is in the board file: into the cache (by hash).
fn put_aside(drop: &[SaveMedia]) -> Result<Vec<(MediaId, PathBuf)>, String> {
    let mut out = Vec::new();
    for m in drop {
        let Origin::Elmb { path, offset, len } = &m.origin else { continue };
        let hash = m.hash.as_ref().ok_or("no hash")?;
        // (Clips are there already: they play from it.)
        let dir = if m.kind == MediaKind::Video { "media" } else { ASIDE };
        out.push((m.id, crate::video::extract_range(path, *offset, *len, &hex(hash), &m.ext, dir)?));
    }
    Ok(out)
}

/// Cache folder for pictures that were deleted from a board file while it's open.
const ASIDE: &str = "deleted";

/// At the start: what earlier sessions put aside isn't needed any more, nor the cached copies
/// of deleted photos and videos (`forget`).
pub fn clear_aside() {
    let cache = crate::ffmpeg::cache_dir();
    let old = |p: &Path| p.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() > 2 * 24 * 3600));
    for f in std::fs::read_dir(cache.join(ASIDE)).into_iter().flatten().flatten() {
        if old(&f.path()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    forget_now(&cache);
}

/// The list of deleted media (hashes) whose copies in the cache go at the next start: until
/// then undo still finds them.
const FORGET: &str = "deleted.txt";
/// (Not more than this many waiting.)
const MAX_FORGET: usize = 20_000;

/// Photos and videos deleted from a board (saved without them): their cached copies (the
/// clip taken out of the board file, the small previews, the copy put aside) go next time.
pub fn forget(hashes: &[[u8; 32]]) {
    if !hashes.is_empty() {
        forget_in(&crate::ffmpeg::cache_dir(), hashes);
    }
}

fn forget_in(cache: &Path, hashes: &[[u8; 32]]) {
    let list = cache.join(FORGET);
    let mut all: Vec<String> = std::fs::read_to_string(&list).unwrap_or_default().lines().map(str::to_string).collect();
    for h in hashes {
        let h = hex(h);
        if !all.contains(&h) {
            all.push(h);
        }
    }
    let from = all.len().saturating_sub(MAX_FORGET);
    let _ = std::fs::write(&list, all[from..].join("\n"));
}

/// Remove the cached copies on the list (a file in use stays on it for the next time).
fn forget_now(cache: &Path) {
    let list = cache.join(FORGET);
    let Ok(text) = std::fs::read_to_string(&list) else { return };
    let mut left = Vec::new();
    for h in text.lines().map(str::trim).filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
        let mut ok = true;
        for dir in ["media", "proxies", ASIDE] {
            for f in std::fs::read_dir(cache.join(dir)).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                if (name.starts_with(&format!("{h}.")) || name.starts_with(&format!("{h}_"))) && std::fs::remove_file(f.path()).is_err() {
                    ok = false;
                }
            }
        }
        if !ok {
            left.push(h.to_string());
        }
    }
    let _ = if left.is_empty() { std::fs::remove_file(&list) } else { std::fs::write(&list, left.join("\n")) };
}

fn write_or_clear(job: &SaveJob) -> Result<SaveOutcome, String> {
    let tmp = tmp_path(&job.path);
    let r = write_board(job);
    if r.is_err() {
        let _ = std::fs::remove_file(tmp); // half a new file (disk full ...): the old one is intact
    }
    r
}

fn tmp_path(path: &Path) -> PathBuf {
    path.with_extension("elmb.tmp")
}

fn write_board(job: &SaveJob) -> Result<SaveOutcome, String> {
    // 1. Hash everything that doesn't have a hash yet.
    let mut hashes: HashMap<MediaId, [u8; 32]> = HashMap::new();
    for m in &job.media {
        let h = match m.hash {
            Some(h) => h,
            None => origin_hash(&m.origin).map_err(|e| format!("{}: {e}", m.name))?,
        };
        hashes.insert(m.id, h);
    }

    // 2. Append to the existing file, or start a fresh one.
    let existing = if job.compact { None } else { load(&job.path).ok() };
    let (mut writer, mut pos, tmp_path, mut stored): (BufWriter<File>, u64, Option<PathBuf>, HashMap<String, (u64, u64)>) =
        match existing {
            Some(board) => {
                let f = OpenOptions::new().write(true).open(&job.path).map_err(|e| e.to_string())?;
                let end = f.metadata().map_err(|e| e.to_string())?.len();
                let mut w = BufWriter::with_capacity(1 << 20, f);
                w.seek(SeekFrom::Start(end)).map_err(|e| e.to_string())?;
                let stored = board.media.iter().map(|m| (m.hash.clone(), (m.offset, m.len))).collect();
                (w, end, None, stored)
            }
            None => {
                let tmp = tmp_path(&job.path);
                let f = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
                let mut w = BufWriter::with_capacity(1 << 20, f);
                w.write_all(MAGIC).map_err(|e| e.to_string())?;
                w.write_all(&VERSION.to_le_bytes()).map_err(|e| e.to_string())?;
                w.write_all(&0u32.to_le_bytes()).map_err(|e| e.to_string())?;
                (w, HEADER_LEN, Some(tmp), HashMap::new())
            }
        };
    let start_pos = pos;

    // 3. Media blobs (deduplicated by hash).
    let mut records = Vec::new();
    let mut located = Vec::new();
    for m in &job.media {
        let h = hashes[&m.id];
        let key = hex(&h);
        let (offset, len) = match stored.get(&key) {
            Some(&loc) => loc,
            None => {
                let len = copy_origin(&m.origin, &mut writer).map_err(|e| format!("{}: {e}", m.name))?;
                let loc = (pos, len);
                pos += len;
                stored.insert(key.clone(), loc);
                loc
            }
        };
        located.push((m.id, h, offset, len));
        if !records.iter().any(|r: &MediaRec| r.hash == key) {
            records.push(MediaRec {
                hash: key,
                kind: m.kind.as_str().into(),
                name: m.name.clone(),
                ext: m.ext.clone(),
                offset,
                len,
                paused: m.paused,
                time: m.time,
                speed: m.speed,
                always: m.always,
            });
        }
    }

    // 4. Board JSON + footer.
    let items = job
        .items
        .iter()
        .map(|it| ItemRec {
            id: it.id,
            // (Older apps skip an item whose file they don't have: they never show comments.)
            media: if it.comment.is_some() { Some(crate::comments::FILE_KEY.to_string()) } else { it.media.and_then(|id| hashes.get(&id)).map(hex) },
            x: it.x,
            y: it.y,
            w: it.w,
            h: it.h,
            color: it.color,
            note: it.note.clone(),
            crop: it.crop,
            stroke: it.stroke.clone(),
            comment: it.comment.clone(),
            links: it.links.clone(),
        })
        .collect();
    let board = BoardFile {
        version: VERSION,
        app: format!("ELMNTL Board {}", env!("CARGO_PKG_VERSION")),
        camera: job.camera,
        media: records,
        items,
    };
    let json = serde_json::to_vec(&board).map_err(|e| e.to_string())?;
    let json_offset = pos;
    writer.write_all(&json).map_err(|e| e.to_string())?;
    pos += json.len() as u64;
    let mut footer = Vec::with_capacity(FOOTER_LEN as usize);
    footer.extend_from_slice(&json_offset.to_le_bytes());
    footer.extend_from_slice(&(json.len() as u64).to_le_bytes());
    footer.extend_from_slice(&VERSION.to_le_bytes());
    footer.extend_from_slice(&0u32.to_le_bytes());
    footer.extend_from_slice(FOOTER_MAGIC);
    writer.write_all(&footer).map_err(|e| e.to_string())?;
    pos += FOOTER_LEN;
    let file = writer.into_inner().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);

    if let Some(tmp) = tmp_path {
        std::fs::rename(&tmp, &job.path).map_err(|e| e.to_string())?;
    }

    Ok(SaveOutcome { path: job.path.clone(), revision: job.revision, located, bytes_written: pos - start_pos, aside: Vec::new() })
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

const MAX_BOARD_JSON: u64 = 64 * 1024 * 1024;

pub fn load(path: &Path) -> Result<BoardFile, String> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut header = [0u8; 8];
    f.read_exact(&mut header).map_err(|_| "not an ELMNTL board file".to_string())?;
    if &header != MAGIC {
        return Err("not an ELMNTL board file".into());
    }
    let (json_offset, json_len) = find_footer(&mut f, len)?;
    if json_len > MAX_BOARD_JSON {
        return Err("board metadata is too large".into());
    }
    f.seek(SeekFrom::Start(json_offset)).map_err(|e| e.to_string())?;
    let mut json = vec![0u8; json_len as usize];
    f.read_exact(&mut json).map_err(|e| e.to_string())?;
    let mut board: BoardFile = serde_json::from_slice(&json).map_err(|e| format!("corrupt board data: {e}"))?;
    if board.version > VERSION {
        return Err("this board was saved by a newer version of ELMNTL Board".into());
    }
    // Validate media entries from untrusted .elmb files against bounds and path traversal.
    for m in &mut board.media {
        if !crate::online::valid_key(&m.hash) {
            return Err("corrupt board data: invalid media hash".into());
        }
        if m.offset < HEADER_LEN || m.offset.checked_add(m.len).is_none_or(|end| end > len) {
            return Err("corrupt board data: media range out of bounds".into());
        }
        m.ext = crate::media::safe_media_ext(&m.ext, m.kind == "video");
    }
    Ok(board)
}

fn parse_footer(buf: &[u8], footer_pos: u64) -> Option<(u64, u64)> {
    if buf.len() < FOOTER_LEN as usize || &buf[24..32] != FOOTER_MAGIC {
        return None;
    }
    let off = u64::from_le_bytes(buf[0..8].try_into().ok()?);
    let len = u64::from_le_bytes(buf[8..16].try_into().ok()?);
    (off >= HEADER_LEN && off.checked_add(len) == Some(footer_pos)).then_some((off, len))
}

/// The footer at the end of the file; if the tail is damaged (crash mid-save),
/// scan backwards for the last intact footer.
fn find_footer(f: &mut File, file_len: u64) -> Result<(u64, u64), String> {
    if file_len < HEADER_LEN + FOOTER_LEN {
        return Err("board file is empty or truncated".into());
    }
    let mut buf = vec![0u8; FOOTER_LEN as usize];
    f.seek(SeekFrom::Start(file_len - FOOTER_LEN)).map_err(|e| e.to_string())?;
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    if let Some(loc) = parse_footer(&buf, file_len - FOOTER_LEN) {
        return Ok(loc);
    }
    log::warn!("board footer damaged, scanning for the last good save");
    const CHUNK: u64 = 4 << 20;
    let mut end = file_len;
    while end > HEADER_LEN {
        let start = end.saturating_sub(CHUNK).max(HEADER_LEN);
        let mut chunk = vec![0u8; (end - start) as usize];
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        f.read_exact(&mut chunk).map_err(|e| e.to_string())?;
        for i in (0..chunk.len().saturating_sub(7)).rev() {
            if &chunk[i..i + 8] == FOOTER_MAGIC {
                let magic_pos = start + i as u64;
                if magic_pos < 24 {
                    continue;
                }
                let footer_pos = magic_pos - 24;
                let mut fb = vec![0u8; FOOTER_LEN as usize];
                f.seek(SeekFrom::Start(footer_pos)).map_err(|e| e.to_string())?;
                if f.read_exact(&mut fb).is_ok()
                    && let Some(loc) = parse_footer(&fb, footer_pos) {
                        return Ok(loc);
                    }
            }
        }
        // Overlap chunks by 31 bytes so a footer straddling a boundary is found.
        end = if start == HEADER_LEN { HEADER_LEN } else { start + FOOTER_LEN - 1 };
    }
    Err("no intact save found in this file".into())
}

pub fn parse_hash(s: &str) -> Option<[u8; 32]> {
    blake3::Hash::from_hex(s).ok().map(|h| *h.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(path: &Path, media: Vec<SaveMedia>, compact: bool) -> SaveJob {
        let items = media
            .iter()
            .enumerate()
            .map(|(i, m)| SaveItem { id: i as u64 + 1, media: Some(m.id), x: i as f64, y: 0.0, w: 10.0, h: 10.0, color: None, note: None, crop: (i == 1).then_some([0.25, 0.0, 1.0, 0.5]), stroke: None, comment: None, links: None })
            .collect();
        SaveJob { path: path.to_path_buf(), compact, drop: Vec::new(), camera: CameraRec { x: 1.0, y: 2.0, zoom: 0.5 }, media, items, revision: 1 }
    }

    fn mem(id: MediaId, bytes: &[u8]) -> SaveMedia {
        SaveMedia {
            id,
            hash: None,
            kind: MediaKind::Image,
            name: format!("m{id}"),
            ext: "png".into(),
            origin: Origin::Memory(std::sync::Arc::new(bytes.to_vec())),
            paused: false,
            time: 0.0,
            speed: 1.0,
            always: false,
        }
    }

    /// Files of deleted items: the file is written anew over itself, reading from itself.
    #[test]
    fn cleaning_a_file_in_place() {
        let dir = std::env::temp_dir().join(format!("elmb-clean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.elmb");
        let (a, b) = (vec![1u8; 500_000], vec![2u8; 3_000]);
        let out = save(job(&path, vec![mem(1, &a), mem(2, &b)], true)).unwrap();
        let (_, hash, offset, len) = out.located[1];
        let stored = SaveMedia { hash: Some(hash), origin: Origin::Elmb { path: path.clone(), offset, len }, ..mem(2, b"") };
        let out = save(job(&path, vec![stored], true)).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size < 10_000 && size == HEADER_LEN + out.bytes_written, "{size}");
        assert_eq!(crate::media::read_range(&path, out.located[0].2, out.located[0].3).unwrap(), b);
        assert_eq!(load(&path).unwrap().items.len(), 1);

        // It fails: the board file is as it was, no half file stays.
        let bad = SaveMedia { origin: Origin::File(dir.join("missing.png")), ..mem(3, b"") };
        assert!(save(job(&path, vec![bad], true)).is_err());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cached_copies_of_deleted_media_go_at_the_next_start() {
        let cache = std::env::temp_dir().join(format!("elmntl-forget-{}", std::process::id()));
        let (a, b) = ([1u8; 32], [2u8; 32]);
        for dir in ["media", "proxies", ASIDE] {
            std::fs::create_dir_all(cache.join(dir)).unwrap();
        }
        let files = [
            cache.join("media").join(format!("{}.mp4", hex(&a))),
            cache.join("proxies").join(format!("{}_180.mp4", hex(&a))),
            cache.join("proxies").join(format!("{}_360.mp4", hex(&a))),
            cache.join(ASIDE).join(format!("{}.png", hex(&a))),
        ];
        let keep = cache.join("media").join(format!("{}.mp4", hex(&b)));
        for f in files.iter().chain([&keep]) {
            std::fs::write(f, b"x").unwrap();
        }
        forget_in(&cache, &[a]);
        forget_in(&cache, &[a]); // (once on the list)
        assert_eq!(std::fs::read_to_string(cache.join(FORGET)).unwrap(), hex(&a));
        assert!(files.iter().all(|f| f.exists()), "undo still needs them in this session");
        forget_now(&cache);
        assert!(files.iter().all(|f| !f.exists()) && keep.exists());
        assert!(!cache.join(FORGET).exists());
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn roundtrip_append_and_recover() {
        let dir = std::env::temp_dir().join(format!("elmb-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.elmb");

        // First save: two blobs (one duplicated -> stored once). "big" makes rewrites obvious.
        let big = vec![7u8; 100_000];
        let out = save(job(&path, vec![mem(1, &big), mem(2, b"world"), mem(3, &big)], true)).unwrap();
        let b = load(&path).unwrap();
        assert_eq!(b.media.len(), 2);
        assert_eq!(b.items.len(), 3);
        assert_eq!((b.items[0].crop, b.items[1].crop), (None, Some([0.25, 0.0, 1.0, 0.5])));
        assert_eq!(out.located[0].2, out.located[2].2, "duplicate shares storage");
        let size1 = std::fs::metadata(&path).unwrap().len();

        // Append save with one new blob: old blobs are not rewritten.
        save(job(&path, vec![mem(1, &big), mem(4, b"new!")], false)).unwrap();
        let b2 = load(&path).unwrap();
        assert_eq!(b2.media.len(), 2);
        let size2 = std::fs::metadata(&path).unwrap().len();
        assert!(size2 > size1 && size2 - size1 < 2_000, "append adds only the new blob + json, not the 100 KB blob again");
        let new = b2.media.iter().find(|m| m.len == 4).unwrap();
        assert_eq!(crate::media::read_range(&path, new.offset, new.len).unwrap(), b"new!");

        // Simulate a crash mid-append: garbage at the end -> previous save is recovered.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"partial garbage without footer").unwrap();
        drop(f);
        let b3 = load(&path).unwrap();
        assert_eq!(b3.media.len(), 2);

        // Compact copy drops dead space.
        let path2 = dir.join("c.elmb");
        save(job(&path2, vec![mem(1, &big), mem(4, b"new!")], true)).unwrap();
        assert!(std::fs::metadata(&path2).unwrap().len() < size2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
