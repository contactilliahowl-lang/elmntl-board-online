//! Crop editor: pick a part of a clip (in/out range) in a popup with a preview and a
//! strip of frame thumbnails, then "Commit" cuts it with ffmpeg into a new file that's
//! dropped on the board next to the original.

use crate::board::ItemId;
use crate::ffmpeg::{self, VideoInfo};
use crate::video::{self, DecodeSession, SeekResult, Tier};
use crossbeam_channel::{Receiver, bounded, unbounded};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Thumbnails in the strip under the preview.
pub const THUMBS: usize = 10;
/// Preview speeds (also the board clips' speed menu).
pub const SPEEDS: [f64; 4] = [0.1, 0.25, 0.5, 1.0];
/// Shortest range you can keep.
pub const MIN_LEN: f64 = 0.1;

pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub struct CropEditor {
    pub item: ItemId,
    /// Tab whose board the clip is on (the new clip goes there).
    pub owner: u64,
    pub name: String,
    src: PathBuf,
    pub info: VideoInfo,
    /// Kept part, in seconds.
    pub range: (f64, f64),
    /// Playhead (seconds).
    pub t: f64,
    pub playing: bool,
    pub speed: f64,
    /// Keep the sound track in the new clip.
    pub audio: bool,
    preview: (u32, u32),
    session: Option<DecodeSession>,
    /// (media time of the session's first frame, wall time it showed) once it showed.
    clock: Option<(f64, Instant)>,
    session_start: f64,
    seek_rx: Option<Receiver<Option<SeekResult>>>,
    want_seek: bool,
    /// New preview frame to upload (taken by the UI).
    pub new_frame: Option<(u32, u32, Vec<u8>)>,
    thumb_rx: Receiver<(usize, Thumb)>,
    /// Thumbnails that arrived and still need uploading (taken by the UI).
    pub new_thumbs: Vec<(usize, Thumb)>,
    /// GPU copies made by the UI (dropped with the editor).
    pub frame_tex: Option<egui::TextureHandle>,
    pub thumb_tex: Vec<Option<egui::TextureHandle>>,
}

impl CropEditor {
    /// `src`: the original file; `thumb_src`: a small proxy if there is one (faster).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ff: &Path,
        item: ItemId,
        owner: u64,
        name: String,
        src: PathBuf,
        thumb_src: PathBuf,
        info: VideoInfo,
        t: f64,
    ) -> Self {
        let preview = ffmpeg::fit_even(&info, 720);
        // Thumbnails on a background thread, one ffmpeg seek each.
        let (tx, thumb_rx) = unbounded();
        let (ffp, path, dur) = (ff.to_path_buf(), thumb_src, info.duration);
        let (tw, th) = ffmpeg::fit_even(&info, 120);
        let _ = std::thread::Builder::new().name("crop-thumbs".into()).spawn(move || {
            for i in 0..THUMBS {
                let at = (i as f64 + 0.5) / THUMBS as f64 * dur;
                if let Ok(data) = ffmpeg::extract_frame_exact(&ffp, &path, at, tw, th)
                    && tx.send((i, Thumb { w: tw, h: th, data })).is_err()
                {
                    return; // editor closed
                }
            }
        });
        let mut ed = Self {
            item,
            owner,
            name,
            src,
            info,
            range: (0.0, info.duration),
            t: t.clamp(0.0, info.duration),
            playing: false,
            speed: 1.0,
            audio: true,
            preview,
            session: None,
            clock: None,
            session_start: 0.0,
            seek_rx: None,
            want_seek: true,
            new_frame: None,
            thumb_rx,
            new_thumbs: Vec::new(),
            frame_tex: None,
            thumb_tex: (0..THUMBS).map(|_| None).collect(),
        };
        ed.t = ed.t.min(ed.last_frame_time());
        ed
    }

    pub fn duration(&self) -> f64 {
        self.info.duration
    }

    fn last_frame_time(&self) -> f64 {
        (self.duration() - 1.0 / self.info.fps.max(1.0)).max(0.0)
    }

    pub fn source(&self) -> &Path {
        &self.src
    }

    pub fn toggle_play(&mut self) {
        let playing = !self.playing;
        self.set_playing(playing);
    }

    pub fn set_playing(&mut self, playing: bool) {
        if playing == self.playing {
            return;
        }
        self.playing = playing;
        self.session = None;
        self.clock = None;
        if playing {
            // From the start of the range if the playhead is outside it (or at its end).
            if self.t < self.range.0 || self.t >= self.range.1 - 0.5 / self.info.fps.max(1.0) {
                self.t = self.range.0;
            }
        } else {
            self.want_seek = true; // show the exact frame where it stopped
        }
    }

    /// Move the playhead. Playing: continues from there. Paused: shows that frame.
    pub fn seek(&mut self, t: f64) {
        self.t = t.clamp(0.0, self.last_frame_time());
        self.session = None;
        self.clock = None;
        if !self.playing {
            self.want_seek = true;
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
        if self.playing {
            self.session = None; // re-paced from the current time
            self.clock = None;
        }
    }

    /// Set the range (sorted, at least MIN_LEN long, inside the clip).
    pub fn set_range(&mut self, a: f64, b: f64) {
        let dur = self.duration();
        let (a, b) = (a.clamp(0.0, dur), b.clamp(0.0, dur));
        self.range = if b - a < MIN_LEN {
            if a + MIN_LEN <= dur { (a, a + MIN_LEN) } else { ((dur - MIN_LEN).max(0.0), dur) }
        } else {
            (a, b)
        };
    }

    /// Advance playback, start/stop decoders, collect frames. Call every frame.
    /// Returns true while something is moving (keep redrawing).
    pub fn update(&mut self, ff: &Path, now: Instant) -> bool {
        while let Ok(t) = self.thumb_rx.try_recv() {
            self.new_thumbs.push(t);
        }
        let (w, h) = self.preview;
        if self.playing {
            if let Some((t0, wall0)) = self.clock {
                self.t = t0 + (now - wall0).as_secs_f64() * self.speed;
                if self.t >= self.range.1 {
                    // Loop the range.
                    self.t = self.range.0;
                    self.session = None;
                    self.clock = None;
                }
            }
            if self.session.is_none() {
                let fps = self.info.fps.clamp(1.0, 60.0);
                self.session_start = self.t;
                self.session =
                    Some(DecodeSession::from(ff, video::Reel { path: &self.src, width: w, height: h, fps, speed: self.speed, how: ffmpeg::Decode::Gpu }, self.t, Tier::Full));
            }
            if let Some(s) = self.session.as_mut() {
                if let Some(f) = s.poll(now) {
                    if self.clock.is_none() {
                        self.clock = Some((self.session_start, now));
                    }
                    self.new_frame = Some((w, h, f.data));
                }
                if s.dead {
                    self.session = None;
                    self.playing = false;
                }
            }
            return true;
        }
        if self.want_seek && self.seek_rx.is_none() {
            self.want_seek = false;
            let t = (self.t - 0.5 / self.info.fps.max(1.0)).max(0.0);
            self.seek_rx = Some(video::spawn_seek(ff, &self.src, t, w, h));
        }
        if let Some(rx) = &self.seek_rx {
            match rx.try_recv() {
                Ok(r) => {
                    self.seek_rx = None;
                    if let Some(r) = r {
                        self.new_frame = Some((r.width, r.height, r.data));
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => return true,
                Err(_) => self.seek_rx = None,
            }
        }
        self.want_seek || self.seek_rx.is_some()
    }
}

/// A running cut (after Commit).
pub struct CutJob {
    pub owner: u64,
    /// The original clip's item (the new one goes next to it).
    pub item: ItemId,
    pub progress: f32,
    rx: Receiver<CutMsg>,
}

enum CutMsg {
    Progress(f32),
    Done(Result<PathBuf, String>),
}

pub enum CutEvent {
    Done { owner: u64, item: ItemId, path: PathBuf },
    Failed(String),
}

impl CutJob {
    /// Start cutting what the editor has selected.
    pub fn start(ff: &Path, ed: &CropEditor) -> Self {
        let (tx, rx) = bounded(64);
        let (ffp, src) = (ff.to_path_buf(), ed.source().to_path_buf());
        let (a, b, audio) = (ed.range.0, ed.range.1, ed.audio);
        let out = output_path(&ed.name, a, b);
        let _ = std::thread::Builder::new().name("crop-cut".into()).spawn(move || {
            let ptx = tx.clone();
            let r = ffmpeg::cut_clip(&ffp, &src, a, b - a, audio, &out, &move |p| {
                let _ = ptx.try_send(CutMsg::Progress(p));
            })
            .map(|_| out);
            let _ = tx.send(CutMsg::Done(r));
        });
        Self { owner: ed.owner, item: ed.item, progress: 0.0, rx }
    }

    /// Some(event) once finished.
    pub fn poll(&mut self) -> Option<CutEvent> {
        loop {
            match self.rx.try_recv() {
                Ok(CutMsg::Progress(p)) => self.progress = p,
                Ok(CutMsg::Done(Ok(path))) => return Some(CutEvent::Done { owner: self.owner, item: self.item, path }),
                Ok(CutMsg::Done(Err(e))) => return Some(CutEvent::Failed(e)),
                Err(crossbeam_channel::TryRecvError::Empty) => return None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    return Some(CutEvent::Failed("the cut stopped unexpectedly".into()));
                }
            }
        }
    }
}

/// `%LOCALAPPDATA%\ELMNTL Board\crops\<name> 1.20-3.45.mp4` (numbered if it exists).
fn output_path(name: &str, a: f64, b: f64) -> PathBuf {
    let dir = ffmpeg::cache_dir().join("crops");
    let _ = std::fs::create_dir_all(&dir);
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "clip".into());
    let stem: String = stem.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let base = format!("{stem} {a:.2}-{b:.2}");
    let mut p = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).mp4"));
        n += 1;
    }
    p
}

/// "00:00:01.033"
pub fn fmt_time(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cuts a generated 3 s clip to 1.0..2.5 s and checks the result's length.
    /// Needs ffmpeg next to the release build (skipped otherwise).
    #[test]
    fn cut_makes_the_right_length() {
        let ff = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/release/ffmpeg/ffmpeg.exe");
        if !ff.exists() {
            eprintln!("no ffmpeg at {}, skipped", ff.display());
            return;
        }
        let dir = std::env::temp_dir().join(format!("elmb-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        ffmpeg::generate_test_clip(&ff, &src, 1, 320, 180, 3).unwrap();
        let out = dir.join("out.mp4");
        let last = std::sync::Mutex::new(0.0f32);
        ffmpeg::cut_clip(&ff, &src, 1.0, 1.5, true, &out, &|p| *last.lock().unwrap() = p).unwrap();
        let info = ffmpeg::probe(&ff, &out).unwrap();
        assert!((info.duration - 1.5).abs() < 0.1, "{}", info.duration);
        assert!(*last.lock().unwrap() > 0.5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(1.033), "00:00:01.033");
        assert_eq!(fmt_time(3725.5), "01:02:05.500");
    }
}
