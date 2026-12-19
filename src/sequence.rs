//! Image sequences (rendered frames): from one frame the whole sequence is found, like After
//! Effects does, and made into an mp4 clip in the background. So a board only ever holds a
//! normal video, and teammates on a live board get that.
//!
//! Where a clip's frames are stays on this PC (`Links`: sequences.json, by the clip's hash; never
//! in a board file, never sent). With it the clip has a Refresh button: look in the folder
//! again, make a new clip, put it in the old one's place.

use crate::board::MediaId;
use crate::{ffmpeg, media, video};
use crossbeam_channel::{Receiver, bounded};
use glam::DVec2;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Formats that can be frames. The app shows `media::IMAGE_EXTENSIONS` as single pictures too;
/// the others (EXR, TIFF, TGA, DPX) only as a sequence.
pub const EXTENSIONS: [&str; 10] = ["png", "jpg", "jpeg", "exr", "tif", "tiff", "tga", "dpx", "webp", "bmp"];
/// Frames per second to choose from.
pub const RATES: [u32; 6] = [12, 24, 25, 30, 50, 60];

/// So many frames make a sequence: names like `shot_0001`, ones like `Slide 1` (more: those are
/// often just a few pictures), and files picked together by hand.
const MIN_PADDED: usize = 3;
const MIN_PLAIN: usize = 12;
const MIN_PICKED: usize = 8;
/// More frames missing in a row than this: what comes after is another sequence.
const MAX_GAP: u32 = 50;
const MAX_FRAMES: u32 = 100_000;
/// Longest side of the clip (graphics cards don't decode bigger H.264).
const MAX_SIDE: u32 = 4096;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    pub folder: PathBuf,
    /// A frame's name is `prefix` + number (at least `pad` digits) + "." + `ext`.
    pub prefix: String,
    pub pad: usize,
    pub ext: String,
    pub first: u32,
    pub last: u32,
    /// Frames that are there (missing ones: the frame before is held).
    pub count: u32,
    /// Only some frames were picked: Refresh keeps to `first..=last`.
    pub picked: bool,
}

/// "shot_0012.png" -> ("shot_", "0012", "png")
fn parse(name: &str) -> Option<(&str, &str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &stem[prefix.len()..];
    let known = EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str());
    (known && !digits.is_empty() && digits.len() <= 9).then_some((prefix, digits, ext))
}

fn file_name(p: &Path) -> Option<&str> {
    p.file_name()?.to_str()
}

/// The numbers in `all` (digits as written) that go with `pad`, sorted.
fn numbers(all: &[String], pad: usize) -> Vec<u32> {
    let mut v: Vec<u32> = all.iter().filter_map(|d| d.parse().ok().filter(|n: &u32| format!("{n:0pad$}") == **d)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The stretch of `nums` (sorted) around `n`, with no gap bigger than `MAX_GAP`.
fn stretch(nums: &[u32], n: u32) -> &[u32] {
    let Ok(i) = nums.binary_search(&n) else { return &[] };
    let apart = |a: u32, b: u32| b - a > MAX_GAP + 1;
    let from = (1..=i).rev().find(|&k| apart(nums[k - 1], nums[k])).unwrap_or(0);
    let to = (i + 1..nums.len()).find(|&k| apart(nums[k - 1], nums[k])).unwrap_or(nums.len());
    &nums[from..to]
}

/// The sequence the frame `digits` belongs to: (pad, its numbers).
fn best(all: &[String], digits: &str) -> (usize, Vec<u32>) {
    let n: u32 = digits.parse().unwrap_or(0);
    // "0012" says how many digits it has, "120" may be from 0120, 120 or 00..99, 100, ...
    let known = digits.len() > 1 && digits.starts_with('0');
    let pads = if known { digits.len()..=digits.len() } else { 1..=digits.len() };
    let mut found = (digits.len(), Vec::new());
    for pad in pads.rev() {
        let nums = numbers(all, pad);
        let s = stretch(&nums, n);
        if s.len() > found.1.len() {
            found = (pad, s.to_vec());
        }
    }
    found
}

fn digits_in(folder: &Path, prefix: &str, ext: &str) -> Vec<String> {
    let names = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.file_name());
    names
        .filter_map(|f| parse(f.to_str()?).filter(|(p, _, e)| *p == prefix && *e == ext).map(|(_, d, _)| d.to_string()))
        .collect()
}

impl Sequence {
    fn new(folder: &Path, prefix: &str, ext: &str, pad: usize, nums: &[u32], picked: bool) -> Option<Self> {
        let (first, last) = (*nums.first()?, *nums.last()?);
        (last - first < MAX_FRAMES).then(|| Self {
            folder: folder.to_path_buf(),
            prefix: prefix.into(),
            pad,
            ext: ext.into(),
            first,
            last,
            count: nums.len() as u32,
            picked,
        })
    }

    /// The app can show its frames as single pictures too.
    pub fn single(&self) -> bool {
        media::IMAGE_EXTENSIONS.contains(&self.ext.to_ascii_lowercase().as_str())
    }

    /// Enough frames, not too many holes, and the pictures look like frames.
    fn looks_right(&self, min_padded: usize, min_plain: usize) -> bool {
        let min = if !self.single() { 2 } else if self.pad >= 3 { min_padded } else { min_plain };
        if (self.count as usize) < min || self.count * 2 < self.length() {
            return false;
        }
        if !self.single() {
            return true;
        }
        // Photos from a camera are numbered as well.
        let ends = [self.frame(self.first), self.frame(self.last)];
        if ends.iter().any(|p| media::from_camera(p)) {
            return false;
        }
        let [a, b] = ends.map(|p| media::probe_dimensions(&p));
        a.is_none() || b.is_none() || a == b
    }

    pub fn frame(&self, n: u32) -> PathBuf {
        self.folder.join(format!("{}{n:0pad$}.{}", self.prefix, self.ext, pad = self.pad))
    }

    /// Length of the clip in frames.
    pub fn length(&self) -> u32 {
        self.last - self.first + 1
    }

    pub fn missing(&self) -> u32 {
        self.length().saturating_sub(self.count)
    }

    fn range(&self) -> String {
        format!("[{:0pad$}-{:0pad$}]", self.first, self.last, pad = self.pad)
    }

    /// "shot_[0001-0240].exr", like After Effects writes it.
    pub fn label(&self) -> String {
        format!("{}{}.{}", self.prefix, self.range(), self.ext)
    }

    /// The clip's name: "shot_[0001-0240].mp4" (frames that are only numbers: the folder's name).
    fn clip_name(&self) -> String {
        let folder = || self.folder.file_name().map(|f| format!("{} ", f.to_string_lossy())).unwrap_or_default();
        let prefix = if self.prefix.is_empty() { folder() } else { self.prefix.clone() };
        let short: String = prefix.chars().take(80).collect();
        format!("{short}{}.mp4", self.range())
    }

    /// What's in the folder now: more frames, fewer, other ones.
    fn again(&self) -> Result<Sequence, String> {
        let mut all = numbers(&digits_in(&self.folder, &self.prefix, &self.ext), self.pad);
        if self.picked {
            all.retain(|n| (self.first..=self.last).contains(n));
        }
        let near = all.iter().copied().min_by_key(|n| {
            if *n < self.first { self.first - n } else { n.saturating_sub(self.last) }
        });
        near.and_then(|n| Sequence::new(&self.folder, &self.prefix, &self.ext, self.pad, stretch(&all, n), self.picked))
            .ok_or_else(|| format!("the frames aren't in {} any more", self.folder.display()))
    }
}

/// The sequence one dropped frame belongs to (its whole folder is looked at).
pub fn find(path: &Path) -> Option<Sequence> {
    let (prefix, digits, ext) = parse(file_name(path)?)?;
    let folder = path.parent()?;
    let (pad, nums) = best(&digits_in(folder, prefix, ext), digits);
    Sequence::new(folder, prefix, ext, pad, &nums, false).filter(|s| s.looks_right(MIN_PADDED, MIN_PLAIN))
}

/// Several dropped files: the sequences among them, and what's left over.
pub fn group(paths: Vec<PathBuf>) -> (Vec<Sequence>, Vec<PathBuf>) {
    let mut groups: BTreeMap<(PathBuf, String, String), Vec<(String, PathBuf)>> = BTreeMap::new();
    let mut rest = Vec::new();
    for p in paths {
        match file_name(&p).and_then(parse).zip(p.parent()) {
            Some(((prefix, digits, ext), folder)) => {
                let (key, digits) = ((folder.to_path_buf(), prefix.to_string(), ext.to_string()), digits.to_string());
                groups.entry(key).or_default().push((digits, p));
            }
            None => rest.push(p),
        }
    }
    let mut seqs = Vec::new();
    for ((folder, prefix, ext), mut files) in groups {
        if files.len() < 2 {
            rest.extend(files.into_iter().map(|f| f.1));
            continue;
        }
        let there = digits_in(&folder, &prefix, &ext);
        while let Some((digits, _)) = files.first() {
            let all: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
            let (pad, nums) = best(&all, digits);
            let picked = best(&there, digits).1 != nums;
            let seq = Sequence::new(&folder, &prefix, &ext, pad, &nums, picked).filter(|s| s.looks_right(MIN_PICKED, MIN_PLAIN));
            let before = files.len();
            files.retain(|(d, p)| {
                let here = d.parse().is_ok_and(|n: u32| nums.binary_search(&n).is_ok() && format!("{n:0pad$}") == *d);
                if here && seq.is_none() {
                    rest.push(p.clone());
                }
                !here
            });
            seqs.extend(seq);
            if files.len() == before {
                rest.push(files.remove(0).1);
            }
        }
    }
    rest.sort();
    (seqs, rest)
}

// ---------------------------------------------------------------------------
// Which clip came from which frames
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    /// The clip's content hash (hex).
    clip: String,
    pub seq: Sequence,
    pub fps: u32,
}

/// On this PC only. Older clips stay in the list: after an undo they can be refreshed as well.
pub struct Links {
    file: PathBuf,
    list: Vec<Link>,
}

const MAX_LINKS: usize = 2000;

impl Links {
    pub fn load() -> Self {
        Self::load_from(ffmpeg::app_dir().join("sequences.json"))
    }

    fn load_from(file: PathBuf) -> Self {
        let list = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, list }
    }

    pub fn get(&self, hash: &[u8; 32]) -> Option<&Link> {
        if self.list.is_empty() {
            return None;
        }
        let hash = blake3::Hash::from(*hash).to_hex();
        self.list.iter().rev().find(|l| l.clip == hash.as_str())
    }

    pub fn add(&mut self, hash: &[u8; 32], seq: Sequence, fps: u32) {
        let clip = blake3::Hash::from(*hash).to_hex().to_string();
        self.list.retain(|l| l.clip != clip);
        self.list.push(Link { clip, seq, fps });
        let extra = self.list.len().saturating_sub(MAX_LINKS);
        self.list.drain(..extra);
        let saved = serde_json::to_vec(&self.list).map_err(std::io::Error::other).and_then(|b| std::fs::write(&self.file, b));
        if let Err(e) = saved {
            log::warn!("can't write {}: {e}", self.file.display());
        }
    }
}

// ---------------------------------------------------------------------------
// Making the clips
// ---------------------------------------------------------------------------

/// What to do with the clip.
#[derive(Clone, Debug)]
pub enum Goal {
    /// A new one: its centre, the longest side it may have on the board, and whether it looks
    /// for free space there.
    New { at: DVec2, side: f64, beside: bool },
    /// In place of this one.
    Refresh(MediaId),
}

pub struct Order {
    /// Tab whose board it's for.
    pub owner: u64,
    pub goal: Goal,
    pub seq: Sequence,
    pub fps: u32,
    /// Only the rate changes: this clip file, and the rate it has.
    pub retime: Option<(PathBuf, u32)>,
}

pub struct Clip {
    pub path: PathBuf,
    pub name: String,
    pub hash: [u8; 32],
    pub size: (u32, u32),
    /// The frames as they were found when it was made.
    pub seq: Sequence,
}

enum Note {
    Progress(f32),
    Done(Result<Clip, String>),
}

struct Job {
    order: Order,
    progress: f32,
    stop: Arc<AtomicBool>,
    rx: Receiver<Note>,
}

/// One clip is made at a time (ffmpeg uses the whole processor for it), the others wait.
#[derive(Default)]
pub struct Maker {
    waiting: VecDeque<Order>,
    job: Option<Job>,
}

impl Maker {
    pub fn add(&mut self, order: Order) {
        self.waiting.push_back(order);
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || !self.waiting.is_empty()
    }

    /// "making a clip from shot_[0001-0240].png 43%"
    pub fn note(&self) -> Option<String> {
        let j = self.job.as_ref()?;
        let what = match &j.order {
            Order { retime: Some(_), .. } => return Some(format!("changing to {} fps", j.order.fps)),
            Order { goal: Goal::Refresh(_), .. } => "refreshing",
            _ => "making a clip from",
        };
        let more = if self.waiting.is_empty() { String::new() } else { format!(" (+{} more)", self.waiting.len()) };
        Some(format!("{what} {} {:.0}%{more}", j.order.seq.label(), j.progress * 100.0))
    }

    /// This clip is being refreshed (or waits for it).
    pub fn refreshing(&self, mid: MediaId) -> bool {
        self.job.iter().map(|j| &j.order).chain(&self.waiting).any(|o| matches!(o.goal, Goal::Refresh(m) if m == mid))
    }

    pub fn cancel_all(&mut self) {
        self.waiting.clear();
        if let Some(j) = self.job.take() {
            j.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Starts the next one. Some(...) when one is done.
    pub fn poll(&mut self) -> Option<(Order, Result<Clip, String>)> {
        if self.job.is_none() {
            let order = self.waiting.pop_front()?;
            let (tx, rx) = bounded(64);
            let stop = Arc::new(AtomicBool::new(false));
            let (seq, fps, retime, stopped) = (order.seq.clone(), order.fps, order.retime.clone(), stop.clone());
            let _ = std::thread::Builder::new().name("sequence".into()).spawn(move || {
                let progress = |p| {
                    let _ = tx.try_send(Note::Progress(p));
                };
                let dir = crate::grab::grabs_dir().join(FOLDER);
                let r = ffmpeg::wait_ready().and_then(|ff| match retime {
                    Some((clip, from)) => change_rate(&ff, &clip, seq, from, fps, &dir),
                    None => make(&ff, &seq, fps, &dir, &progress, &stopped),
                });
                let _ = tx.send(Note::Done(r));
            });
            self.job = Some(Job { order, progress: 0.0, stop, rx });
        }
        let j = self.job.as_mut()?;
        let result = loop {
            match j.rx.try_recv() {
                Ok(Note::Progress(p)) => j.progress = p,
                Ok(Note::Done(r)) => break r,
                Err(crossbeam_channel::TryRecvError::Empty) => return None,
                Err(_) => break Err("it stopped unexpectedly".into()),
            }
        };
        self.job.take().map(|j| (j.order, result))
    }
}

/// In the downloads folder: the clips leave it once the board file has them (`grab::tidy_grabs`).
const FOLDER: &str = "Sequences";

/// Look in the folder again, then make the clip in `dir`.
fn make(ff: &Path, seq: &Sequence, fps: u32, dir: &Path, progress: &dyn Fn(f32), stop: &AtomicBool) -> Result<Clip, String> {
    let seq = seq.again()?;
    // (The first frame that can be read: one that's being written right now can't.)
    let frames = || (seq.first..=seq.last).map(|n| seq.frame(n)).filter(|p| p.is_file());
    let info = frames().take(20).find_map(|p| ffmpeg::probe(ff, &p).ok()).ok_or("the frames can't be read")?;
    let size = fit(info.width, info.height);
    let (path, name) = new_file(&seq, dir)?;

    // Whole: ffmpeg reads the frames by their pattern (fast). With holes: a list where the
    // frame before stands in.
    let list = path.with_extension("txt");
    let input = if seq.missing() == 0 {
        let plain = |s: &str| s.replace('%', "%%");
        let name = format!("{}%0{}d.{}", plain(&seq.prefix), seq.pad, plain(&seq.ext));
        ffmpeg::Frames::Pattern { path: Path::new(&plain(&seq.folder.to_string_lossy())).join(name), first: seq.first }
    } else {
        let mut text = String::from("ffconcat version 1.0\n");
        let mut shown = seq.frame(seq.first);
        for n in seq.first..=seq.last {
            let p = seq.frame(n);
            if p.is_file() {
                shown = p;
            }
            let p = shown.to_string_lossy().replace('\\', "/").replace('\'', r"'\''");
            text.push_str(&format!("file 'file:{p}'\nduration {:.6}\n", 1.0 / fps as f64));
        }
        std::fs::write(&list, text).map_err(|e| e.to_string())?;
        ffmpeg::Frames::List(list.clone())
    };
    let linear = seq.ext.eq_ignore_ascii_case("exr");
    let made = ffmpeg::frames_to_clip(ff, &input, linear, fps, seq.length(), size, &path, progress, stop);
    let _ = std::fs::remove_file(&list);
    made?;
    let hash = video::hash_file(&path)?;
    Ok(Clip { path, name, hash, size, seq })
}

/// A copy of the clip in the folder with its frames: "shot_[0001-0240] 24fps.mp4". Nothing is
/// overwritten ("... (2).mp4"); exported before and still the same: that file.
pub fn export(clip: &Path, seq: &Sequence, fps: u32) -> Result<PathBuf, String> {
    if !seq.folder.is_dir() {
        return Err("the folder with its frames isn't there any more".into());
    }
    let name = export_name(seq, fps);
    let stem = name.trim_end_matches(".mp4");
    let size = std::fs::metadata(clip).map_err(|e| e.to_string())?.len();
    let hash = video::hash_file(clip)?;
    for k in 1.. {
        let file = seq.folder.join(if k == 1 { format!("{stem}.mp4") } else { format!("{stem} ({k}).mp4") });
        match std::fs::metadata(&file) {
            Ok(m) if m.len() == size && video::hash_file(&file) == Ok(hash) => return Ok(file),
            Ok(_) => continue,
            Err(_) => {}
        }
        return copy_whole(clip, file);
    }
    Err("no free name".into())
}

/// The name Export gives the file.
pub fn export_name(seq: &Sequence, fps: u32) -> String {
    format!("{} {fps}fps.mp4", clip_file(seq).trim_end_matches(".mp4"))
}

/// A copy of the clip as the file picked in "Save as". A file that's there is replaced: the
/// dialog asked. (Not for a name it didn't see, with the missing .mp4 added.)
pub fn export_as(clip: &Path, picked: &Path) -> Result<PathBuf, String> {
    let name = picked.file_name().ok_or("no name")?.to_string_lossy();
    let file = if name.to_lowercase().ends_with(".mp4") { picked.to_path_buf() } else { picked.with_file_name(format!("{name}.mp4")) };
    if file != picked && file.exists() {
        return Err(format!("{name}.mp4 is already there"));
    }
    // (Picked the clip itself: that's it already.)
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(clip), std::fs::canonicalize(&file))
        && a == b
    {
        return Ok(file);
    }
    copy_whole(clip, file)
}

/// Copied under its name only when it's whole.
fn copy_whole(clip: &Path, file: PathBuf) -> Result<PathBuf, String> {
    let part = file.with_extension("mp4.part");
    let done = std::fs::copy(clip, &part).and_then(|_| std::fs::rename(&part, &file));
    done.map(|()| file).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })
}

/// The clip's name, as a file may be called.
fn clip_file(seq: &Sequence) -> String {
    seq.clip_name().chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect()
}

/// Where a clip of `seq` goes, and its name on the board. Always a new file: the old clip may
/// be playing.
fn new_file(seq: &Sequence, dir: &Path) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let name = clip_file(seq);
    let stem = name.trim_end_matches(".mp4");
    let numbered = |k: u32| dir.join(if k == 1 { name.clone() } else { format!("{stem} ({k}).mp4") });
    let path = (1..).map(numbered).find(|p| !p.exists()).ok_or("no free name")?;
    Ok((path, name))
}

/// The clip at another rate. (Its frames aren't needed for that.)
fn change_rate(ff: &Path, clip: &Path, seq: Sequence, from: u32, to: u32, dir: &Path) -> Result<Clip, String> {
    let info = ffmpeg::probe(ff, clip)?;
    let (path, name) = new_file(&seq, dir)?;
    ffmpeg::retime(ff, clip, from, to, &path)?;
    let hash = video::hash_file(&path)?;
    if let Ok(old) = video::hash_file(clip) {
        let proxies = |h: [u8; 32]| ffmpeg::proxy_paths(&blake3::Hash::from(h).to_hex());
        ffmpeg::retime_proxies(ff, &proxies(old), from, to, &proxies(hash));
    }
    Ok(Clip { path, name, hash, size: (info.width, info.height), seq })
}

/// Even sides (H.264 needs that), not longer than `MAX_SIDE`.
fn fit(w: u32, h: u32) -> (u32, u32) {
    let k = (MAX_SIDE as f64 / w.max(h).max(1) as f64).min(1.0);
    let side = |v: u32| (((v as f64 * k).round() as u32) & !1).max(2);
    (side(w), side(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("elmntl-seq-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A frame of one colour.
    fn frame(p: &Path, w: u32, h: u32, c: [u8; 4]) {
        image::RgbaImage::from_pixel(w, h, image::Rgba(c)).save(p).unwrap();
    }

    const BLACK: [u8; 4] = [0, 0, 0, 255];

    #[test]
    fn names() {
        assert_eq!(parse("shot_0012.png"), Some(("shot_", "0012", "png")));
        assert_eq!(parse("a.b.7.EXR"), Some(("a.b.", "7", "EXR")));
        assert_eq!(parse("0001.tif"), Some(("", "0001", "tif")));
        assert_eq!(parse("IMG (3).png"), None);
        assert_eq!(parse("clip_0001.mp4"), None);
        assert_eq!(parse("1735468712345678.png"), None, "a time, not a frame");
        assert_eq!(parse("png"), None);
    }

    #[test]
    fn padding_and_gaps() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(best(&s(&["098", "099", "100", "101"]), "100"), (3, vec![98, 99, 100, 101]));
        assert_eq!(best(&s(&["98", "99", "100", "101"]), "100"), (2, vec![98, 99, 100, 101]));
        assert_eq!(best(&s(&["9998", "9999", "10000"]), "10000"), (4, vec![9998, 9999, 10000]));
        assert_eq!(best(&s(&["0001", "0002", "2", "3"]), "0001"), (4, vec![1, 2]));
        assert_eq!(stretch(&[1, 2, 3, 40, 200, 201], 2), [1, 2, 3, 40]);
        assert_eq!(stretch(&[1, 2, 3, 40, 200, 201], 201), [200, 201]);
    }

    #[test]
    fn one_frame_finds_all() {
        let dir = folder("find");
        for n in 1..=10 {
            frame(&dir.join(format!("r_{n:04}.png")), 8, 8, BLACK);
            frame(&dir.join(format!("Slide {n}.png")), 8, 8, BLACK);
            std::fs::write(dir.join(format!("x.{n:03}.exr")), b"").unwrap();
        }
        frame(&dir.join("r_final.png"), 8, 8, BLACK);
        let s = find(&dir.join("r_0001.png")).unwrap();
        assert_eq!((s.label().as_str(), s.count, s.missing(), s.picked), ("r_[0001-0010].png", 10, 0, false));
        assert_eq!(find(&dir.join("r_0007.png")), Some(s.clone()));
        assert_eq!(find(&dir.join("Slide 1.png")), None, "a few numbered pictures");
        assert_eq!(find(&dir.join("r_final.png")), None);

        // The whole folder: both sequences; the slides and the still stay pictures.
        let all = || std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>();
        let (seqs, rest) = group(all());
        assert_eq!(seqs.iter().map(|s| s.label()).collect::<Vec<_>>(), ["r_[0001-0010].png", "x.[001-010].exr"]);
        assert!(seqs.iter().all(|s| !s.picked));
        assert_eq!(rest.len(), 11);
        // Part of it picked: Refresh keeps to that part.
        let part = |r: std::ops::RangeInclusive<u32>| group(r.map(|n| dir.join(format!("r_{n:04}.png"))).collect());
        let (seqs, rest) = part(2..=9);
        assert!(seqs[0].picked && seqs[0].again().unwrap().label() == "r_[0002-0009].png" && rest.is_empty());
        assert_eq!(part(2..=5).1.len(), 4, "a few picked ones");

        // Rendered on, one frame gone.
        frame(&dir.join("r_0011.png"), 8, 8, BLACK);
        std::fs::remove_file(dir.join("r_0005.png")).unwrap();
        let now = s.again().unwrap();
        assert_eq!((now.last, now.missing()), (11, 1));
        // Another size: not frames of one thing.
        frame(&dir.join("r_0011.png"), 9, 8, BLACK);
        assert_eq!(find(&dir.join("r_0001.png")), None);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(s.again().is_err());
    }

    #[test]
    fn links_are_kept() {
        let dir = folder("links");
        let seq = Sequence { folder: dir.clone(), prefix: "a".into(), pad: 4, ext: "png".into(), first: 1, last: 9, count: 9, picked: false };
        let mut l = Links::load_from(dir.join("s.json"));
        l.add(&[1; 32], seq.clone(), 24);
        l.add(&[1; 32], seq, 25);
        let l = Links::load_from(dir.join("s.json"));
        assert_eq!((l.list.len(), l.get(&[1; 32]).unwrap().fps, l.get(&[2; 32])), (1, 25, None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs vendor/ffmpeg (skipped otherwise).
    #[test]
    fn frames_become_a_clip() {
        let ff = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/ffmpeg/ffmpeg.exe");
        if !ff.exists() {
            eprintln!("no ffmpeg at {}, skipped", ff.display());
            return;
        }
        // (A folder name with everything that could trip it.)
        let dir = folder("it's 50% é");
        for n in 1..=24 {
            // Half see-through white: grey on the board's black.
            frame(&dir.join(format!("r_{n:04}.png")), 321, 181, if n <= 12 { [255, 255, 255, 128] } else { [200, 40, 20, 255] });
        }
        let out = dir.join("out");
        let run = || make(&ff, &find(&dir.join("r_0001.png")).unwrap(), 24, &out, &|_| (), &AtomicBool::new(false)).unwrap();
        let near = |p: &Path, t: f64, want: [u8; 3]| {
            let px = ffmpeg::extract_frame_exact(&ff, p, t, 320, 180).unwrap();
            let at = (90 * 320 + 160) * 4;
            assert!(px[at..at + 3].iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 4), "{:?} at {t}, not {want:?}", &px[at..at + 3]);
        };
        let a = run();
        let info = ffmpeg::probe(&ff, &a.path).unwrap();
        assert_eq!((a.size, info.width, info.height, info.fps), ((320, 180), 320, 180, 24.0));
        assert!((info.duration - 1.0).abs() < 0.01, "{}", info.duration);
        assert_eq!(a.name, "r_[0001-0024].mp4");
        near(&a.path, 0.2, [128; 3]);
        near(&a.path, 0.8, [200, 40, 20]);

        // Missing frames: same length, the one before is held. The old clip stays.
        for n in 11..=15 {
            std::fs::remove_file(dir.join(format!("r_{n:04}.png"))).unwrap();
        }
        let b = run();
        assert!(a.path.exists() && b.path != a.path && b.hash != a.hash);
        assert!((ffmpeg::probe(&ff, &b.path).unwrap().duration - 1.0).abs() < 0.01);
        near(&b.path, 13.5 / 24.0, [128; 3]);
        near(&b.path, 16.5 / 24.0, [200, 40, 20]);
        let left: Vec<_> = std::fs::read_dir(&out).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "{left:?}");

        // Exported beside the frames, once; a different one gets its own name.
        let e = export(&a.path, &a.seq, 24).unwrap();
        assert_eq!((e.parent(), e.file_name().unwrap().to_str()), (Some(dir.as_path()), Some("r_[0001-0024] 24fps.mp4")));
        assert_eq!(export(&a.path, &a.seq, 24).unwrap(), e);
        std::fs::write(&e, b"another").unwrap();
        assert!(export(&a.path, &a.seq, 24).unwrap().ends_with("r_[0001-0024] 24fps (2).mp4"));
        // "Save as": what the dialog agreed to is replaced, nothing else.
        let same = |f: &Path| video::hash_file(f) == video::hash_file(&a.path);
        assert!(export_as(&a.path, &e).unwrap() == e && same(&e));
        let mine = export_as(&a.path, &dir.join("my.render")).unwrap();
        assert!(mine == dir.join("my.render.mp4") && same(&mine));
        assert!(export_as(&a.path, &dir.join("my.render")).is_err());
        assert!(export_as(&a.path, &a.path).unwrap() == a.path && a.path.exists());

        // Other rates and back: the same frames at the same numbers, exactly.
        let mut c = change_rate(&ff, &a.path, a.seq.clone(), 24, 30, &out).unwrap();
        for (from, to) in [(30, 25), (25, 60), (60, 12)] {
            c = change_rate(&ff, &c.path, c.seq, from, to, &out).unwrap();
        }
        let info = ffmpeg::probe(&ff, &c.path).unwrap();
        assert_eq!((info.fps, info.duration), (12.0, 2.0));
        // (Between two frames it takes the next one: these are numbers 11 and 12.)
        near(&c.path, 10.5 / 12.0, [128; 3]);
        near(&c.path, 11.5 / 12.0, [200, 40, 20]);

        // Stopped: nothing is left behind.
        let before = std::fs::read_dir(&out).unwrap().count();
        let seq = find(&dir.join("r_0001.png")).unwrap();
        assert!(make(&ff, &seq, 24, &out, &|_| (), &AtomicBool::new(true)).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
