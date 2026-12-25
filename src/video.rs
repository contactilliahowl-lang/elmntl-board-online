//! Video playback: background prep (probe, poster, proxies) and live decode sessions
//! with level-of-detail tiers.
//!
//! Tiers by on-screen height of the clip:
//!   < 12 px       -> Poster (no decoding, last frame stays)
//!   12..200 px    -> 180p proxy
//!   200..420 px   -> 360p proxy
//!   420..1300 px  -> original file decoded to max 1080p (hardware decode)
//!   > 1300 px     -> original decoded to max 1440p (4K frames don't get through at full speed)
//! Full + Max together are capped at FULL_BUDGET clips (Max at MAX_BUDGET).
//! > Switching down uses 0.75x thresholds (hysteresis) so clips don't flicker while zooming.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};

use crate::board::MediaId;
use crate::ffmpeg::{self, Decode, VideoInfo};

pub const FULL_BUDGET: usize = 6;
pub const MAX_BUDGET: usize = 2;
/// Clips playing the 720p proxy at once (the biggest on screen; the rest get 360p).
pub const P720_BUDGET: usize = 12;
/// Clips without a proxy yet decode the big original (scaled down). Cap how many do
/// that at once; the rest keep their poster for the few seconds until proxies exist.
pub const NO_PROXY_BUDGET: usize = 12;
pub const MAX_SPAWNS_PER_FRAME: usize = 8;
/// Clips this far outside the window (a part of its size) count as in view: they play already, small.
pub const VIEW_MARGIN: f64 = 0.20;
/// Out of view this long: the decoder stops (the last picture stays). Panning past doesn't stop it.
pub const OUT_OF_VIEW_WAIT: Duration = Duration::from_millis(500);
/// Another quality only once it has been the right one for this long: zooming through all of them
/// doesn't start and stop decoders all the way.
pub const SETTLE: Duration = Duration::from_millis(250);
/// A decoder starts this much ahead of the clock, so its first frame is ready when it's due.
const LEAD: f64 = 0.12;
const LEAD_GPU: f64 = 0.28;
/// This far behind the clock (the window was hidden, the PC was busy): start again at the right place.
const TOO_LATE: Duration = Duration::from_millis(1500);
/// Paused clips keep their decoder (standing still: no work, only memory), so they play again at
/// once. The ones paused last, as many as fit in this (see `VideoState::hold_cost`).
pub const HOLD_BUDGET: usize = 16;
const POSTER_MAX_H: u32 = 360;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    Poster = 0,
    P180 = 1,
    P360 = 2,
    P720 = 3,
    Full = 4,
    Max = 5,
}

impl Tier {
    /// On-screen height (real pixels) above which each tier is needed: a picture is never shown
    /// more than about 10 % bigger than it is (180p up to 200 px, 360p up to 400, 720p up to 800,
    /// the original at 1080 up to 1200, above that at 1440).
    pub const UP: [f64; 6] = [0.0, 12.0, 200.0, 400.0, 800.0, 1200.0];

    /// Pick a tier for an on-screen height (px), with hysteresis around `current`.
    pub fn for_height(h: f64, current: Tier) -> Tier {
        let raw = match h {
            h if h > Self::UP[5] => Tier::Max,
            h if h > Self::UP[4] => Tier::Full,
            h if h > Self::UP[3] => Tier::P720,
            h if h > Self::UP[2] => Tier::P360,
            h if h > Self::UP[1] => Tier::P180,
            _ => Tier::Poster,
        };
        if raw < current && h > Self::UP[current as usize] * 0.75 { current } else { raw }
    }

    /// The smallest tier that already has every line of a clip this tall: more costs and adds nothing.
    pub fn enough_for(native_h: u32) -> Tier {
        match native_h {
            h if h <= ffmpeg::PROXY_HEIGHTS[0] => Tier::P180,
            h if h <= ffmpeg::PROXY_HEIGHTS[1] => Tier::P360,
            h if h <= ffmpeg::PROXY_HEIGHTS[2] => Tier::P720,
            h if h <= 1080 => Tier::Full,
            _ => Tier::Max,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Tier::Poster => "poster",
            Tier::P180 => "180p",
            Tier::P360 => "360p",
            Tier::P720 => "720p",
            Tier::Full => "1080p",
            Tier::Max => "max",
        }
    }
}

// ---------------------------------------------------------------------------
// Background jobs
// ---------------------------------------------------------------------------

pub enum VideoSource {
    File(PathBuf),
    /// Bytes inside an .elmb file; extracted once to the cache (by hash) for playback.
    Range { path: PathBuf, offset: u64, len: u64, hash_hex: String, ext: String },
}

pub enum JobResult {
    Prepared { id: MediaId, play_path: PathBuf, info: VideoInfo, poster: (u32, u32, Vec<u8>) },
    Proxies { id: MediaId, hash: [u8; 32], paths: Option<[PathBuf; 3]> },
    Failed { id: MediaId, error: String },
    TestClips { paths: Vec<PathBuf> },
}

enum PrepJob {
    Prepare { id: MediaId, source: VideoSource },
    TestClips { count: usize, w: u32, h: u32 },
}

struct ProxyJob {
    id: MediaId,
    path: PathBuf,
    hash: Option<[u8; 32]>,
}

pub struct VideoJobs {
    prep_tx: Sender<PrepJob>,
    proxy_tx: Sender<ProxyJob>,
    result_rx: Receiver<JobResult>,
    pub preparing: usize,
    pub proxies_pending: usize,
}

impl VideoJobs {
    pub fn new() -> Self {
        let (prep_tx, prep_rx) = unbounded::<PrepJob>();
        let (proxy_tx, proxy_rx) = unbounded::<ProxyJob>();
        let (result_tx, result_rx) = unbounded::<JobResult>();

        // Prep is quick (probe + one frame): 3 workers. Proxy encoding is heavy and
        // multi-threaded inside ffmpeg already: 2 workers.
        for i in 0..3 {
            let (rx, tx) = (prep_rx.clone(), result_tx.clone());
            thread::Builder::new()
                .name(format!("video-prep-{i}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        let res = match job {
                            PrepJob::Prepare { id, source } => prepare(id, source),
                            PrepJob::TestClips { count, w, h } => make_test_clips(count, w, h),
                        };
                        if tx.send(res).is_err() {
                            break;
                        }
                    }
                })
                .expect("spawn video-prep");
        }
        for i in 0..2 {
            let (rx, tx) = (proxy_rx.clone(), result_tx.clone());
            thread::Builder::new()
                .name(format!("video-proxy-{i}"))
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        if tx.send(build_proxies(job)).is_err() {
                            break;
                        }
                    }
                })
                .expect("spawn video-proxy");
        }
        Self { prep_tx, proxy_tx, result_rx, preparing: 0, proxies_pending: 0 }
    }

    pub fn prepare(&mut self, id: MediaId, source: VideoSource) {
        self.preparing += 1;
        let _ = self.prep_tx.send(PrepJob::Prepare { id, source });
    }

    pub fn request_proxies(&mut self, id: MediaId, path: PathBuf, hash: Option<[u8; 32]>) {
        self.proxies_pending += 1;
        let _ = self.proxy_tx.send(ProxyJob { id, path, hash });
    }

    pub fn generate_test_clips(&mut self, count: usize, w: u32, h: u32) {
        self.preparing += 1;
        let _ = self.prep_tx.send(PrepJob::TestClips { count, w, h });
    }

    pub fn try_recv(&mut self) -> Option<JobResult> {
        let r = self.result_rx.try_recv().ok()?;
        match &r {
            JobResult::Prepared { .. } | JobResult::TestClips { .. } => self.preparing = self.preparing.saturating_sub(1),
            JobResult::Proxies { .. } => self.proxies_pending = self.proxies_pending.saturating_sub(1),
            JobResult::Failed { .. } => self.preparing = self.preparing.saturating_sub(1),
        }
        Some(r)
    }
}

fn prepare(id: MediaId, source: VideoSource) -> JobResult {
    let fail = |error: String| JobResult::Failed { id, error };
    let ff = match ffmpeg::wait_ready() {
        Ok(p) => p,
        Err(e) => return fail(format!("ffmpeg not available: {e}")),
    };
    let play_path = match source {
        VideoSource::File(p) => p,
        VideoSource::Range { path, offset, len, hash_hex, ext } => match extract_range(&path, offset, len, &hash_hex, &ext, "media") {
            Ok(p) => p,
            Err(e) => return fail(e),
        },
    };
    let info = match ffmpeg::probe(&ff, &play_path) {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    let (w, h) = ffmpeg::fit_even(&info, POSTER_MAX_H);
    let at = (info.duration * 0.1).min(1.0);
    match ffmpeg::extract_frame(&ff, &play_path, at, w, h) {
        Ok(rgba) => JobResult::Prepared { id, play_path, info, poster: (w, h, rgba) },
        Err(e) => fail(e),
    }
}

/// Copy a file out of a board file into the cache (`dir` in it).
/// Strictly validates `hash_hex` and `ext` so a crafted `.elmb` can never write outside the cache.
pub fn extract_range(path: &Path, offset: u64, len: u64, hash_hex: &str, ext: &str, dir: &str) -> Result<PathBuf, String> {
    use std::io::{Seek, SeekFrom};
    if !crate::online::valid_key(hash_hex) {
        return Err("invalid media hash in board file".into());
    }
    let clean_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if !crate::media::is_allowed_ext(&clean_ext) {
        return Err(format!("unsupported media extension: {ext}"));
    }
    let dir = ffmpeg::cache_dir().join(dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir.join(format!("{hash_hex}.{clean_ext}"));
    if out.parent() != Some(dir.as_path()) {
        return Err("invalid cache path".into());
    }
    if out.metadata().is_ok_and(|m| m.len() == len) {
        return Ok(out);
    }
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    if offset.checked_add(len).is_none_or(|end| end > file_len) {
        return Err("media range outside board file".into());
    }
    let tmp = dir.join(format!("{hash_hex}.{}.part", std::process::id()));
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut w = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    std::io::copy(&mut f.take(len), &mut w).map_err(|e| e.to_string())?;
    drop(w);
    std::fs::rename(&tmp, &out).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(out)
}

pub fn hash_file(path: &Path) -> Result<[u8; 32], String> {
    let mut hasher = blake3::Hasher::new();
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    hasher.update_reader(f).map_err(|e| e.to_string())?;
    Ok(*hasher.finalize().as_bytes())
}

fn build_proxies(job: ProxyJob) -> JobResult {
    let ProxyJob { id, path, hash } = job;
    let hash = match hash.map(Ok).unwrap_or_else(|| hash_file(&path)) {
        Ok(h) => h,
        Err(error) => return JobResult::Failed { id, error },
    };
    let Ok(ff) = ffmpeg::wait_ready() else { return JobResult::Proxies { id, hash, paths: None } };
    let paths = ffmpeg::proxy_paths(&blake3::Hash::from(hash).to_hex());
    if paths.iter().all(|p| p.exists()) {
        return JobResult::Proxies { id, hash, paths: Some(paths) };
    }
    match ffmpeg::make_proxies(&ff, &path, &paths) {
        Ok(()) => JobResult::Proxies { id, hash, paths: Some(paths) },
        Err(e) => {
            log::warn!("proxy encode failed for {}: {e}", path.display());
            JobResult::Proxies { id, hash, paths: None }
        }
    }
}

fn make_test_clips(count: usize, w: u32, h: u32) -> JobResult {
    let Ok(ff) = ffmpeg::wait_ready() else { return JobResult::TestClips { paths: vec![] } };
    let dir = ffmpeg::cache_dir().join("stress-clips");
    let _ = std::fs::create_dir_all(&dir);
    let paths: Vec<PathBuf> = (0..count).map(|i| dir.join(format!("clip_{w}x{h}_{i:02}.mp4"))).collect();
    // Encode missing clips in parallel (they're cached for next time).
    let todo: Vec<(usize, PathBuf)> = paths.iter().cloned().enumerate().filter(|(_, p)| !p.exists()).collect();
    let workers = thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    let chunks: Vec<Vec<(usize, PathBuf)>> =
        (0..workers).map(|k| todo.iter().filter(|(i, _)| i % workers == k).cloned().collect()).collect();
    thread::scope(|s| {
        for chunk in &chunks {
            let ff = &ff;
            s.spawn(move || {
                for (i, p) in chunk {
                    let tmp = p.with_extension("tmp.mp4");
                    if ffmpeg::generate_test_clip(ff, &tmp, *i, w, h, 8).is_ok() {
                        let _ = std::fs::rename(&tmp, p);
                    }
                }
            });
        }
    });
    JobResult::TestClips { paths: paths.into_iter().filter(|p| p.exists()).collect() }
}

// ---------------------------------------------------------------------------
// Live decode sessions
// ---------------------------------------------------------------------------

pub struct Frame {
    pub index: u64,
    pub data: Vec<u8>,
}

/// One running ffmpeg process streaming frames for one clip at one tier.
///
/// The process is started *and* stopped on its own thread: launching/killing
/// processes takes milliseconds on Windows, and doing dozens of those on the UI
/// thread (zooming out stops many clips at once) caused visible hitches.
pub struct DecodeSession {
    rx: Receiver<Frame>,
    pending: Option<Frame>,
    /// When frame 0 is due. (None: when it arrives.)
    start: Option<Instant>,
    /// The same for the decoder's thread, which leaves out frames that are late. (None: none are.)
    clock: Arc<Mutex<Option<Instant>>>,
    /// Paused: stands still at that moment of its clock.
    held: Option<Instant>,
    /// Frames per second of wall time (fps x speed).
    pace: f64,
    /// When the newest frame we got was due, and its number.
    shown: Option<Instant>,
    last_index: Option<u64>,
    /// The clip goes on somewhere else (another speed, a jump): plays until the next one is ready.
    pub stale: bool,
    pub width: u32,
    pub height: u32,
    pub tier: Tier,
    how: Decode,
    /// File being decoded (lets us switch to a proxy as soon as it's ready).
    pub path: PathBuf,
    pub dead: bool,
    /// Asked for the card and got it (ffmpeg said so).
    card: Arc<std::sync::atomic::AtomicBool>,
}

/// What a decoder plays.
pub struct Reel<'a> {
    pub path: &'a Path,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Playback speed (frames are paced at `fps * speed`).
    pub speed: f64,
    pub how: Decode,
}

impl DecodeSession {
    /// In step with a clock that is at `t` at `now` and goes round every `len` seconds: frames
    /// come when they're due, whatever the decoder needs to start and however long it plays.
    pub fn looping(ff: &Path, reel: Reel, t: f64, now: Instant, len: f64, tier: Tier) -> Self {
        let lead = if reel.how == Decode::Gpu { LEAD_GPU } else { LEAD } * reel.speed;
        Self::ahead(ff, reel, t, lead, now, len, tier)
    }

    /// Of a clip paused at `t` (since `at`): ready there, until it `resume`s.
    pub fn held(ff: &Path, reel: Reel, t: f64, at: Instant, len: f64, tier: Tier) -> Self {
        let mut s = Self::ahead(ff, reel, t, 0.0, at, len, tier);
        s.hold(at);
        s
    }

    fn ahead(ff: &Path, reel: Reel, t: f64, lead: f64, now: Instant, len: f64, tier: Tier) -> Self {
        // (The first whole frame after that.)
        let fps = rate(reel.fps);
        let n = ((t + lead) * fps - 0.01).ceil();
        let due = now + Duration::from_secs_f64((n / fps - t).max(0.0) / reel.speed.max(0.01));
        let from = ((n - 0.25) / fps).rem_euclid(len);
        Self::start(ff, reel, from, Some(len), Some(due), tier)
    }

    /// Stands still: its frames wait, and the decoder with them.
    fn hold(&mut self, at: Instant) {
        self.held = Some(at);
        *self.clock.lock().unwrap() = None;
    }

    /// Goes on where it stood, as if the pause hadn't been.
    fn resume(&mut self, now: Instant) {
        let Some(at) = self.held.take() else { return };
        let pause = now.saturating_duration_since(at);
        for t in [&mut self.start, &mut self.shown].into_iter().flatten() {
            *t += pause;
        }
        *self.clock.lock().unwrap() = self.start;
    }

    /// From `t` on; its clock starts with the first frame.
    pub fn from(ff: &Path, reel: Reel, t: f64, tier: Tier) -> Self {
        Self::start(ff, reel, t, None, None, tier)
    }

    /// Never blocks. If ffmpeg fails to start, the session reports `dead` on the next poll.
    fn start(ff: &Path, reel: Reel, from: f64, len: Option<f64>, start: Option<Instant>, tier: Tier) -> Self {
        // Capacity 2: ffmpeg blocks when we're not consuming, so it never races ahead.
        let (tx, rx) = bounded::<Frame>(2);
        let (ff_owned, path_owned) = (ff.to_path_buf(), reel.path.to_path_buf());
        let (w, h, how, fps) = (reel.width, reel.height, reel.how, rate(reel.fps));
        let pace = fps * reel.speed.max(0.01);
        let frame_len = (w * h * 4) as usize;
        let clock = Arc::new(Mutex::new(start));
        let clock_there = clock.clone();
        let card = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let card_there = card.clone();
        let spawned = thread::Builder::new().name("decoder".into()).spawn(move || {
            let mut child = match ffmpeg::spawn_decoder(&ff_owned, &path_owned, from, len, w, h, fps, how) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("decoder spawn failed: {e}");
                    return; // dropping tx marks the session dead
                }
            };
            let pid = child.id();
            crate::priority::decoder_started(pid);
            if let Some(err) = child.stderr.take() {
                // (Read to the end, or ffmpeg would wait on a full pipe.)
                let _ = thread::Builder::new().name("decoder-log".into()).spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                        if line.contains("hwaccel type") {
                            card_there.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                });
            }
            if let Some(mut stdout) = child.stdout.take() {
                let mut index = 0u64;
                let mut skip = Skip::default();
                let mut data = vec![0u8; frame_len];
                while stdout.read_exact(&mut data).is_ok() {
                    crate::stats::decoded();
                    let start = *clock_there.lock().unwrap();
                    let late = start.map_or(0.0, |s| (Instant::now() - due(s, index, pace)).as_secs_f64());
                    if !skip.frame(late, 1.0 / pace, Instant::now()) {
                        // Fails as soon as the session is dropped -> stop.
                        if tx.send(Frame { index, data: std::mem::replace(&mut data, vec![0u8; frame_len]) }).is_err() {
                            break;
                        }
                    }
                    index += 1;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            crate::priority::decoder_ended(pid);
        });
        if let Err(e) = spawned {
            log::warn!("couldn't start decoder thread: {e}");
        }
        Self {
            rx,
            pending: None,
            start,
            clock,
            held: None,
            pace,
            shown: None,
            last_index: None,
            stale: false,
            width: w,
            height: h,
            tier,
            how,
            path: reel.path.to_path_buf(),
            dead: false,
            card,
        }
    }

    pub fn how(&self) -> Decode {
        self.how
    }

    /// Decodes on the graphics card (asked for it, and ffmpeg got it).
    pub fn on_card(&self) -> bool {
        self.card.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The newest frame that is due now (older due frames are skipped).
    pub fn poll(&mut self, now: Instant) -> Option<Frame> {
        let now = self.held.map_or(now, |at| at + Duration::from_millis(1));
        let mut latest = None;
        loop {
            let frame = match self.pending.take() {
                Some(f) => f,
                None => match self.rx.try_recv() {
                    Ok(f) => f,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.dead = true;
                        break;
                    }
                },
            };
            let due = due(*self.start.get_or_insert(now), frame.index, self.pace);
            if due <= now {
                self.stale |= now - due > TOO_LATE;
                self.shown = Some(due);
                self.last_index = Some(frame.index);
                latest = Some(frame);
            } else {
                self.pending = Some(frame);
                break;
            }
        }
        latest
    }

    /// When the next frame is due (None: no clock or no frame yet; poll soon). Frames that came late
    /// may be left out: then it's a little later, and that poll finds nothing yet.
    pub fn next_due(&self) -> Option<Instant> {
        let start = self.start?;
        let i = self.pending.as_ref().map(|f| f.index).or(self.last_index.map(|i| i + 1))?;
        Some(due(start, i, self.pace))
    }

    /// How long ago the next frame should have been there (0: in step).
    pub fn late(&self, now: Instant) -> f64 {
        self.shown.map_or(0.0, |s| (now.saturating_duration_since(s).as_secs_f64() - 1.0 / self.pace).max(0.0))
    }

    /// It has shown something (so when it ends, it isn't a broken file).
    pub fn worked(&self) -> bool {
        self.shown.is_some()
    }
}

/// As ffmpeg gets it (three digits): frame times are counted with the same number.
fn rate(fps: f64) -> f64 {
    (fps * 1000.0).round().max(1.0) / 1000.0
}

fn due(start: Instant, index: u64, pace: f64) -> Instant {
    start + Duration::from_secs_f64(index as f64 / pace)
}

/// Frames that come too late are left out until the decoder has caught up, but never all of
/// them: a decoder that is too slow still shows something.
struct Skip {
    catching_up: bool,
    last: Option<Instant>,
}

impl Default for Skip {
    fn default() -> Self {
        Self { catching_up: true, last: None }
    }
}

impl Skip {
    const LATE: f64 = 0.2;
    const AT_LEAST_EVERY: Duration = Duration::from_millis(100);

    fn frame(&mut self, late: f64, one: f64, now: Instant) -> bool {
        self.catching_up = if self.catching_up { late > one } else { late > Self::LATE.max(one * 2.0) };
        let last = *self.last.get_or_insert(now);
        let skip = self.catching_up && now - last < Self::AT_LEAST_EVERY;
        if !skip {
            self.last = Some(now);
        }
        skip
    }
}

/// A single frame grabbed at an exact time (scrubbing / frame stepping while paused).
pub struct SeekResult {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub fn spawn_seek(ff: &Path, path: &Path, t: f64, w: u32, h: u32) -> Receiver<Option<SeekResult>> {
    let (tx, rx) = bounded(1);
    let (ff, path) = (ff.to_path_buf(), path.to_path_buf());
    let _ = thread::Builder::new().name("seek".into()).spawn(move || {
        let r = ffmpeg::extract_frame_exact(&ff, &path, t, w, h).ok().map(|data| SeekResult { width: w, height: h, data });
        let _ = tx.send(r);
    });
    rx
}

/// Per-video playback state.
pub struct VideoState {
    pub info: Option<VideoInfo>,
    pub play_path: Option<PathBuf>,
    pub proxies: Option<[PathBuf; 3]>,
    pub proxies_requested: bool,
    /// Playback clock origin: media time = (now - epoch) mod duration.
    pub epoch: Instant,
    pub paused: bool,
    pub paused_at: f64,
    /// When that frame was due (a moment before the pause), or when it was picked.
    pub paused_since: Instant,
    /// Plays again since then, and nothing new was shown yet.
    pub resumed: Option<Instant>,
    pub session: Option<DecodeSession>,
    /// A session for a new tier that's warming up; swapped in at its first frame.
    pub next: Option<DecodeSession>,
    pub tier: Tier,
    /// Since when that's the right one.
    pub tier_since: Instant,
    /// After a decoder dies, wait before respawning (avoids a spawn loop on a broken file).
    pub retry_at: Option<Instant>,
    /// Paused at a new time: show that exact frame.
    pub want_seek: bool,
    pub seek_rx: Option<Receiver<Option<SeekResult>>>,
    /// How tall the picture on screen is (pixels of the frame, not of the screen).
    pub still_h: u32,
    /// Paused and shown bigger than that picture: since when it wants how tall a one.
    pub sharpen: Option<(u32, Instant)>,
    /// Playback speed (1 = normal; 0.1 / 0.25 / 0.5 for slow motion).
    pub speed: f64,
    /// "Always play when out of view" (right-click): decodes out of view too. Saved in the board file
    /// like `speed`; never sent to others.
    pub always_play: bool,
}

impl VideoState {
    pub fn new() -> Self {
        Self {
            info: None,
            play_path: None,
            proxies: None,
            proxies_requested: false,
            epoch: Instant::now(),
            paused: false,
            paused_at: 0.0,
            paused_since: Instant::now(),
            resumed: None,
            session: None,
            next: None,
            tier: Tier::Poster,
            tier_since: Instant::now(),
            retry_at: None,
            want_seek: false,
            seek_rx: None,
            still_h: 0,
            sharpen: None,
            speed: 1.0,
            always_play: false,
        }
    }

    pub fn media_time(&self, now: Instant) -> f64 {
        if self.paused { self.paused_at } else { ((now - self.epoch).as_secs_f64() * self.speed) % self.round() }
    }

    /// The clip starts again after this many seconds.
    pub fn round(&self) -> f64 {
        self.info.map_or(1.0, |i| i.duration).max(0.04)
    }

    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        if paused == self.paused {
            return;
        }
        if paused {
            // (On the frame that is on screen.)
            let t = self.media_time(now);
            self.paused_at = self.frame_playing(now) as f64 / self.fps();
            self.paused_since = now - Duration::from_secs_f64((t - self.paused_at).max(0.0) / self.speed);
            if self.session.as_ref().is_some_and(|s| s.stale) {
                self.stop(); // (on its way to somewhere else)
            }
            for s in [&mut self.session, &mut self.next].into_iter().flatten() {
                s.hold(self.paused_since);
            }
        } else {
            for s in [&mut self.session, &mut self.next].into_iter().flatten() {
                s.resume(now);
            }
            self.epoch = now - std::time::Duration::from_secs_f64(self.paused_at / self.speed);
        }
        self.resumed = (!paused).then_some(now);
        self.paused = paused;
    }

    /// Change speed without jumping: the clip continues from the same moment.
    pub fn set_speed(&mut self, speed: f64, now: Instant) {
        let speed = speed.clamp(0.05, 4.0);
        if (speed - self.speed).abs() < 1e-9 {
            return;
        }
        let t = self.media_time(now);
        self.speed = speed;
        if !self.paused {
            self.epoch = now - std::time::Duration::from_secs_f64(t / speed);
            self.restart(); // decoders pace frames for one speed
        } else {
            self.stop();
        }
    }

    pub fn fps(&self) -> f64 {
        self.info.map_or(30.0, |i| i.fps)
    }

    pub fn duration(&self) -> f64 {
        self.info.map_or(0.0, |i| i.duration)
    }

    pub fn frame_count(&self) -> i64 {
        ((self.duration() * self.fps()).round() as i64).max(1)
    }

    /// Frame number at a time (frames start at 0).
    pub fn frame_at(&self, t: f64) -> i64 {
        ((t * self.fps()).round() as i64).clamp(0, self.frame_count() - 1)
    }

    /// The frame on screen at `now`.
    pub fn frame_playing(&self, now: Instant) -> i64 {
        let t = self.media_time(now);
        self.frame_at(if self.paused { t } else { t - 0.49 / self.fps() })
    }

    /// Pause and show the frame at `t` (seconds).
    pub fn seek_to(&mut self, t: f64, now: Instant) {
        self.set_paused(true, now);
        let last = (self.frame_count() - 1) as f64 / self.fps();
        self.paused_at = t.clamp(0.0, last.max(0.0));
        self.paused_since = now;
        self.want_seek = true;
        self.stop(); // (that's somewhere else)
    }

    /// Pause and move by whole frames.
    pub fn step_frames(&mut self, delta: i64, now: Instant) {
        let current = self.frame_playing(now);
        let n = (current + delta).clamp(0, self.frame_count() - 1);
        self.seek_to(n as f64 / self.fps(), now);
    }

    /// Source + size for grabbing a paused frame at good-enough quality.
    pub fn seek_source(&self, on_screen_h: f64) -> Option<(PathBuf, u32, u32)> {
        // (A still picture may be as sharp as the clip has it.)
        let info = self.info?;
        if on_screen_h > Tier::UP[Tier::Max as usize] {
            let (w, h) = ffmpeg::fit_even(&info, 2160);
            return Some((self.play_path.clone()?, w, h));
        }
        self.source_for(Tier::for_height(on_screen_h, Tier::Poster).clamp(Tier::P360, Tier::Full))
    }

    pub fn stop(&mut self) {
        self.session = None;
        self.next = None;
    }

    /// Goes on from another moment or at another speed: what's playing stays until that's ready.
    pub fn restart(&mut self) {
        self.next = None;
        if let Some(s) = &mut self.session {
            s.stale = true;
        }
    }

    /// Does playing `tier` right now mean decoding the original (no proxy yet)?
    pub fn needs_original(&self, tier: Tier) -> bool {
        tier >= Tier::Full || (tier != Tier::Poster && self.proxies.is_none())
    }

    /// Source file and output size for a tier.
    pub fn source_for(&self, tier: Tier) -> Option<(PathBuf, u32, u32)> {
        let info = self.info?;
        let play = self.play_path.clone()?;
        let (path, max_h) = match (tier, &self.proxies) {
            (Tier::P180, Some(p)) => (p[0].clone(), ffmpeg::PROXY_HEIGHTS[0]),
            (Tier::P360, Some(p)) => (p[1].clone(), ffmpeg::PROXY_HEIGHTS[1]),
            (Tier::P720, Some(p)) => (p[2].clone(), ffmpeg::PROXY_HEIGHTS[2]),
            // No proxy yet: decode the original but output small frames.
            (Tier::P180, None) => (play, ffmpeg::PROXY_HEIGHTS[0]),
            (Tier::P360, None) => (play, ffmpeg::PROXY_HEIGHTS[1]),
            (Tier::P720, None) => (play, ffmpeg::PROXY_HEIGHTS[2]),
            (Tier::Full, _) => (play, 1080),
            (Tier::Max, _) => (play, 1440),
            (Tier::Poster, _) => return None,
        };
        let (w, h) = ffmpeg::fit_even(&info, max_h);
        Some((path, w, h))
    }

    pub fn decode(&self, tier: Tier) -> Decode {
        match self.info {
            _ if !self.needs_original(tier) => Decode::Small,
            Some(i) if i.width * i.height > 1920 * 1200 => Decode::Gpu,
            _ => Decode::Soft,
        }
    }

    /// What its decoder takes while it's paused, `h` high on screen, in some 25 MB. (A 4K original takes over 1 GB: one
    /// of them at most.)
    pub fn hold_cost(&self, h: f64) -> usize {
        let running = self.session.as_ref().or(self.next.as_ref()).map(|s| s.how);
        match running.unwrap_or_else(|| self.decode(Tier::for_height(h, self.tier))) {
            Decode::Small => 1,
            Decode::Soft => 4,
            Decode::Gpu => 12,
        }
    }

    pub fn active_tier(&self) -> Option<Tier> {
        self.session.as_ref().map(|s| s.tier)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tiers_never_stretch_much() {
        use super::Tier::*;
        let t = |h| super::Tier::for_height(h, Poster);
        assert_eq!([t(5.0), t(150.0), t(300.0), t(500.0), t(1000.0), t(1500.0)], [Poster, P180, P360, P720, Full, Max]);
        // Every tier's picture is at least ~90 % of the height it's shown at.
        for (tier, h) in [(P180, 180.0), (P360, 360.0), (P720, 720.0), (Full, 1080.0)] {
            assert!(super::Tier::UP[tier as usize + 1] <= h * 1.12, "{tier:?}");
        }
        // Coming back down only a quarter below the step (no flicker at the edge).
        assert_eq!(super::Tier::for_height(350.0, P720), P720);
        assert_eq!(super::Tier::for_height(290.0, P720), P360);
        // A small clip never asks for more than it has.
        assert_eq!(super::Tier::enough_for(360), P360);
        assert_eq!(super::Tier::enough_for(1080), Full);
        assert_eq!(super::Tier::enough_for(2160), Max);
    }

    use super::*;

    #[test]
    fn a_pause_moves_the_clock() {
        let mut v = VideoState::new();
        v.info = Some(VideoInfo { width: 64, height: 36, duration: 2.0, fps: 25.0 });
        let t0 = v.epoch;
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        // In the middle of frame 10 of the second round; on again 5 seconds later, from its start.
        v.set_paused(true, at(2.42));
        assert_eq!((v.frame_playing(at(3.0)), (v.paused_at * 25.0).round()), (10, 10.0));
        assert!((v.paused_since - at(2.4)).as_secs_f64() < 0.001);
        v.set_paused(false, at(7.42));
        assert!((v.media_time(at(7.42)) - 0.4).abs() < 1e-6);
        assert_eq!(v.frame_playing(at(7.48)), 11);
    }

    #[test]
    fn late_frames_are_skipped_but_never_all() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let one = 1.0 / 30.0;
        // Starting 150 ms late, ten times as fast as it plays: skipped until it's in step.
        let mut s = Skip::default();
        assert!(s.frame(0.15, one, at(0)) && s.frame(0.08, one, at(4)));
        assert!(!s.frame(0.03, one, at(8)));
        // A little late now and then: shown. Far too late: one picture every 100 ms.
        assert!(!s.frame(0.15, one, at(40)));
        let shown = (0..100).filter(|i| !s.frame(1.0, one, at(50 + i * 10))).count();
        assert!((9..=10).contains(&shown), "{shown}");
    }

    #[test]
    fn extract_range_rejects_traversal_and_bad_extensions() {
        let dir = std::env::temp_dir().join(format!("elmntl-vid-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("board.elmb");
        std::fs::write(&src, b"0123456789").unwrap();
        let good_hash = "a".repeat(64);
        assert!(extract_range(&src, 0, 5, "../evil", "mp4", "media").is_err());
        assert!(extract_range(&src, 0, 5, "C:\\evil", "mp4", "media").is_err());
        assert!(extract_range(&src, 0, 5, &good_hash, "exe", "media").is_err());
        assert!(extract_range(&src, 0, 5, &good_hash, "mp4/../../evil.bat", "media").is_err());
        assert!(extract_range(&src, 0, 999, &good_hash, "mp4", "media").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
