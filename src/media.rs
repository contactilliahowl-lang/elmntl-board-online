//! Media loading: decode images and GIFs on background threads, build mipmaps,
//! and track animation state. The UI thread never waits on a decode.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};

use crate::board::MediaId;
use crate::render::GpuTexture;
use crate::video::VideoState;

/// GIF frames are kept in RAM; scale a GIF down if all its frames would exceed this.
const GIF_MEMORY_BUDGET: u64 = 256 * 1024 * 1024;

/// Hard upper bound for reading a single image blob into RAM.
const MAX_IMAGE_BYTES: u64 = 256 * 1024 * 1024;
/// Hard cap on GIF frame count / decoded dimension to stop decompression bombs.
const MAX_GIF_FRAMES: usize = 2000;
const MAX_GIF_SIDE: u32 = 8192;

pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "webm", "mkv", "m4v", "avi"];

pub fn is_allowed_ext(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&e.as_str()) || VIDEO_EXTENSIONS.contains(&e.as_str())
}

/// Normalize an extension from untrusted metadata (.elmb / network) to an allowlisted media extension.
pub fn safe_media_ext(ext: &str, is_video: bool) -> String {
    let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let list = if is_video { VIDEO_EXTENSIONS } else { IMAGE_EXTENSIONS };
    if list.contains(&clean.as_str()) {
        clean
    } else if is_video {
        "mp4".to_string()
    } else {
        "png".to_string()
    }
}

pub fn extension_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_supported_image(path: &Path) -> bool {
    IMAGE_EXTENSIONS.contains(&extension_of(path).as_str())
}

pub fn is_video(path: &Path) -> bool {
    VIDEO_EXTENSIONS.contains(&extension_of(path).as_str())
}

// ---------------------------------------------------------------------------
// Background decoding
// ---------------------------------------------------------------------------

pub enum Source {
    File(PathBuf),
    Rgba { width: u32, height: u32, data: Vec<u8> },
    /// A byte range inside an .elmb board file.
    Range { path: PathBuf, offset: u64, len: u64 },
    /// The file's bytes (a pasted picture copied onto another board).
    Bytes(Arc<Vec<u8>>),
}

struct Job {
    id: MediaId,
    source: Source,
    max_side: u32,
}

pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub enum Decoded {
    Still { mips: Vec<MipLevel> },
    Animated { width: u32, height: u32, frames: Vec<Vec<u8>>, delays_ms: Vec<u32> },
}

impl Decoded {
    pub fn byte_size(&self) -> usize {
        match self {
            Decoded::Still { mips } => mips.iter().map(|m| m.data.len()).sum(),
            Decoded::Animated { frames, .. } => frames.first().map_or(0, |f| f.len()),
        }
    }
}

pub struct LoadResult {
    pub id: MediaId,
    pub result: Result<Decoded, String>,
    /// Content hash of the original bytes (for dedupe in saved boards).
    pub hash: Option<[u8; 32]>,
    /// Pasted pixels encoded as PNG, so the board can be saved.
    pub encoded_png: Option<Vec<u8>>,
}

pub struct Loader {
    job_tx: Sender<Job>,
    result_rx: Receiver<LoadResult>,
    pub in_flight: usize,
}

impl Loader {
    pub fn new() -> Self {
        let (job_tx, job_rx) = unbounded::<Job>();
        let (result_tx, result_rx) = unbounded::<LoadResult>();
        let threads = thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
        for i in 0..threads {
            let job_rx = job_rx.clone();
            let result_tx = result_tx.clone();
            thread::Builder::new()
                .name(format!("decoder-{i}"))
                .spawn(move || {
                    while let Ok(job) = job_rx.recv() {
                        let (result, hash, encoded_png) = decode(job.source, job.max_side);
                        if result_tx.send(LoadResult { id: job.id, result, hash, encoded_png }).is_err() {
                            break;
                        }
                    }
                })
                .expect("failed to spawn decoder thread");
        }
        Self { job_tx, result_rx, in_flight: 0 }
    }

    pub fn submit(&mut self, id: MediaId, source: Source, max_side: u32) {
        self.in_flight += 1;
        let _ = self.job_tx.send(Job { id, source, max_side });
    }

    pub fn try_recv(&mut self) -> Option<LoadResult> {
        let r = self.result_rx.try_recv().ok();
        if r.is_some() {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        r
    }
}

/// Read only the file header to get display dimensions (EXIF rotation applied).
pub fn probe_dimensions(path: &Path) -> Option<(u32, u32)> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let swap = matches!(
        decoder.orientation().ok()?,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    Some(if swap { (h, w) } else { (w, h) })
}

/// The picture says which camera took it (EXIF "Make"): a photo, not a rendered frame.
pub fn from_camera(path: &Path) -> bool {
    let exif = || {
        let mut decoder = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
        decoder.exif_metadata().ok()?
    };
    // The tag 0x010F (a text), in either byte order.
    exif().is_some_and(|e| e.windows(4).any(|w| w == [0x0f, 0x01, 0x02, 0x00] || w == [0x01, 0x0f, 0x00, 0x02]))
}

type DecodeOutput = (Result<Decoded, String>, Option<[u8; 32]>, Option<Vec<u8>>);

fn decode(source: Source, max_side: u32) -> DecodeOutput {
    match source {
        Source::Rgba { width, height, data } => {
            let Some(img) = RgbaImage::from_raw(width, height, data) else {
                return (Err("invalid clipboard image".into()), None, None);
            };
            let mut png = Vec::new();
            let encoded = img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).is_ok();
            let hash = encoded.then(|| *blake3::hash(&png).as_bytes());
            (Ok(Decoded::Still { mips: build_mips(clamp_size(img, max_side)) }), hash, encoded.then_some(png))
        }
        Source::File(path) => match std::fs::read(&path) {
            Ok(bytes) => (decode_bytes(&bytes, max_side), Some(*blake3::hash(&bytes).as_bytes()), None),
            Err(e) => (Err(format!("{}: {e}", path.display())), None, None),
        },
        Source::Range { path, offset, len } => match read_range(&path, offset, len) {
            Ok(bytes) => (decode_bytes(&bytes, max_side), Some(*blake3::hash(&bytes).as_bytes()), None),
            Err(e) => (Err(e), None, None),
        },
        Source::Bytes(bytes) => (decode_bytes(&bytes, max_side), Some(*blake3::hash(&bytes).as_bytes()), None),
    }
}

pub fn read_range(path: &Path, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    if len > MAX_IMAGE_BYTES {
        return Err(format!("media blob too large ({len} bytes)"));
    }
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    if offset.checked_add(len).is_none_or(|end| end > file_len) {
        return Err("media range outside file bounds".into());
    }
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Full-size RGBA of an image file's bytes (EXIF rotation applied, alpha kept; GIFs
/// give their first frame). For copying to the clipboard in original quality.
pub fn decode_full(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(img.to_rgba8())
}

fn decode_bytes(bytes: &[u8], max_side: u32) -> Result<Decoded, String> {
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    if format == ImageFormat::Gif
        && let Some(anim) = decode_gif(bytes, max_side)? {
            return Ok(anim);
        }
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(Decoded::Still { mips: build_mips(clamp_size(img.to_rgba8(), max_side)) })
}

/// Returns None for single-frame GIFs (they're treated as stills).
fn decode_gif(bytes: &[u8], max_side: u32) -> Result<Option<Decoded>, String> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let (w0, h0) = decoder.dimensions();
    if w0 == 0 || h0 == 0 || w0 > MAX_GIF_SIDE || h0 > MAX_GIF_SIDE {
        return Err(format!("GIF dimensions out of range ({w0}x{h0})"));
    }
    // Downscale frames immediately while streaming so a decompression bomb never exhausts RAM.
    let side_scale = (max_side as f64 / w0.max(h0) as f64).min(1.0);
    let mut w = ((w0 as f64 * side_scale).round() as u32).max(1);
    let mut h = ((h0 as f64 * side_scale).round() as u32).max(1);

    let mut out_frames: Vec<Vec<u8>> = Vec::new();
    let mut delays: Vec<u32> = Vec::new();
    let mut total_bytes: u64 = 0;

    for frame in decoder.into_frames() {
        let frame = frame.map_err(|e| e.to_string())?;
        if out_frames.len() >= MAX_GIF_FRAMES {
            break;
        }
        let (num, den) = frame.delay().numer_denom_ms();
        let ms = if den == 0 { 100 } else { num / den };
        // Browsers treat near-zero delays as 100ms; match that so GIFs play at the expected speed.
        delays.push(if ms <= 10 { 100 } else { ms });

        let mut buf = frame.into_buffer();
        if (w, h) != (w0, h0) {
            buf = image::imageops::resize(&buf, w, h, FilterType::Triangle);
        }
        let frame_bytes = (w as u64) * (h as u64) * 4;
        if total_bytes.saturating_add(frame_bytes) > GIF_MEMORY_BUDGET && (w > 64 || h > 64) {
            // Shrink existing + future frames by half (1/4 memory) whenever budget is hit.
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            for prev in &mut out_frames {
                if let Some(img) = RgbaImage::from_raw(w, h, std::mem::take(prev)) {
                    *prev = image::imageops::resize(&img, nw, nh, FilterType::Triangle).into_raw();
                }
            }
            buf = image::imageops::resize(&buf, nw, nh, FilterType::Triangle);
            (w, h) = (nw, nh);
            total_bytes = out_frames.len() as u64 * (w as u64) * (h as u64) * 4;
        }
        let next_bytes = (w as u64) * (h as u64) * 4;
        if total_bytes.saturating_add(next_bytes) > GIF_MEMORY_BUDGET {
            break;
        }
        total_bytes += next_bytes;
        out_frames.push(buf.into_raw());
    }
    if out_frames.len() < 2 {
        return Ok(None);
    }
    Ok(Some(Decoded::Animated { width: w, height: h, frames: out_frames, delays_ms: delays }))
}

fn clamp_size(img: RgbaImage, max_side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= max_side {
        return img;
    }
    let s = max_side as f64 / w.max(h) as f64;
    let (nw, nh) = (((w as f64 * s) as u32).max(1), ((h as f64 * s) as u32).max(1));
    image::imageops::resize(&img, nw, nh, FilterType::Triangle)
}

/// Full mip chain down to 1x1, so zoomed-out images stay smooth instead of shimmering.
pub fn build_mips(img: RgbaImage) -> Vec<MipLevel> {
    let mut mips = Vec::new();
    let mut current = img;
    loop {
        let (w, h) = current.dimensions();
        let next = if w > 1 || h > 1 {
            Some(image::imageops::resize(&current, (w / 2).max(1), (h / 2).max(1), FilterType::Triangle))
        } else {
            None
        };
        mips.push(MipLevel { width: w, height: h, data: current.into_raw() });
        match next {
            Some(n) => current = n,
            None => break,
        }
    }
    mips
}

// ---------------------------------------------------------------------------
// Media store
// ---------------------------------------------------------------------------

pub enum MediaState {
    Loading,
    Ready,
    #[allow(dead_code)] // reason kept for a future "why did this fail" tooltip
    Failed(String),
}

pub struct Animation {
    pub frames: Vec<Vec<u8>>,
    /// Cumulative end time of each frame in ms.
    pub ends_ms: Vec<u32>,
    pub total_ms: u32,
    pub shown: usize,
}

impl Animation {
    pub fn new(frames: Vec<Vec<u8>>, delays_ms: Vec<u32>) -> Self {
        let mut acc = 0u32;
        let ends_ms = delays_ms
            .iter()
            .map(|d| {
                acc += d;
                acc
            })
            .collect();
        Self { frames, ends_ms, total_ms: acc.max(1), shown: 0 }
    }

    /// Milliseconds until another frame shows (None: one frame only).
    pub fn next_change_ms(&self, t_ms: u64) -> Option<u64> {
        if self.frames.len() < 2 {
            return None;
        }
        let t = (t_ms % self.total_ms as u64) as u32;
        let end = self.ends_ms.get(self.frame_at(t_ms)).copied().unwrap_or(self.total_ms);
        Some(end.saturating_sub(t).max(1) as u64)
    }

    pub fn frame_at(&self, t_ms: u64) -> usize {
        let t = (t_ms % self.total_ms as u64) as u32;
        self.ends_ms.partition_point(|&end| end <= t).min(self.frames.len() - 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
        }
    }
}

/// Where the original bytes of a media live (needed when saving a board).
#[derive(Clone, Debug)]
pub enum Origin {
    File(PathBuf),
    Memory(Arc<Vec<u8>>),
    Elmb { path: PathBuf, offset: u64, len: u64 },
    /// Not saveable yet (e.g. a paste whose PNG is still being encoded).
    Pending,
}

pub struct Media {
    pub name: String,
    pub kind: MediaKind,
    /// Lowercase file extension of the original ("jpg", "mp4", ...).
    pub ext: String,
    pub origin: Origin,
    pub hash: Option<[u8; 32]>,
    pub state: MediaState,
    pub texture: Option<GpuTexture>,
    pub animation: Option<Animation>,
    pub video: Option<VideoState>,
    /// Which board tab created this media (`MediaStore::owner` at the time). All tabs share
    /// one store with unique ids, so background results always land on the right media.
    pub owner: u64,
}

pub struct MediaStore {
    pub map: HashMap<MediaId, Media>,
    next_id: MediaId,
    /// The active board tab; stamped on media as it's created.
    pub owner: u64,
}

impl MediaStore {
    pub fn new() -> Self {
        Self { map: HashMap::new(), next_id: 1, owner: 0 }
    }

    pub fn create(&mut self, name: String, kind: MediaKind, origin: Origin, ext: String) -> MediaId {
        let id = self.next_id;
        self.next_id += 1;
        let video = (kind == MediaKind::Video).then(VideoState::new);
        self.map.insert(
            id,
            Media {
                name,
                kind,
                ext,
                origin,
                hash: None,
                state: MediaState::Loading,
                texture: None,
                animation: None,
                video,
                owner: self.owner,
            },
        );
        id
    }

    pub fn videos_mut(&mut self) -> impl Iterator<Item = (MediaId, &mut Media)> {
        self.map.iter_mut().filter(|(_, m)| m.video.is_some()).map(|(id, m)| (*id, m))
    }

    pub fn get(&self, id: MediaId) -> Option<&Media> {
        self.map.get(&id)
    }
}

impl Media {
    /// Its real size in pixels: a video's from the file, a picture's once loaded (pictures
    /// over the GPU's biggest texture side are loaded smaller: then that size).
    pub fn pixels(&self) -> Option<glam::DVec2> {
        let (w, h) = match (&self.video, &self.texture) {
            (Some(v), _) => v.info.as_ref().map(|i| (i.width, i.height))?,
            (None, Some(t)) => (t.width, t.height),
            _ => return None,
        };
        (w > 0 && h > 0).then(|| glam::DVec2::new(w as f64, h as f64))
    }
}
