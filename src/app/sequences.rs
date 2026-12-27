//! Image sequences on the board (`crate::sequence` finds the frames and makes the clips): the
//! question when frames are dropped, the finished clip, and Refresh.

use super::*;
use crate::export;
use crate::sequence::{self, Clip, Goal, Order, Sequence};

/// "Image sequence": asked when dropped or opened files are frames.
pub struct SeqPrompt {
    pub seqs: Vec<Sequence>,
    /// What was dropped, and what of it isn't in a sequence.
    paths: Vec<PathBuf>,
    rest: Vec<PathBuf>,
    /// Where it was dropped.
    at: DVec2,
}

/// A refreshed clip that's being loaded, and the one it takes the place of.
pub(super) struct Swap {
    owner: u64,
    old: MediaId,
    new: MediaId,
}

impl SeqPrompt {
    /// Only one picture was dropped (not a selection, not a folder).
    pub fn dropped_one(&self) -> bool {
        matches!(&self.paths[..], [p] if p.is_file())
    }
}

impl App {
    /// Dropped or opened files. Frames of an image sequence: ask first.
    pub(super) fn add_files(&mut self, paths: Vec<PathBuf>, anchor: Option<DVec2>) {
        let (seqs, rest) = match &paths[..] {
            [one] if one.is_file() => (sequence::find(one).into_iter().collect(), Vec::new()),
            _ => sequence::group(files_in(paths.clone())),
        };
        if seqs.is_empty() {
            self.import_files(paths, anchor);
            return;
        }
        let at = self.drop_anchor(anchor);
        self.commit_edit();
        self.file_menu_open = false;
        self.seq_prompts.push(SeqPrompt { seqs, paths, rest, at });
        self.window.request_redraw();
    }

    /// The answer: one clip of each sequence, or the files as pictures.
    pub(super) fn answer_sequences(&mut self, clips: bool) {
        if self.seq_prompts.is_empty() {
            return;
        }
        let p = self.seq_prompts.remove(0);
        if self.timed_out().is_some() {
            return self.set_status("You're in timeout: nothing can be added");
        }
        if !clips {
            self.import_files(p.paths, Some(p.at));
            return;
        }
        self.prefs.save(); // (the frame rate)
        // (With "New pictures fit the view" off: at real size.)
        let side = if self.prefs.fit_new { self.camera.viewport.min_element() * 0.6 / self.camera.zoom } else { f64::INFINITY };
        for (i, seq) in p.seqs.into_iter().enumerate() {
            let goal = Goal::New { at: p.at, side, beside: i > 0 || !p.rest.is_empty() };
            self.sequences.add(Order { owner: self.media.owner, goal, seq, fps: self.prefs.seq_fps, retime: None });
        }
        if !p.rest.is_empty() {
            self.import_files(p.rest, Some(p.at));
        }
        self.window.request_redraw();
    }

    /// The frames this clip was made from (on this PC).
    pub fn sequence_of(&self, mid: MediaId) -> Option<&sequence::Link> {
        self.seq_links.get(&self.media.get(mid)?.hash?)
    }

    /// "Refresh" on a clip: make it again from the frames that are in the folder now.
    pub(super) fn refresh_sequence(&mut self, mid: MediaId) {
        let Some(link) = self.sequence_of(mid).cloned() else { return };
        self.remake(mid, link.seq, link.fps, None);
    }

    /// Another frame rate picked under the clip.
    pub(super) fn sequence_fps(&mut self, mid: MediaId, fps: u32) {
        let Some(link) = self.sequence_of(mid).cloned().filter(|l| l.fps != fps) else { return };
        let clip = self.media.get(mid).and_then(|m| m.video.as_ref()?.play_path.clone());
        if let Some(clip) = clip {
            self.remake(mid, link.seq, fps, Some((clip, link.fps)));
        }
    }

    /// "Export": the clip as an mp4, shown in Explorer. One made from frames goes beside them, any
    /// other video (and a GIF, made into an mp4) into Downloads. `ask` (Ctrl): where to, and its name.
    pub(super) fn export_clip(&mut self, mid: MediaId, ask: bool) {
        let Some(m) = self.media.get(mid) else { return };
        let clip: Box<dyn FnOnce() -> Result<PathBuf, String> + Send> = match m.video.as_ref() {
            Some(v) => match v.play_path.clone() {
                Some(p) => Box::new(move || Ok(p)),
                None => return self.set_status("This clip is still loading"),
            },
            None => match gif_file(m) {
                Some(get) => get,
                None => return self.set_status("This GIF is still loading"),
            },
        };
        if self.exporting.is_some() {
            return self.set_status("Another clip is still being exported"); // (one at a time)
        }
        let link = self.sequence_of(mid).cloned();
        let (folder, name) = match &link {
            Some(l) => (l.seq.folder.clone(), sequence::export_name(&l.seq, l.fps)),
            None => (ffmpeg::downloads_dir(), export::file_name(&m.name)),
        };
        let picked = if ask {
            let mut dialog = rfd::FileDialog::new()
                .set_parent(&*self.window)
                .set_title("Export as")
                .add_filter("MP4 video", &["mp4"])
                .set_file_name(&name);
            if folder.is_dir() {
                dialog = dialog.set_directory(&folder);
            }
            let Some(file) = dialog.save_file() else { return };
            Some(file)
        } else {
            None
        };
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.exporting = Some((mid, rx));
        let _ = std::thread::Builder::new().name("export".into()).spawn(move || {
            let clip = match clip() {
                Ok(c) => c,
                Err(e) => return drop(tx.send(Err(e))),
            };
            let _ = tx.send(match (picked, link) {
                (Some(file), _) => export::save_as(&clip, &file),
                (None, Some(l)) => sequence::export(&clip, &l.seq, l.fps),
                (None, None) => export::quick(&clip, &folder, &name),
            });
        });
        self.window.request_redraw();
    }

    /// One GIF on its own is selected (it gets "Export" like a clip).
    pub fn selected_gif(&self) -> Option<(ItemId, MediaId)> {
        if self.selection.len() != 1 {
            return None;
        }
        let id = *self.selection.iter().next()?;
        let it = self.board.items().iter().find(|i| i.id == id)?;
        let m = self.media.get(it.media)?;
        (m.video.is_none() && m.ext == "gif" && m.texture.is_some()).then_some((id, it.media))
    }

    /// This clip is being exported.
    pub fn is_exporting(&self, mid: MediaId) -> bool {
        self.exporting.as_ref().is_some_and(|(m, _)| *m == mid)
    }

    fn pump_export(&mut self) {
        let Some(result) = self.exporting.as_ref().and_then(|(_, rx)| match rx.try_recv() {
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            r => Some(r.unwrap_or_else(|_| Err("it stopped unexpectedly".into()))),
        }) else {
            return;
        };
        self.exporting = None;
        match result {
            Ok(file) => {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.set_status(format!("Exported {name}"));
                if !ffmpeg::test_copy() {
                    crate::install::show_in_folder(&file);
                }
            }
            Err(e) => self.set_status(format!("Couldn't export: {e}")),
        }
    }

    fn remake(&mut self, mid: MediaId, seq: Sequence, fps: u32, retime: Option<(PathBuf, u32)>) {
        if self.timed_out().is_some() {
            return self.set_status("Not while you're in timeout");
        }
        // (One at a time: a second click while it's still on its way does nothing.)
        let loading = self.seq_swaps.iter().any(|s| s.old == mid);
        if !loading && !self.sequences.refreshing(mid) {
            self.sequences.add(Order { owner: self.media.owner, goal: Goal::Refresh(mid), seq, fps, retime });
            self.window.request_redraw();
        }
    }

    pub(super) fn pump_sequences(&mut self) {
        self.pump_export();
        if self.timed_out().is_some() {
            return; // (a finished clip waits until it's over)
        }
        let Some((order, result)) = self.sequences.poll() else { return };
        let clip = match result {
            Ok(c) => c,
            Err(e) => return self.set_status(format!("{}: {e}", order.seq.label())),
        };
        let (path, frames) = (clip.path.clone(), clip.seq.length());
        let label = clip.seq.label();
        let holes = match clip.seq.missing() {
            0 => String::new(),
            n => format!(", {n} missing"),
        };
        let showing = order.owner == self.media.owner;
        let msg = match order.goal {
            Goal::New { at, side, beside } => {
                self.seq_links.add(&clip.hash, clip.seq.clone(), order.fps);
                let added = self.in_tab(order.owner, |app| app.place_clip(clip, at, side, beside, showing));
                added.map(|()| format!("Added {label} ({frames} frames{holes})"))
            }
            Goal::Refresh(old) if self.media.get(old).is_some_and(|m| m.hash == Some(clip.hash)) => {
                let _ = std::fs::remove_file(&path);
                return self.set_status(format!("Nothing changed in {label}"));
            }
            Goal::Refresh(old) => {
                self.seq_links.add(&clip.hash, clip.seq.clone(), order.fps);
                let there = self.in_tab(order.owner, |app| {
                    let there = app.board.items().iter().any(|it| it.media == old);
                    there.then(|| app.load_clip(clip))
                });
                there.flatten().map(|new| {
                    self.seq_swaps.push(Swap { owner: order.owner, old, new });
                    match order.retime {
                        Some(_) => format!("{label} plays at {} fps now", order.fps),
                        None => format!("Refreshed {label} ({frames} frames{holes})"),
                    }
                })
            }
        };
        match msg {
            Some(m) => self.set_status(m),
            None => drop(std::fs::remove_file(&path)), // its board was closed, or the clip deleted
        }
    }

    fn load_clip(&mut self, clip: Clip) -> MediaId {
        let mid = self.media.create(clip.name, MediaKind::Video, Origin::File(clip.path.clone()), "mp4".into());
        if let Some(m) = self.media.map.get_mut(&mid) {
            m.hash = Some(clip.hash);
        }
        self.video_jobs.prepare(mid, VideoSource::File(clip.path));
        mid
    }

    fn place_clip(&mut self, clip: Clip, at: DVec2, side: f64, beside: bool, showing: bool) {
        let size = DVec2::new(clip.size.0 as f64, clip.size.1 as f64);
        let size = size * (side / size.max_element()).min(1.0);
        let mut pos = at - size * 0.5;
        if beside {
            pos += free_spot(&mut self.board, pos, pos + size, 24.0 / self.camera.zoom);
        }
        self.board.checkpoint();
        let mid = self.load_clip(clip);
        let id = self.board.new_item(mid, pos, size);
        if showing {
            self.fade_queue.push((id, Instant::now()));
        }
        self.window.request_redraw();
    }

    /// A clip is ready to show (`ok`) or can't be loaded: if it's a refreshed one, it takes the
    /// old one's place, going on at the same frame.
    pub(super) fn swap_refreshed(&mut self, new: MediaId, ok: bool) {
        let Some(i) = self.seq_swaps.iter().position(|s| s.new == new) else { return };
        let s = self.seq_swaps.remove(i);
        if !ok {
            return;
        }
        self.in_tab(s.owner, |app| {
            let ids: Vec<ItemId> = app.board.items().iter().filter(|it| it.media == s.old).map(|it| it.id).collect();
            if ids.is_empty() {
                return;
            }
            let shape = |app: &App, m: MediaId| app.media.get(m)?.video.as_ref()?.info.map(|i| i.height as f64 / i.width.max(1) as f64);
            let aspect = shape(app, new).filter(|a| shape(app, s.old).is_none_or(|b| (a - b).abs() > b * 0.01));
            let now = Instant::now();
            // The new one takes over the picture and what's playing, until its own is ready.
            // (The old one gets the new one's first picture, for undo.)
            let mut picture = app.media.map.get_mut(&s.old).and_then(|m| m.texture.take());
            if let Some(m) = app.media.map.get_mut(&new).filter(|_| picture.is_some()) {
                std::mem::swap(&mut m.texture, &mut picture);
            }
            if let Some(m) = app.media.map.get_mut(&s.old) {
                m.texture = picture;
            }
            if let Some(v) = app.video_mut(s.old) {
                let (paused, at, speed, always) = (v.paused, v.media_time(now) * v.fps(), v.speed, v.always_play);
                let (playing, tier, since) = (v.session.take(), v.tier, v.tier_since);
                v.want_seek = paused;
                v.stop();
                if let Some(v) = app.video_mut(new) {
                    (v.session, v.tier, v.tier_since) = (playing, tier, since);
                    v.restart();
                    let t = (at / v.fps()).min(v.duration());
                    v.speed = speed;
                    v.always_play = always;
                    v.epoch = now - Duration::from_secs_f64(t / speed);
                    if paused {
                        v.seek_to(t, now);
                    }
                }
            }
            app.board.checkpoint();
            // (Not `for_media_mut`: that changes what undo goes back to as well.)
            for id in ids {
                let Some(it) = app.board.get_mut(id) else { continue };
                it.media = new;
                if let Some(a) = aspect {
                    fit_aspect(it, a);
                }
            }
            app.window.request_redraw();
        });
    }
}

/// Where to get a GIF's file for "Export" (run on the export thread: it may copy it out of the
/// board file first). None: not saved anywhere yet.
fn gif_file(m: &crate::media::Media) -> Option<Box<dyn FnOnce() -> Result<PathBuf, String> + Send>> {
    let hex = |h: &[u8; 32]| h.iter().map(|b| format!("{b:02x}")).collect::<String>();
    match &m.origin {
        Origin::File(p) => {
            let p = p.clone();
            Some(Box::new(move || Ok(p)))
        }
        Origin::Elmb { path, offset, len } => {
            let (path, offset, len, hash_hex) = (path.clone(), *offset, *len, hex(m.hash.as_ref()?));
            Some(Box::new(move || video::extract_range(&path, offset, len, &hash_hex, "gif", "media")))
        }
        Origin::Memory(bytes) => {
            let bytes = bytes.clone();
            Some(Box::new(move || {
                let dir = ffmpeg::cache_dir().join("media");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let file = dir.join(format!("{}.gif", hex(blake3::hash(&bytes).as_bytes())));
                if !file.is_file() {
                    std::fs::write(&file, &bytes[..]).map_err(|e| e.to_string())?;
                }
                Ok(file)
            }))
        }
        Origin::Pending => None,
    }
}
