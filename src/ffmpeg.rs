//! Everything that talks to the `ffmpeg` executable.
//!
//! We run the standalone ffmpeg program instead of linking FFmpeg's C libraries:
//! no LLVM / dev-library setup, same behavior on Windows and macOS, and the app
//! can download ffmpeg by itself on first launch (or ship it in the installer).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

#[derive(Clone, Debug)]
pub enum Status {
    Searching,
    Downloading,
    Ready(PathBuf),
    Missing(String),
}

static STATUS: Mutex<Status> = Mutex::new(Status::Searching);
static CHANGED: Condvar = Condvar::new();

fn set_status(s: Status) {
    *STATUS.lock().unwrap() = s;
    CHANGED.notify_all();
}

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

/// Block until ffmpeg is found/downloaded (or definitely missing).
pub fn wait_ready() -> Result<PathBuf, String> {
    let mut s = STATUS.lock().unwrap();
    loop {
        match &*s {
            Status::Ready(p) => return Ok(p.clone()),
            Status::Missing(e) => return Err(e.clone()),
            _ => s = CHANGED.wait(s).unwrap(),
        }
    }
}

/// This app's own settings folder (recent boards, open tabs): separate from the local
/// ELMNTL Board so both can run side by side without mixing their tabs.
pub fn app_dir() -> PathBuf {
    let dir = test_dir("app").unwrap_or_else(|| dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("ELMNTL Board Online"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Heavy caches (ffmpeg, proxies, extracted videos, crops): shared with the local
/// ELMNTL Board, since they're keyed by content hash (no duplicate gigabytes).
pub fn cache_dir() -> PathBuf {
    let dir = test_dir("cache").unwrap_or_else(|| dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("ELMNTL Board"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where team copies and the server's boards go by default.
pub fn documents_dir() -> PathBuf {
    test_dir("Documents").or_else(dirs::document_dir).unwrap_or_else(std::env::temp_dir)
}

/// Where exported videos go.
pub fn downloads_dir() -> PathBuf {
    let dir = test_dir("Downloads").or_else(dirs::download_dir).unwrap_or_else(documents_dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// This is a test copy (see `test_dir`).
pub fn test_copy() -> bool {
    test_dir("").is_some()
}

/// ELMNTL_DATA_DIR=<folder>: a test copy with its own settings, caches and documents, that
/// never touches the real ones.
fn test_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os("ELMNTL_DATA_DIR").filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join(name))
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }
}

fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        v.push(dir.join(exe_name()));
        v.push(dir.join("ffmpeg").join(exe_name())); // bundled by the installer
        v.push(dir.join("../Resources/ffmpeg").join(exe_name())); // macOS .app bundle
    }
    v.push(cache_dir().join("ffmpeg").join(exe_name())); // auto-downloaded
    // GUI apps on macOS don't get the shell PATH, so check Homebrew explicitly.
    v.push(PathBuf::from("/opt/homebrew/bin/ffmpeg"));
    v.push(PathBuf::from("/usr/local/bin/ffmpeg"));
    v.push(PathBuf::from(exe_name())); // PATH
    v
}

fn works(path: &Path) -> bool {
    command(path).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Find ffmpeg in the background; download it if it's nowhere to be found.
pub fn init() {
    std::thread::Builder::new()
        .name("ffmpeg-init".into())
        .spawn(|| {
            if let Some(p) = candidates().into_iter().find(|p| works(p)) {
                log::info!("ffmpeg: {}", p.display());
                set_status(Status::Ready(p));
                return;
            }
            set_status(Status::Downloading);
            match download() {
                Ok(p) => set_status(Status::Ready(p)),
                Err(e) => {
                    log::warn!("ffmpeg download failed: {e}");
                    set_status(Status::Missing(e));
                }
            }
        })
        .expect("spawn ffmpeg-init");
}

/// Download a static ffmpeg build using tools every OS already has
/// (PowerShell on Windows, curl + unzip/tar elsewhere), so the app itself
/// needs no TLS/HTTP libraries.
fn download() -> Result<PathBuf, String> {
    let dest = cache_dir().join("ffmpeg");
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let target = dest.join(exe_name());
    let archive = dest.join("download.tmp");

    let (url, ok) = if cfg!(windows) {
        // Windows 10+ ships curl.exe and tar.exe (which also extracts .zip).
        let sources = [
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
            "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
        ];
        let unpack = dest.join("unpacked");
        let mut result = ("", false);
        for url in sources {
            let _ = std::fs::remove_dir_all(&unpack);
            let _ = std::fs::create_dir_all(&unpack);
            let fetched = quiet(Command::new(crate::install::system_program("curl.exe")))
                .args(["-L", "--fail", "--retry", "2", "--connect-timeout", "20", "--speed-limit", "50000", "--speed-time", "30", "-o"])
                .arg(&archive)
                .arg(url)
                .status()
                .is_ok_and(|s| s.success());
            let extracted = fetched
                && quiet(Command::new(crate::install::system_program("tar.exe"))).arg("-xf").arg(&archive).arg("-C").arg(&unpack).status().is_ok_and(|s| s.success());
            let copied = extracted && find_file(&unpack, exe_name()).is_some_and(|f| std::fs::copy(f, &target).is_ok());
            let _ = std::fs::remove_file(&archive);
            let _ = std::fs::remove_dir_all(&unpack);
            result = (url, copied);
            if copied {
                break;
            }
        }
        result
    } else if cfg!(target_os = "macos") {
        let url = if cfg!(target_arch = "aarch64") {
            "https://www.osxexperts.net/ffmpeg91arm.zip"
        } else {
            "https://ffmpeg.martin-riedl.de/redirect/latest/macos/amd64/release/ffmpeg.zip"
        };
        let ok = Command::new("curl").args(["-fsSL", "-o"]).arg(&archive).arg(url).status().is_ok_and(|s| s.success())
            && Command::new("unzip").args(["-o", "-q"]).arg(&archive).arg("-d").arg(&dest).status().is_ok_and(|s| s.success());
        let _ = std::fs::remove_file(&archive);
        // Make it runnable and clear the "downloaded from the internet" flag.
        let _ = Command::new("chmod").arg("+x").arg(&target).status();
        let _ = Command::new("xattr").args(["-d", "com.apple.quarantine"]).arg(&target).status();
        (url, ok)
    } else {
        let url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz";
        let ok = Command::new("curl").args(["-fsSL", "-o"]).arg(&archive).arg(url).status().is_ok_and(|s| s.success())
            && Command::new("tar")
                .args(["-xJf"])
                .arg(&archive)
                .arg("-C")
                .arg(&dest)
                .args(["--wildcards", "*/bin/ffmpeg", "--strip-components=2"])
                .status()
                .is_ok_and(|s| s.success());
        let _ = std::fs::remove_file(&archive);
        (url, ok)
    };
    log::info!("ffmpeg download from {url}: {}", if ok { "ok" } else { "failed" });
    if ok && works(&target) {
        Ok(target)
    } else {
        Err("couldn't download ffmpeg — check your internet connection, or put ffmpeg next to the app".into())
    }
}

/// No console window flash on Windows for helper processes.
fn quiet(mut c: Command) -> Command {
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name) {
                return Some(f);
            }
        } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

/// A `Command` for ffmpeg that never flashes a console window on Windows.
pub fn command(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// For encoding in the background: it uses every core, so what's playing goes first.
fn command_behind(ffmpeg: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = command(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
        c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    c
}

// ---------------------------------------------------------------------------
// Probing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct VideoInfo {
    /// Display size (rotation already applied).
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub fps: f64,
}

/// Only allow local files (and stdout pipe for rawvideo output), preventing FFmpeg SSRF /
/// playlist-driven network requests (HLS/HTTP/etc.) on untrusted remote board media.
const SAFE_PROTOCOLS: &str = "file,pipe";

/// Read video info from `ffmpeg -i` output (works with ffmpeg alone, no ffprobe needed).
pub fn probe(ff: &Path, path: &Path) -> Result<VideoInfo, String> {
    let out = command(ff).args(["-hide_banner", "-protocol_whitelist", "file", "-i"]).arg(path).output().map_err(|e| e.to_string())?;
    parse_probe(&String::from_utf8_lossy(&out.stderr)).ok_or_else(|| format!("no video stream in {}", path.display()))
}

fn parse_probe(text: &str) -> Option<VideoInfo> {
    let mut duration = 0.0;
    let mut dims = None;
    let mut fps = 0.0;
    let mut rotation = 0.0f64;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Duration: ") {
            duration = parse_hms(rest.split(',').next().unwrap_or("")).unwrap_or(0.0);
        } else if dims.is_none() && l.starts_with("Stream #") && l.contains("Video:") {
            let info = &l[l.find("Video:")? + 6..];
            for part in split_top_level(info) {
                let token = part.split_whitespace().next().unwrap_or("");
                if let Some((w, h)) = token.split_once('x')
                    && let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>())
                        && w > 0 && h > 0 && dims.is_none() {
                            dims = Some((w, h));
                        }
                let p = part.trim();
                if let Some(v) = p.strip_suffix(" fps") {
                    fps = v.trim().parse().unwrap_or(0.0);
                } else if fps == 0.0
                    && let Some(v) = p.strip_suffix(" tbr") {
                        fps = parse_rate(v.trim()).unwrap_or(0.0);
                    }
            }
        } else if dims.is_some() && l.contains("rotation of") {
            // "displaymatrix: rotation of -90.00 degrees"
            if let Some(v) = l.split("rotation of").nth(1).and_then(|s| s.split_whitespace().next()) {
                rotation = v.parse().unwrap_or(0.0);
            }
        }
    }
    let (mut w, mut h) = dims?;
    let r = (rotation.round() as i64).rem_euclid(360);
    if r == 90 || r == 270 {
        std::mem::swap(&mut w, &mut h);
    }
    if !(1.0..=240.0).contains(&fps) {
        fps = 30.0;
    }
    Some(VideoInfo { width: w, height: h, duration: duration.max(0.04), fps })
}

/// Split on commas that aren't inside parentheses ("yuv420p(tv, bt709)" stays whole).
fn split_top_level(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_hms(s: &str) -> Option<f64> {
    let mut parts = s.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let sec: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + sec)
}

fn parse_rate(s: &str) -> Option<f64> {
    let s = s.trim_end_matches('k');
    match s.split_once('/') {
        Some((a, b)) => Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?),
        None => s.parse().ok(),
    }
}

/// Scale (w, h) to fit `max_h` height (never upscaling), keeping both even.
pub fn fit_even(info: &VideoInfo, max_h: u32) -> (u32, u32) {
    let h = max_h.min(info.height).max(2);
    let w = (info.width as f64 * h as f64 / info.height as f64).round() as u32;
    (w.max(2) & !1, h & !1)
}

/// Grab one frame as RGBA (for the poster shown before playback starts).
pub fn extract_frame(ff: &Path, path: &Path, at: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let run = |t: f64| -> Result<Vec<u8>, String> {
        let out = command(ff)
            .args(["-hide_banner", "-loglevel", "error", "-protocol_whitelist", SAFE_PROTOCOLS, "-ss", &format!("{t:.3}"), "-i"])
            .arg(path)
            .args(["-frames:v", "1", "-an", "-sn", "-vf", &format!("scale={w}:{h}:flags=bilinear")])
            .args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
            .stderr(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if out.stdout.len() >= (w * h * 4) as usize {
            Ok(out.stdout[..(w * h * 4) as usize].to_vec())
        } else {
            Err("could not read a frame".into())
        }
    };
    run(at).or_else(|_| run(0.0))
}

/// Grab the frame shown at time `t`. Seeks half a frame early so ffmpeg (which
/// returns the first frame at or after the seek point) lands on the nearest frame.
pub fn extract_frame_exact(ff: &Path, path: &Path, t: f64, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let out = command(ff)
        .args(["-hide_banner", "-loglevel", "error", "-protocol_whitelist", SAFE_PROTOCOLS, "-ss", &format!("{:.4}", t.max(0.0)), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-an", "-sn", "-vf", &format!("scale={w}:{h}:flags=bilinear")])
        .args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let len = (w * h * 4) as usize;
    if out.stdout.len() >= len { Ok(out.stdout[..len].to_vec()) } else { Err("no frame at that time".into()) }
}

// ---------------------------------------------------------------------------
// Proxies (small, fast-seeking copies used when a clip is small on screen)
// ---------------------------------------------------------------------------

/// A clip plays the smallest of these that isn't stretched on screen (`video::Tier`).
pub const PROXY_HEIGHTS: [u32; 3] = [180, 360, 720];

pub fn proxy_paths(hash_hex: &str) -> [PathBuf; 3] {
    let dir = cache_dir().join("proxies");
    let _ = std::fs::create_dir_all(&dir);
    PROXY_HEIGHTS.map(|h| dir.join(format!("{hash_hex}_{h}.mp4")))
}

/// Encode the 180p, 360p and 720p proxies in one ffmpeg run. Writes to temp names and
/// renames at the end, so a half-written proxy is never used.
pub fn make_proxies(ff: &Path, src: &Path, out: &[PathBuf; 3]) -> Result<(), String> {
    let tmp: Vec<PathBuf> = out.iter().map(|p| p.with_extension("tmp.mp4")).collect();
    // (bicubic: sharper than bilinear when making them smaller.)
    let filter = format!(
        "[0:v]split=3[a][b][c];[a]scale=-2:'min({},ih)':flags=bicubic[o1];[b]scale=-2:'min({},ih)':flags=bicubic[o2];[c]scale=-2:'min({},ih)':flags=bicubic[o3]",
        PROXY_HEIGHTS[0], PROXY_HEIGHTS[1], PROXY_HEIGHTS[2]
    );
    let try_codec = |codec_args: &[&str]| -> Result<(), String> {
        let mut c = command_behind(ff);
        c.args(["-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file", "-y", "-i"]).arg(src).args(["-filter_complex", &filter]);
        for (i, t) in tmp.iter().enumerate() {
            c.args(["-map", &format!("[o{}]", i + 1), "-an", "-sn", "-dn"]);
            c.args(codec_args);
            c.args(["-pix_fmt", "yuv420p", "-fpsmax", "60", "-movflags", "+faststart", "-f", "mp4"]).arg(t);
        }
        let out = c.stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("proxy encode failed").to_string())
        }
    };
    // Short GOP (15 frames) = fast seeking when switching quality tiers. CRF 22: clean enough to
    // look like the original at the size it's shown (27 was mushy).
    try_codec(&["-c:v", "libx264", "-preset", "veryfast", "-crf", "22", "-g", "15", "-sc_threshold", "0"])
        .or_else(|_| try_codec(&["-c:v", "mpeg4", "-q:v", "4", "-g", "15"]))?;
    for (t, o) in tmp.iter().zip(out) {
        std::fs::rename(t, o).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The proxies of a clip for the same clip at another rate (see `retime`). Not if they don't have
/// all its frames: then they're made new, as for any clip.
pub fn retime_proxies(ff: &Path, old: &[PathBuf; 3], from: u32, to: u32, new: &[PathBuf; 3]) {
    let whole = |p: &PathBuf| p.exists() && probe(ff, p).is_ok_and(|i| (i.fps - from as f64).abs() < 0.01);
    if old.iter().all(whole) && !new.iter().all(|p| p.exists()) {
        for (o, n) in old.iter().zip(new) {
            let _ = retime(ff, o, from, to, n);
        }
    }
}

// ---------------------------------------------------------------------------
// Cutting a part of a clip (the crop editor)
// ---------------------------------------------------------------------------

/// Write `src` from `start` for `len` seconds to `out` (frame-accurate: re-encoded).
/// `audio`: keep the sound track (if the clip has one). `progress` gets 0..1.
/// Writes to a temp name and renames at the end.
pub fn cut_clip(
    ff: &Path,
    src: &Path,
    start: f64,
    len: f64,
    audio: bool,
    out: &Path,
    progress: &dyn Fn(f32),
) -> Result<(), String> {
    use std::io::BufRead;
    let tmp = out.with_extension("tmp.mp4");
    let try_codec = |codec_args: &[&str]| -> Result<(), String> {
        let mut c = command(ff);
        c.args(["-hide_banner", "-loglevel", "error", "-nostats", "-protocol_whitelist", SAFE_PROTOCOLS, "-y"]);
        c.args(["-ss", &format!("{start:.4}"), "-i"]).arg(src);
        c.args(["-t", &format!("{len:.4}"), "-map", "0:v:0", "-sn", "-dn"]);
        if audio {
            c.args(["-map", "0:a:0?", "-c:a", "aac", "-b:a", "192k"]);
        } else {
            c.arg("-an");
        }
        c.args(codec_args);
        c.args(["-pix_fmt", "yuv420p", "-movflags", "+faststart", "-progress", "pipe:1", "-f", "mp4"]).arg(&tmp);
        let mut child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        if let Some(stdout) = child.stdout.take() {
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                // "out_time_us=1234567" (older builds call the same number out_time_ms).
                let v = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms="));
                if let Some(us) = v.and_then(|v| v.trim().parse::<f64>().ok()) {
                    progress(((us / 1e6) / len.max(0.001)).clamp(0.0, 1.0) as f32);
                }
            }
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("cut failed").to_string())
        }
    };
    try_codec(&["-c:v", "libx264", "-preset", "fast", "-crf", "16"])
        .or_else(|_| try_codec(&["-c:v", "mpeg4", "-q:v", "2"]))?;
    std::fs::rename(&tmp, out).map_err(|e| e.to_string())
}

/// The whole video as an mp4. H.264 and H.265 are only put into the new file: quick, and nothing
/// is lost. Everything else is encoded.
pub fn to_mp4(ff: &Path, src: &Path, out: &Path) -> Result<(), String> {
    let probe = command(ff).args(["-hide_banner", "-protocol_whitelist", "file", "-i"]).arg(src).output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&probe.stderr).into_owned();
    let stream = |kind: &str| text.lines().find_map(|l| l.trim().strip_prefix("Stream #")?.split_once(kind).map(|(_, codec)| codec.to_string()));
    let video = stream(" Video: ").ok_or("there's no video in it")?;
    let sound = stream(" Audio: ").is_some_and(|a| a.starts_with("aac"));
    let run = |args: &[&str]| -> Result<(), String> {
        let mut c = command_behind(ff);
        c.args(["-hide_banner", "-loglevel", "error", "-nostats", "-protocol_whitelist", "file", "-y", "-i"]).arg(src);
        c.args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"]).args(args);
        c.args(if sound { &["-c:a", "copy"][..] } else { &["-c:a", "aac", "-b:a", "256k"] });
        c.args(["-movflags", "+faststart", "-f", "mp4"]).arg(out);
        let done = c.stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
        if done.status.success() {
            return Ok(());
        }
        Err(String::from_utf8_lossy(&done.stderr).lines().last().unwrap_or("ffmpeg failed").to_string())
    };
    let copied = match &video {
        v if v.starts_with("h264") => run(&["-c:v", "copy"]),
        v if v.starts_with("hevc") => run(&["-c:v", "copy", "-tag:v", "hvc1"]),
        _ => Err(String::new()),
    };
    // (H.264 needs even sides.)
    copied.or_else(|_| {
        run(&["-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2:0:0", "-pix_fmt", "yuv420p", "-c:v", "libx264", "-preset", "fast", "-crf", "16"])
    })
}

/// Where a sequence's frames are (`sequence.rs`).
pub enum Frames {
    /// ".../shot_%04d.png" from this number on, with none missing.
    Pattern { path: PathBuf, first: u32 },
    /// A list of the frames that we wrote ourselves (ffconcat).
    List(PathBuf),
}

/// Clock of the clips made from frames, ticks per second: a frame is a whole number of them at
/// every rate in `sequence::RATES`, so `retime` is exact however often the rate is changed.
const FRAME_CLOCK: &str = "76800";

/// The same frames at another rate, as a new file: nothing is encoded again, so it's quick and
/// loses nothing. (Only for clips from `frames_to_clip`.)
pub fn retime(ff: &Path, src: &Path, from: u32, to: u32, out: &Path) -> Result<(), String> {
    let tmp = out.with_extension("tmp.mp4");
    let mut c = command(ff);
    c.args(["-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file", "-y", "-i"]).arg(src);
    let times = format!("setts=pts=round(PTS*{from}/{to}):dts=round(DTS*{from}/{to}):duration=round(DURATION*{from}/{to})");
    c.args(["-map", "0:v:0", "-c", "copy", "-bsf:v", &times, "-video_track_timescale", FRAME_CLOCK]);
    c.args(["-movflags", "+faststart", "-f", "mp4"]).arg(&tmp);
    let done = c.stdout(Stdio::null()).stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
    let made = if done.status.success() {
        std::fs::rename(&tmp, out).map_err(|e| e.to_string())
    } else {
        Err(String::from_utf8_lossy(&done.stderr).lines().last().unwrap_or("ffmpeg failed").to_string())
    };
    if made.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    made
}

/// An mp4 from `count` frames, `size` big. See-through parts become black. `linear`: EXR, whose
/// light values are turned into what a screen shows (sRGB). `progress` gets 0..1; `stop` ends it.
/// Writes to a temp name and renames at the end.
#[allow(clippy::too_many_arguments)]
pub fn frames_to_clip(
    ff: &Path,
    frames: &Frames,
    linear: bool,
    fps: u32,
    count: u32,
    (w, h): (u32, u32),
    out: &Path,
    progress: &dyn Fn(f32),
    stop: &AtomicBool,
) -> Result<(), String> {
    use std::io::BufRead;
    let tmp = out.with_extension("tmp.mp4");
    let mut filter = match frames {
        Frames::Pattern { .. } => String::new(),
        Frames::List(_) => format!("setpts=N/({fps}*TB),"),
    };
    filter.push_str(match linear {
        // (EXR colours are multiplied by their alpha already.)
        true => "zscale=tin=linear:t=iec61966-2-1:pin=bt709:p=bt709:min=gbr:m=gbr,format=gbrp",
        false => "format=gbrap,premultiply=inplace=1",
    });
    filter.push_str(&format!(
        ",scale={w}:{h}:out_color_matrix=bt709:out_range=tv,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    ));
    let stopped = || stop.load(Ordering::Relaxed);
    let try_codec = |codec_args: &[&str]| -> Result<(), String> {
        let mut c = command_behind(ff);
        c.args(["-hide_banner", "-loglevel", "error", "-nostats", "-protocol_whitelist", SAFE_PROTOCOLS, "-y"]);
        match frames {
            Frames::Pattern { path, first } => {
                c.args(["-f", "image2", "-framerate", &fps.to_string(), "-start_number", &first.to_string(), "-i"]).arg(path)
            }
            Frames::List(path) => c.args(["-f", "concat", "-safe", "0", "-i"]).arg(path),
        };
        c.args(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &filter]).args(codec_args);
        // (A key frame every second at least: scrubbing stays quick.)
        c.args(["-g", &fps.to_string(), "-r", &fps.to_string(), "-fps_mode", "cfr", "-frames:v", &count.to_string()]);
        c.args(["-pix_fmt", "yuv420p", "-video_track_timescale", FRAME_CLOCK, "-movflags", "+faststart"]);
        c.args(["-progress", "pipe:1", "-f", "mp4"]).arg(&tmp);
        let mut child = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        // (Read on the side: an error for each frame would fill the pipe and block ffmpeg.)
        let errors = child.stderr.take().map(|e| {
            std::thread::spawn(move || std::io::BufReader::new(e).lines().map_while(Result::ok).last())
        });
        if let Some(stdout) = child.stdout.take() {
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if stopped() {
                    let _ = child.kill();
                }
                if let Some(n) = line.strip_prefix("frame=").and_then(|v| v.trim().parse::<f32>().ok()) {
                    progress((n / count.max(1) as f32).min(1.0));
                }
            }
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        let said = errors.and_then(|t| t.join().ok()).flatten();
        if status.success() { Ok(()) } else { Err(said.unwrap_or_else(|| "ffmpeg failed".into())) }
    };
    let made = try_codec(&["-c:v", "libx264", "-preset", "fast", "-crf", "14"])
        .or_else(|e| if stopped() { Err(e) } else { try_codec(&["-c:v", "mpeg4", "-q:v", "2"]).map_err(|_| e) })
        .and_then(|()| if stopped() { Err("stopped".into()) } else { Ok(()) })
        .and_then(|()| std::fs::rename(&tmp, out).map_err(|e| e.to_string()));
    if made.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    made
}

// ---------------------------------------------------------------------------
// Decoding for playback
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decode {
    /// Proxies are tiny: one thread each keeps 50 clips cheap on RAM and scheduling.
    Small,
    /// On the processor: for normal clips it starts in a third of the time the graphics card needs.
    Soft,
    /// On the graphics card (big clips).
    Gpu,
}

/// A clip as a list that plays it over and over (ffconcat). Each round takes exactly `len`
/// seconds, as the clip's clock in the app does. (`-stream_loop` takes the length of the video
/// track, some hundredths more or less: after a few rounds the picture was half a second off,
/// and jumped whenever another quality started.)
fn rounds(path: &Path, len: f64) -> String {
    let p = path.to_string_lossy().replace('\\', "/").replace('\'', r"'\''");
    let one = format!("file 'file:{p}'\ninpoint 0\noutpoint {len:.6}\nduration {len:.6}\n");
    // (An hour, then the app starts it again.)
    format!("ffconcat version 1.0\n{}", one.repeat((3600.0 / len.max(0.01)).ceil().clamp(2.0, 3000.0) as usize))
}

/// Start an ffmpeg process that plays `path` from `start` seconds (`len`: again and again, each
/// round that long) and writes raw RGBA frames of exactly `w`x`h` at a constant `fps` to stdout.
#[allow(clippy::too_many_arguments)]
pub fn spawn_decoder(ff: &Path, path: &Path, start: f64, len: Option<f64>, w: u32, h: u32, fps: f64, how: Decode) -> Result<Child, String> {
    use std::io::Write;
    let mut c = command(ff);
    // (On the card: its messages say whether it really got the card, `video::DecodeSession::on_card`.)
    let level = if how == Decode::Gpu { "verbose" } else { "error" };
    c.args(["-hide_banner", "-loglevel", level, "-nostdin", "-protocol_whitelist", SAFE_PROTOCOLS]);
    match how {
        Decode::Small => c.args(["-threads", "1", "-filter_threads", "1"]),
        Decode::Soft => c.args(["-threads", "4"]),
        Decode::Gpu => c.args(["-hwaccel", "auto"]),
    };
    c.args(["-ss", &format!("{start:.4}")]);
    match len {
        Some(_) => c.args(["-f", "concat", "-safe", "0", "-i", "pipe:0"]).stdin(Stdio::piped()),
        None => c.args(["-stream_loop", "-1", "-i"]).arg(path),
    };
    c.args(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf", &format!("scale={w}:{h}:flags=bilinear")]);
    c.args(["-pix_fmt", "rgba", "-fps_mode", "cfr", "-r", &format!("{fps:.3}"), "-f", "rawvideo", "pipe:1"]);
    let err = if how == Decode::Gpu { Stdio::piped() } else { Stdio::null() };
    let mut child = c.stdout(Stdio::piped()).stderr(err).spawn().map_err(|e| e.to_string())?;
    if let (Some(len), Some(mut list)) = (len, child.stdin.take()) {
        let _ = list.write_all(rounds(path, len).as_bytes()); // (ended already: there's no picture either)
    }
    Ok(child)
}

// ---------------------------------------------------------------------------
// Synthetic clips for the stress test
// ---------------------------------------------------------------------------

pub fn generate_test_clip(ff: &Path, out: &Path, index: usize, w: u32, h: u32, seconds: u32) -> Result<(), String> {
    let hue = (index * 37) % 360;
    let src = format!("testsrc2=size={w}x{h}:rate=30:duration={seconds}");
    let vf = format!("hue=h={hue}");
    let status = command(ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-vf", &vf])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-crf", "30", "-g", "30", "-pix_fmt", "yuv420p"])
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err("test clip encode failed".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mov's picture stays the same bytes, a webm (odd sides, other sound) is encoded.
    #[test]
    fn other_formats_become_mp4s() {
        let ff = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/ffmpeg/ffmpeg.exe");
        if !ff.exists() {
            eprintln!("no ffmpeg at {}, skipped", ff.display());
            return;
        }
        let dir = std::env::temp_dir().join(format!("elmntl-mp4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, size, codecs) in [
            ("a.mov", "320x180", ["-c:v", "libx264", "-c:a", "pcm_s16le"]),
            ("b.webm", "321x181", ["-c:v", "libvpx-vp9", "-c:a", "libopus"]),
        ] {
            let (src, out) = (dir.join(name), dir.join(format!("{name}.mp4.part")));
            let made = command(&ff)
                .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=size={size}:rate=30:duration=1")])
                .args(["-f", "lavfi", "-i", "sine=duration=1", "-pix_fmt", "yuv420p"])
                .args(codecs)
                .arg(&src)
                .output()
                .unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
            to_mp4(&ff, &src, &out).unwrap();
            let info = probe(&ff, &out).unwrap();
            assert_eq!((info.width, info.height, info.fps), (320, 180, 30.0));
            assert!((info.duration - 1.0).abs() < 0.1);
            let said = command(&ff).args(["-hide_banner", "-i"]).arg(&out).output().unwrap().stderr;
            let said = String::from_utf8_lossy(&said).into_owned();
            assert!(said.contains("Video: h264") && said.contains("Audio: aac"), "{said}");
            let picture = |f: &Path| command(&ff).args(["-loglevel", "error", "-i"]).arg(f).args(["-map", "0:v", "-f", "md5", "-"]).output().unwrap().stdout;
            assert_eq!(picture(&src) == picture(&out), name == "a.mov");
        }
        assert!(to_mp4(&ff, &dir.join("none.mov"), &dir.join("x")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_ffmpeg_probe_output() {
        let text = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'a.mp4':\n  Duration: 00:01:02.50, start: 0.000000, bitrate: 5000 kb/s\n  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 4996 kb/s, 29.97 fps, 29.97 tbr, 30k tbn (default)\n      Side data:\n        displaymatrix: rotation of -90.00 degrees\n";
        let i = parse_probe(text).unwrap();
        assert_eq!((i.width, i.height), (1080, 1920));
        assert!((i.duration - 62.5).abs() < 1e-6);
        assert!((i.fps - 29.97).abs() < 1e-6);
    }
}
