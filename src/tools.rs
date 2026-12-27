//! Mouse and keyboard interaction: pan, zoom, select, move, scale, shortcuts.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use glam::DVec2;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::app::App;
use crate::board::{Item, ItemId, MediaId};
use crate::draw::Pen;
use crate::frames::with_contents;
use crate::hotkeys::{self, Action, Combo};
use crate::shape_edit::{ArrowEnd, ShapeEdit, Turning};
use crate::snap::{self, Guide, SnapDrag};

/// Handle size in logical pixels (multiplied by the display scale factor).
pub const HANDLE_SIZE: f64 = 10.0;

pub enum Drag {
    None,
    Pan { last: DVec2 },
    /// `ids`: what moves (also what lies on selected frames), once it started.
    Move { last_world: DVec2, started: bool, press_screen: DVec2, ids: HashSet<ItemId> },
    Scale { anchor: DVec2, corner: DVec2, start: Vec<(ItemId, DVec2, DVec2)>, crop: Option<CropDrag> },
    Marquee { start: DVec2, current: DVec2, base: HashSet<ItemId> },
    /// The pen is down: the line so far (world units) and its width.
    Draw { points: Vec<DVec2>, width: f64 },
    /// The eraser is down: where it was last, and whether it took something away yet.
    Erase { last: DVec2, erased: bool },
    /// The comment tool's box (screen pixels, see `comments`).
    Comment { start: DVec2, current: DVec2 },
    /// Drawings are being turned, or an arrow's end dragged (see `shape_edit`).
    Turn(Turning),
    ArrowEnd(ArrowEnd),
}

/// A side or corner of a photo is being dragged: with Ctrl that crops it.
pub struct CropDrag {
    /// The photo as it was.
    start: Item,
    /// Which sides move (see `Item::crop_to`).
    pub side: (i8, i8),
    /// From the side's line to where it was grabbed.
    off: DVec2,
    /// It's being cropped right now (without Ctrl it scales).
    on: bool,
}

/// Two left presses this close in time and space count as a double-click
/// (Windows defaults: 500 ms, a few pixels).
pub const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(500);
pub const DOUBLE_CLICK_DIST: f64 = 6.0; // logical px

pub struct ToolState {
    pub drag: Drag,
    /// Clicked an already-selected item: on release without dragging, select only it.
    pub click_item: Option<ItemId>,
    /// Time, screen position and hit item of the last left press (for double-click).
    last_press: Option<(Instant, DVec2, Option<ItemId>)>,
    /// Second press of a double-click on a note: open its editor when the button is
    /// released. Opening on the press made the release count as a click outside the new
    /// editor, so egui took focus away and the editor closed right away.
    edit_on_release: Option<ItemId>,
    /// The next click puts a storyboard frame there.
    pub frame: bool,
    /// The next click starts a text note there, once the button is up again (see `edit_on_release`).
    pub note: bool,
    note_on_release: bool,
    /// The pen or the eraser instead of the normal mouse (see `draw`).
    pub pen: Option<Pen>,
    /// The next drag marks an area to comment on (`comments`).
    pub comment: bool,
    /// The drag going on snaps (`snap.rs`), and the guide lines it shows now.
    pub snap: Option<SnapDrag>,
    pub guides: Vec<Guide>,
    /// The arrow being edited (`shape_edit`).
    pub shape: ShapeEdit,
}

impl ToolState {
    pub fn new() -> Self {
        Self { drag: Drag::None, click_item: None, last_press: None, edit_on_release: None, frame: false, note: false, note_on_release: false, pen: None, comment: false, snap: None, guides: Vec::new(), shape: ShapeEdit::default() }
    }
}

/// The side or corner of a box (-1 = left / top, 1 = right / bottom) at a point. On a small box
/// the sides reach less far in, so there's room left to grab it.
fn box_handle(min: DVec2, max: DVec2, p: DVec2, scale: f64) -> Option<(i8, i8)> {
    let near = |p: f64, lo: f64, hi: f64, r: f64, inner: f64| match (lo - p, p - hi) {
        (l, h) if (-inner..=r).contains(&l) && l >= h => -1,
        (_, h) if (-inner..=r).contains(&h) => 1,
        _ => 0,
    };
    let r = HANDLE_SIZE * scale * 0.75;
    let corner = (near(p.x, min.x, max.x, r, r), near(p.y, min.y, max.y, r, r));
    if corner.0 != 0 && corner.1 != 0 {
        return Some(corner);
    }
    let r = HANDLE_SIZE * scale * 0.5;
    let inner = ((max - min) / 8.0).min(DVec2::splat(r));
    let side = (near(p.x, min.x, max.x, r, inner.x), near(p.y, min.y, max.y, r, inner.y));
    let along = |p: f64, lo: f64, hi: f64| (lo..=hi).contains(&p);
    match side {
        (x, 0) if x != 0 && along(p.y, min.y, max.y) => Some((x, 0)),
        (0, y) if y != 0 && along(p.x, min.x, max.x) => Some((0, y)),
        _ => None,
    }
}

impl App {
    pub(crate) fn cmd(&self) -> bool {
        if cfg!(target_os = "macos") { self.mods.super_key() } else { self.mods.control_key() }
    }

    /// Selection bounding box corners in screen space: TL, TR, BR, BL.
    pub fn selection_corners_screen(&self) -> Option<[DVec2; 4]> {
        Some(self.selection_box()?.corners().map(|p| self.camera.world_to_screen(p)))
    }

    /// The side or corner of the selection box at a screen point: dragging it scales.
    pub fn handle_at(&self, screen: DVec2) -> Option<(i8, i8)> {
        if self.editing_arrow().is_some() {
            return None; // (it has handles of its own)
        }
        let (b, zoom) = (self.selection_box()?, self.camera.zoom);
        let q = b.local(self.camera.screen_to_world(screen)) * zoom;
        box_handle(-b.half * zoom, b.half * zoom, q, self.egui_ctx.pixels_per_point() as f64)
    }

    /// The selected photo, if it's only one (clips and notes can't be cropped).
    fn selected_photo(&self) -> Option<&Item> {
        let id = *self.selection.iter().next().filter(|_| self.selection.len() == 1)?;
        let it = self.board.items().iter().find(|it| it.id == id)?;
        let m = self.media.get(it.media)?;
        (m.kind == crate::media::MediaKind::Image && m.texture.is_some()).then_some(it)
    }

    /// With Ctrl: which side or corner of the selected photo is at a screen point.
    pub fn crop_side_at(&self, screen: DVec2) -> Option<(i8, i8)> {
        if !self.cmd() {
            return None;
        }
        let it = self.selected_photo()?;
        let (a, b) = (self.camera.world_to_screen(it.pos), self.camera.world_to_screen(it.max()));
        let r = HANDLE_SIZE * self.egui_ctx.pixels_per_point() as f64 * 0.75;
        if screen.cmplt(a - r).any() || screen.cmpgt(b + r).any() {
            return None;
        }
        // (On a tiny photo both sides may be near: the nearer one.)
        let near = |p: f64, lo: f64, hi: f64| match ((p - lo).abs(), (p - hi).abs()) {
            (l, h) if l.min(h) > r => 0,
            (l, h) => if l < h { -1 } else { 1 },
        };
        Some((near(screen.x, a.x, b.x), near(screen.y, a.y, b.y))).filter(|s| *s != (0, 0))
    }

    /// With Ctrl: the link in a note at a screen point.
    pub fn link_at(&self, screen: DVec2) -> Option<String> {
        if !self.cmd() {
            return None;
        }
        let p = self.camera.screen_to_world(screen);
        let it = self.board.items().iter().rev().find(|it| p.cmpge(it.pos).all() && p.cmple(it.max()).all())?;
        // A slide of a PDF (`pdf`): its links, where they are on the whole page.
        if let Some(links) = &it.links {
            let (at, size) = it.whole();
            return crate::pdf::link_at(links, (p - at) / size.max(DVec2::splat(1e-9))).map(|l| l.url.clone());
        }
        let note = it.note.as_ref()?;
        note.link_at((p - it.pos) / it.size * note.natural_size())
    }

    /// The clip under a point of the window (the top one).
    pub fn clip_at(&self, screen: DVec2) -> Option<MediaId> {
        let p = self.camera.screen_to_world(screen);
        let it = self.board.items().iter().rev().find(|it| p.cmpge(it.pos).all() && p.cmple(it.max()).all())?;
        self.media.get(it.media).and_then(|m| m.video.as_ref()).map(|_| it.media)
    }

    /// The photo that's being cropped right now.
    pub fn cropping(&self) -> Option<ItemId> {
        match &self.tool.drag {
            Drag::Scale { crop: Some(c), .. } if c.on => Some(c.start.id),
            _ => None,
        }
    }

    pub fn on_mouse_button(&mut self, button: MouseButton, state: ElementState) {
        self.window.request_redraw();
        if state == ElementState::Pressed {
            self.stop_following();
        }
        match (button, state) {
            (MouseButton::Middle | MouseButton::Right, ElementState::Pressed) => {
                self.motion.stop_glide();
                self.tool.drag = Drag::Pan { last: self.cursor };
                self.right_press = (button == MouseButton::Right).then_some(self.cursor);
            }
            // A right click (not a drag) on a clip: its menu.
            (MouseButton::Right, ElementState::Released)
                if self.right_press.take().is_some_and(|p| (p - self.cursor).length() < 5.0) && self.clip_at(self.cursor).is_some() =>
            {
                self.tool.drag = Drag::None;
                let mid = self.clip_at(self.cursor).expect("a clip");
                let selected: Vec<MediaId> = self
                    .board
                    .items()
                    .iter()
                    .filter(|it| self.selection.contains(&it.id) && self.media.get(it.media).is_some_and(|m| m.video.is_some()))
                    .map(|it| it.media)
                    .collect();
                let mut clips: Vec<MediaId> = if selected.contains(&mid) { selected } else { vec![mid] };
                clips.sort();
                clips.dedup();
                let ppp = self.egui_ctx.pixels_per_point() as f64;
                let at = self.cursor / ppp;
                self.clip_menu = Some((egui::pos2(at.x as f32, at.y as f32), clips));
            }
            // In timeout: looking only (right / middle still move the view).
            (MouseButton::Left, ElementState::Pressed) if self.timed_out().is_some() => {}
            (MouseButton::Left, ElementState::Pressed) => self.on_left_press(),
            (MouseButton::Left, ElementState::Released) if matches!(self.tool.drag, Drag::Draw { .. }) => self.finish_stroke(),
            (MouseButton::Left, ElementState::Released) if let Drag::Comment { start, current } = self.tool.drag => {
                self.tool.drag = Drag::None;
                let (a, b) = (self.camera.screen_to_world(start), self.camera.screen_to_world(current));
                self.start_comment(a, b);
            }
            (_, ElementState::Released) => {
                if matches!(self.tool.drag, Drag::Pan { .. }) {
                    self.motion.release_pan(); // keeps gliding a little if it was thrown
                }
                let not_dragged = matches!(self.tool.drag, Drag::Move { started: false, .. });
                if not_dragged && let Some(id) = self.tool.click_item.take() {
                    self.selection.clear();
                    self.selection.insert(id);
                }
                self.tool.drag = Drag::None;
                self.tool.click_item = None;
                self.tool.snap = None;
                self.tool.guides.clear();
                if button == MouseButton::Left && std::mem::take(&mut self.tool.note_on_release) {
                    self.tool.note = false;
                    self.start_new_note(self.camera.screen_to_world(self.cursor));
                    return;
                }
                // Double-clicked a note (and didn't drag it): edit it now that the button is up.
                if let Some(id) = self.tool.edit_on_release.take()
                    && button == MouseButton::Left
                    && not_dragged
                {
                    self.start_edit(id);
                }
            }
            _ => {}
        }
    }

    fn on_left_press(&mut self) {
        self.motion.stop_glide();
        if self.comment_card_at(self.cursor).is_some() {
            return; // (a comment's card: egui has the click)
        }
        if self.space_down {
            self.tool.drag = Drag::Pan { last: self.cursor };
            return;
        }

        if self.tool.frame {
            self.tool.last_press = None;
            self.place_frame();
            return;
        }

        if self.tool.note {
            self.tool.last_press = None;
            self.tool.note_on_release = true;
            return;
        }

        if let Some(pen) = self.tool.pen {
            self.tool.last_press = None;
            if self.arrow_tool() && self.arrow_press() {
                return;
            }
            self.pen_press(pen);
            return;
        }

        if self.tool.comment {
            self.tool.last_press = None;
            self.tool.drag = Drag::Comment { start: self.cursor, current: self.cursor };
            return;
        }

        if let Some(link) = self.link_at(self.cursor) {
            self.tool.last_press = None;
            self.open_link(&link);
            return;
        }

        // The handle that turns drawings, an arrow's ends, or a double-click on an arrow.
        if self.shape_press() {
            self.tool.last_press = None;
            return;
        }

        // With Ctrl the sides and corners of a photo crop it.
        let side = self.crop_side_at(self.cursor);
        if side.is_some() && self.online.as_ref().is_some_and(|on| !on.can_crop()) {
            self.set_status("The board server needs the newest version for cropping");
            return;
        }
        if let Some(side @ (0, _) | side @ (_, 0)) = side
            && let Some(start) = self.selected_photo().cloned()
        {
            self.board.checkpoint();
            self.tool.snap = snap::begin(self.prefs.snap, &mut self.board, self.camera.visible_world(), &HashSet::from([start.id]));
            let crop = Some(self.crop_drag(&start, side, true));
            self.tool.drag = Drag::Scale { anchor: start.pos, corner: start.max(), start: Vec::new(), crop };
            return;
        }

        // Scale handles take priority over items.
        if let Some(side) = self.handle_at(self.cursor)
            && let Some(b) = self.selection_box() {
                // What's opposite stays in place (of a side: its middle).
                let half = b.half * DVec2::new(side.0 as f64, side.1 as f64);
                let anchor = b.world(-half);
                let diag = b.world(half) - anchor;
                // (From where it was grabbed, so it doesn't jump.)
                let grab = (self.camera.screen_to_world(self.cursor) - anchor).dot(diag) / diag.length_squared().max(1e-9);
                let corner = anchor + diag * grab.max(0.5);
                self.board.checkpoint();
                let ids = with_contents(self.board.items(), &self.selection);
                let start = self
                    .board
                    .items()
                    .iter()
                    .filter(|it| ids.contains(&it.id))
                    .map(|it| (it.id, it.pos, it.size))
                    .collect();
                // (A turned box has no upright sides that could snap.)
                let snaps = self.prefs.snap && b.angle == 0.0;
                self.tool.snap = snap::begin(snaps, &mut self.board, self.camera.visible_world(), &ids);
                // (Ctrl can also be pressed, or let go, while dragging.)
                let can = self.online.as_ref().is_none_or(|on| on.can_crop());
                let photo = self.selected_photo().filter(|_| can).cloned();
                let crop = photo.map(|it| self.crop_drag(&it, side, self.cmd()));
                self.tool.drag = Drag::Scale { anchor, corner, start, crop };
                return;
            }

        let world = self.camera.screen_to_world(self.cursor);
        let shift = self.mods.shift_key();
        let mut hit = self.board.hit_test(world, 4.0 * self.window.scale_factor() / self.camera.zoom);
        // Ctrl+drag on a frame: a box that picks frames first (`frames::box_pick`).
        if self.cmd() && hit.is_some_and(|id| self.board.get(id).is_some_and(|it| it.is_frame())) {
            hit = None;
        }
        // A frame's name picks the frame (as in Figma), also over what's above it.
        if let Some(id) = self.frame_name_at(self.cursor) {
            hit = Some(id);
        }

        // A thin line is hard to hit: when lines are selected, their whole box drags them.
        if hit.is_none() && !shift && !self.cmd() && self.board.items().iter().any(|it| it.stroke.is_some() && self.selection.contains(&it.id))
            && self.selection_box().is_some_and(|b| b.contains(world))
        {
            self.tool.last_press = None;
            self.tool.drag = Drag::Move { last_world: world, started: false, press_screen: self.cursor, ids: HashSet::new() };
            return;
        }

        // Double-click on a note = edit it (opened on release, see `edit_on_release`).
        // Double-clicking empty board does nothing: T is the only way to make a note.
        let now = Instant::now();
        let max_dist = DOUBLE_CLICK_DIST * self.window.scale_factor();
        let is_double = self.tool.last_press.is_some_and(|(t, p, prev_hit)| {
            now.duration_since(t) <= DOUBLE_CLICK_TIME && (self.cursor - p).length() <= max_dist && prev_hit == hit
        });
        self.tool.edit_on_release = None;
        if is_double {
            self.tool.last_press = None; // a third click starts a new pair
            if !shift && let Some(id) = hit.filter(|id| self.board.get(*id).is_some_and(|it| it.is_note())) {
                self.tool.edit_on_release = Some(id);
            }
        } else {
            self.tool.last_press = Some((now, self.cursor, hit));
        }

        if let Some(id) = hit {
            if shift {
                if !self.selection.remove(&id) {
                    self.selection.insert(id);
                }
                if !self.selection.contains(&id) {
                    return; // shift-click deselected it; don't start a drag
                }
            } else if self.selection.contains(&id) {
                self.tool.click_item = Some(id);
            } else {
                self.selection.clear();
                self.selection.insert(id);
            }
            self.tool.drag = Drag::Move { last_world: world, started: false, press_screen: self.cursor, ids: HashSet::new() };
        } else {
            let base = if shift { self.selection.clone() } else { HashSet::new() };
            if !shift {
                self.selection.clear();
            }
            self.tool.drag = Drag::Marquee { start: self.cursor, current: self.cursor, base };
        }
    }

    fn crop_drag(&self, it: &Item, side: (i8, i8), on: bool) -> CropDrag {
        let at = |s: i8, lo: f64, hi: f64| if s < 0 { lo } else { hi };
        let line = DVec2::new(at(side.0, it.pos.x, it.max().x), at(side.1, it.pos.y, it.max().y));
        CropDrag { start: it.clone(), side, off: self.camera.screen_to_world(self.cursor) - line, on }
    }

    pub fn on_cursor_moved(&mut self, p: DVec2) {
        self.cursor = p;
        self.cursor_in_window = true;
        self.window.request_redraw();
        let cmd = self.cmd();
        let tol = self.snap_tol();
        if matches!(self.tool.drag, Drag::Draw { .. } | Drag::Erase { .. }) {
            self.pen_moved(p);
            return;
        }
        if matches!(self.tool.drag, Drag::Turn(_) | Drag::ArrowEnd(_)) {
            self.shape_moved(p);
            return;
        }

        match &mut self.tool.drag {
            Drag::None | Drag::Draw { .. } | Drag::Erase { .. } | Drag::Turn(_) | Drag::ArrowEnd(_) => {}
            Drag::Pan { last } => {
                let d = p - *last;
                *last = p;
                self.camera.pan_screen(d);
                self.motion.track_pan(d);
            }
            Drag::Move { last_world, started, press_screen, ids } => {
                if !*started {
                    if (p - *press_screen).length() < 3.0 {
                        return;
                    }
                    *started = true;
                    self.tool.click_item = None;
                    self.board.checkpoint();
                    *ids = with_contents(self.board.items(), &self.selection);
                    self.board.bring_to_front(ids); // what's moved is on top
                    self.tool.snap = snap::begin(self.prefs.snap, &mut self.board, self.camera.visible_world(), ids);
                }
                let w = self.camera.screen_to_world(p);
                let mut d = w - *last_world;
                *last_world = w;
                if let Some(sn) = &mut self.tool.snap {
                    // Where the mouse would put it, pulled onto an edge nearby.
                    sn.raw += d;
                    let (fix, guides) = sn.targets.snap_move(sn.start.0 + sn.raw, sn.start.1 + sn.raw, tol);
                    d = sn.raw + fix - sn.done;
                    sn.done = sn.raw + fix;
                    self.tool.guides = guides;
                }
                for id in ids.iter() {
                    if let Some(it) = self.board.get_mut(*id) {
                        it.pos += d;
                    }
                }
            }
            Drag::Scale { anchor, corner, start, crop } => {
                let w = self.camera.screen_to_world(p);
                if let Some(c) = crop {
                    let was = std::mem::replace(&mut c.on, cmd || start.is_empty());
                    if (was || c.on)
                        && let Some(it) = self.board.get_mut(c.start.id)
                    {
                        let mut new = c.start.clone();
                        self.tool.guides.clear();
                        if c.on {
                            let at = match &self.tool.snap {
                                Some(sn) => sn.targets.snap_point(w - c.off, c.side, tol),
                                None => w - c.off,
                            };
                            new.crop_to(c.side, at);
                            if let Some(sn) = &self.tool.snap {
                                self.tool.guides = sn.targets.scale_guides(new.pos, new.max(), c.side);
                            }
                        }
                        (it.pos, it.size, it.crop) = (new.pos, new.size, new.crop);
                    }
                    if c.on {
                        return;
                    }
                }
                let diag = *corner - *anchor;
                let mut s = ((w - *anchor).dot(diag) / diag.length_squared().max(1e-9)).max(0.01);
                if let Some(sn) = &self.tool.snap {
                    s = sn.targets.snap_scale(*anchor, diag, s, tol);
                    let side = |d: f64| if d.abs() < 1e-9 { 0 } else { d.signum() as i8 };
                    let (a, b) = (*anchor + (sn.start.0 - *anchor) * s, *anchor + (sn.start.1 - *anchor) * s);
                    self.tool.guides = sn.targets.scale_guides(a, b, (side(diag.x), side(diag.y)));
                }
                for (id, pos, size) in start.iter() {
                    if let Some(it) = self.board.get_mut(*id) {
                        it.pos = *anchor + (*pos - *anchor) * s;
                        it.size = *size * s;
                    }
                }
            }
            Drag::Comment { current, .. } => *current = p,
            Drag::Marquee { start, current, base } => {
                *current = p;
                let a = self.camera.screen_to_world(*start);
                let b = self.camera.screen_to_world(p);
                let (a, b) = (a.min(b), a.max(b));
                let hits: HashSet<ItemId> = self.board.query_rect(a, b).into_iter().collect();
                let touched: Vec<&Item> = self.board.items().iter().filter(|it| hits.contains(&it.id)).collect();
                // Ctrl (pressed or let go during the drag): frames first.
                let picked = crate::frames::box_pick(&touched, a, b, cmd);
                self.selection = base.clone();
                self.selection.extend(picked);
            }
        }
    }

    /// The lowest zoom by hand: 10 %, or as far as it takes to see the whole board at
    /// half the window's size when the board is that big.
    pub fn refresh_zoom_floor(&mut self) {
        use crate::camera::{FLOOR_ZOOM, MIN_ZOOM};
        let need = self.board.bounds(None).map_or(FLOOR_ZOOM, |(min, max)| {
            let size = (max - min).max(DVec2::splat(1.0));
            0.5 * (self.camera.viewport.x / size.x).min(self.camera.viewport.y / size.y)
        });
        self.camera.floor = need.min(FLOOR_ZOOM).max(MIN_ZOOM);
    }

    pub fn on_wheel(&mut self, delta: MouseScrollDelta) {
        self.refresh_zoom_floor();
        match delta {
            // Mouse wheel: zoom to cursor.
            // Mouse wheel: zoom to cursor, eased (the view glides to the new zoom).
            // Ctrl + wheel with the pen or eraser: its size.
            MouseScrollDelta::LineDelta(_, y) if self.tool.pen.is_some() && self.cmd() => self.pen_wheel(y),
            MouseScrollDelta::LineDelta(_, y) if self.cmd() && self.editing_arrow().is_some() => self.arrow_wheel(y),
            // (While an arrow is drawn, the wheel alone is enough: its thickness.)
            MouseScrollDelta::LineDelta(_, y) if self.tool.pen == Some(Pen::Arrow) && matches!(self.tool.drag, Drag::Draw { .. }) => self.pen_wheel(y),
            MouseScrollDelta::LineDelta(_, y) => {
                let from = self.motion.zoom_target.map_or(self.camera.zoom, |(z, _)| z);
                let lo = self.camera.floor.min(self.camera.zoom);
                let to = (from * 1.2f64.powf(y as f64)).clamp(lo, crate::camera::MAX_ZOOM);
                self.motion.zoom_to(to, self.cursor);
            }
            // Trackpad: two-finger scroll pans, Ctrl/Cmd + scroll zooms.
            MouseScrollDelta::PixelDelta(p) => {
                if self.cmd() {
                    self.camera.zoom_at(self.cursor, (p.y * 0.01).exp());
                } else {
                    self.camera.pan_screen(DVec2::new(p.x, p.y));
                }
            }
        }
        self.window.request_redraw();
    }

    pub fn on_pinch(&mut self, delta: f64) {
        self.refresh_zoom_floor();
        self.camera.zoom_at(self.cursor, 1.0 + delta);
        self.window.request_redraw();
    }

    pub fn on_key(&mut self, event: &KeyEvent) {
        let PhysicalKey::Code(code) = event.physical_key else { return };
        self.key(code, event.state == ElementState::Pressed, event.repeat);
    }

    /// The pressed key with what's held now, as a shortcut (`hotkeys`).
    pub(crate) fn combo(&self, code: KeyCode) -> Combo {
        Combo::new(code, self.cmd(), self.mods.shift_key(), self.mods.alt_key())
    }

    /// Its action in Preferences > Hotkeys (not Pan: that one is held, `Hotkeys::is_pan_key`).
    pub(crate) fn key_action(&self, code: KeyCode) -> Option<Action> {
        self.prefs.hotkeys.action_for(self.combo(code))
    }

    pub(crate) fn key(&mut self, code: KeyCode, pressed: bool, repeat: bool) {
        if self.prefs.hotkeys.is_pan_key(code) {
            self.space_down = pressed;
            self.window.request_redraw();
            return;
        }
        if !pressed {
            return;
        }
        if code == KeyCode::Escape {
            if !repeat {
                self.escape();
            }
        } else if let Some(a) = self.key_action(code)
            && (!repeat || hotkeys::repeats(a))
        {
            self.run_action(a);
        }
        self.window.request_redraw();
    }

    fn run_action(&mut self, a: Action) {
        use Action as A;
        match a {
            A::Delete => self.delete_selection(),
            A::Undo => self.undo(),
            A::Redo => self.redo(),
            A::SelectAll => self.selection = self.board.items().iter().filter(|it| !it.is_comment()).map(|it| it.id).collect(),
            A::Duplicate => self.duplicate_selection(),
            A::Paste => self.paste(),
            A::CopyItems => self.copy_items(true),
            A::Copy => self.copy_selection(),
            A::Open => self.open_dialog(),
            A::SaveCopy => self.save_as(),
            A::Save => self.save(),
            A::NewBoard => self.new_board(),
            A::CloseTab => self.close_tab(self.active_tab),
            A::NextTab => self.cycle_tab(1),
            A::PrevTab => self.cycle_tab(-1),
            A::PlayAll => {
                let playing = self.any_video_playing();
                self.set_all_paused(playing);
            }
            A::Play => self.toggle_pause_selected(),
            // Edit the selected note, otherwise start a new note at the cursor.
            A::Note => {
                let selected_note = (self.selection.len() == 1)
                    .then(|| *self.selection.iter().next().expect("one selected"))
                    .filter(|id| self.board.get(*id).is_some_and(|it| it.is_note()));
                match selected_note {
                    Some(id) => self.start_edit(id),
                    None => {
                        let world = self.camera.screen_to_world(self.cursor);
                        self.start_new_note(world);
                    }
                }
            }
            A::Edit if self.selection.len() == 1 => {
                let id = *self.selection.iter().next().expect("one selected");
                if self.board.get(id).is_some_and(|it| it.is_note()) {
                    self.start_edit(id);
                } else {
                    self.edit_arrow(id); // (if it's one)
                }
            }
            A::Edit => {}
            A::PrevFrame | A::NextFrame | A::Back1s | A::Fwd1s => {
                if let Some((_, mid)) = self.selected_video() {
                    match a {
                        A::PrevFrame => self.video_step(mid, -1),
                        A::NextFrame => self.video_step(mid, 1),
                        A::Back1s => self.video_jump(mid, -1.0),
                        _ => self.video_jump(mid, 1.0),
                    }
                }
            }
            A::Start => {
                if let Some((_, mid)) = self.selected_video() {
                    self.video_seek(mid, 0.0, true);
                }
            }
            A::Help => self.show_help = !self.show_help,
            // What the app draws and why, what video costs (`stats.rs`).
            A::Stats => {
                self.stats.overlay = !self.stats.overlay;
                self.stats.shown = Default::default();
            }
            A::Fit => self.fit_view(),
            A::RealSize => {
                self.motion.stop();
                let center = self.camera.viewport * 0.5;
                self.camera.set_zoom_at(center, 1.0);
            }
            A::Front | A::Back if self.selection.is_empty() => {}
            A::Front => {
                self.board.checkpoint();
                self.board.bring_to_front(&self.selection);
            }
            A::Back => {
                self.board.checkpoint();
                self.board.send_to_back(&self.selection);
            }
            A::Rect => self.set_pen(Some(Pen::Rect)),
            A::Ellipse => self.set_pen(Some(Pen::Ellipse)),
            A::Arrow => self.set_pen(Some(Pen::Arrow)),
            A::Frame => self.set_frame_tool(true),
            A::Pen => self.set_pen(Some(Pen::Draw)),
            A::Eraser => self.set_pen(Some(Pen::Erase)),
            A::Comment => self.set_comment_tool(!self.tool.comment),
            A::Select => self.select_tool(),
            A::Pan => {}
        }
    }

    /// Esc (never changeable): the arrow being edited, a tool, following someone, the selection.
    fn escape(&mut self) {
        if self.editing_arrow().is_some() {
            self.tool.shape.arrow = None;
        } else if self.tool.note {
            self.select_tool();
        } else if self.tool.comment {
            self.set_comment_tool(false);
        } else if self.tool.frame {
            self.set_frame_tool(false);
        } else if self.tool.pen.is_some() {
            self.set_pen(None);
        } else if self.follow.is_some() {
            self.stop_following();
        } else {
            if self.selection.is_empty() && (self.grab.busy() || self.sequences.busy()) {
                self.cancel_grabs();
            }
            self.selection.clear()
        }
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.board.checkpoint();
        let ids = with_contents(self.board.items(), &self.selection);
        self.board.remove(&ids);
        self.selection.clear();
    }

    pub fn duplicate_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        self.board.checkpoint();
        let offset = self.duplicate_offset(&self.selection);
        let ids = with_contents(self.board.items(), &self.selection);
        let copies: Vec<_> = self.board.items().iter().filter(|it| ids.contains(&it.id)).cloned().collect();
        let was = std::mem::take(&mut self.selection);
        for mut item in copies {
            item.pos += offset;
            let old = item.id;
            let id = self.board.push_item(item);
            if was.contains(&old) {
                self.selection.insert(id);
            }
        }
        if self.board.items().iter().any(Item::is_frame) {
            self.board.bring_to_front(&HashSet::new()); // (frames go below the rest)
        }
    }

    fn undo(&mut self) {
        if self.board.undo() {
            self.prune_selection();
        }
    }

    fn redo(&mut self) {
        if self.board.redo() {
            self.prune_selection();
        }
    }

    fn prune_selection(&mut self) {
        let ids: Vec<ItemId> = self.selection.iter().copied().collect();
        for id in ids {
            if !self.board.contains_id(id) {
                self.selection.remove(&id);
            }
        }
    }
}

/// Smooth camera motion: wheel zoom eases to its target, and a thrown pan glides on.
pub struct Motion {
    /// (zoom to reach, screen point that stays put)
    pub zoom_target: Option<(f64, DVec2)>,
    /// Pan speed while dragging (screen px / s, smoothed) and when the last move was.
    pan_vel: DVec2,
    last_pan: Instant,
    /// Gliding after a release (screen px / s, slowing down).
    glide: Option<DVec2>,
    fly: Option<Fly>,
    last_tick: Instant,
    /// Off (preferences): the view is where it's going at once.
    pub smooth: bool,
}

/// The view on its way to another place (centre, zoom).
struct Fly {
    from: (DVec2, f64),
    to: (DVec2, f64),
    /// 0..1
    t: f64,
}

impl Fly {
    fn at(&self) -> (DVec2, f64) {
        let t = self.t.clamp(0.0, 1.0);
        let e = t * t * (3.0 - 2.0 * t); // starts and ends slowly
        let ((c0, z0), (c1, z1)) = (self.from, self.to);
        let z = (z0.ln() + (z1.ln() - z0.ln()) * e).exp();
        // Move along with the zoom, so it looks like zooming towards one point.
        let (s0, s1) = (1.0 / z0, 1.0 / z1);
        let k = if (z1 / z0).ln().abs() < 0.001 { e } else { (s0 - 1.0 / z) / (s0 - s1) };
        (c0 + (c1 - c0) * k, z)
    }
}

const FLY_SECS: f64 = 0.45;

/// How quickly wheel zoom catches up (seconds to get ~63 % of the way).
const ZOOM_EASE: f64 = 0.07;
/// How quickly a glide slows down (same idea).
const GLIDE_EASE: f64 = 0.16;
/// Slowest throw that glides (px / s), and when a glide stops.
const GLIDE_MIN: f64 = 250.0;
const GLIDE_STOP: f64 = 15.0;

impl Motion {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { zoom_target: None, pan_vel: DVec2::ZERO, last_pan: now, glide: None, fly: None, last_tick: now, smooth: true }
    }

    pub fn zoom_to(&mut self, zoom: f64, anchor: DVec2) {
        if !self.active() {
            self.last_tick = Instant::now(); // starting from rest: no big first step
        }
        self.fly = None;
        self.zoom_target = Some((zoom, anchor));
    }

    /// Go to another place on the board.
    pub fn fly_to(&mut self, camera: &crate::camera::Camera, center: DVec2, zoom: f64) {
        self.stop();
        self.last_tick = Instant::now();
        self.fly = Some(Fly { from: (camera.center, camera.zoom), to: (center, zoom), t: 0.0 });
    }

    /// On the way to another place (`fly_to`).
    pub fn flying(&self) -> bool {
        self.fly.is_some()
    }

    /// The place we're flying to has moved.
    pub fn fly_on_to(&mut self, center: DVec2, zoom: f64) {
        if let Some(f) = &mut self.fly {
            f.to = (center, zoom);
        }
    }

    pub fn stop(&mut self) {
        self.zoom_target = None;
        self.glide = None;
        self.fly = None;
    }

    pub fn stop_glide(&mut self) {
        self.glide = None;
        self.fly = None;
        self.pan_vel = DVec2::ZERO;
        self.last_pan = Instant::now();
    }

    pub fn track_pan(&mut self, d: DVec2) {
        let now = Instant::now();
        let dt = (now - self.last_pan).as_secs_f64().max(0.001);
        self.last_pan = now;
        let v = d / dt;
        // Smooth over the last few moves; a long pause means it's starting fresh.
        self.pan_vel = if dt > 0.1 { v } else { self.pan_vel * 0.6 + v * 0.4 };
    }

    pub fn release_pan(&mut self) {
        // Only if the mouse was still moving when let go.
        let recent = self.last_pan.elapsed().as_secs_f64() < 0.06;
        let v = self.pan_vel.clamp_length_max(6000.0);
        if !self.active() {
            self.last_tick = Instant::now();
        }
        self.glide = (self.smooth && recent && v.length() > GLIDE_MIN).then_some(v);
        self.pan_vel = DVec2::ZERO;
    }

    pub fn active(&self) -> bool {
        self.zoom_target.is_some() || self.glide.is_some() || self.fly.is_some()
    }

    /// Move the camera one step. Returns true while still moving.
    pub fn tick(&mut self, camera: &mut crate::camera::Camera) -> bool {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f64().min(0.05);
        self.last_tick = now;
        if let Some(f) = &mut self.fly {
            f.t += if self.smooth { dt / FLY_SECS } else { 1.0 };
            (camera.center, camera.zoom) = if f.t >= 1.0 { f.to } else { f.at() };
            if f.t >= 1.0 {
                self.fly = None;
            }
        }
        if let Some((target, anchor)) = self.zoom_target {
            let k = 1.0 - (-dt / ZOOM_EASE).exp();
            // Ease in log space so zooming in and out feel the same.
            let z = (camera.zoom.ln() + (target.ln() - camera.zoom.ln()) * k).exp();
            let before = camera.zoom;
            if !self.smooth || (target / z - 1.0).abs() < 0.002 {
                camera.set_zoom_at(anchor, target);
                self.zoom_target = None;
            } else {
                camera.set_zoom_at(anchor, z);
                // (A target past the limits: it stands still there. Done, or it would draw forever.)
                if (camera.zoom / before - 1.0).abs() < 1e-9 {
                    self.zoom_target = None;
                }
            }
        }
        if let Some(v) = self.glide {
            camera.pan_screen(v * dt);
            let v = v * (-dt / GLIDE_EASE).exp();
            self.glide = (v.length() > GLIDE_STOP).then_some(v);
        }
        self.active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera;

    #[test]
    fn eased_zoom_reaches_target_and_keeps_anchor() {
        let mut cam = Camera::new(DVec2::new(1000.0, 800.0));
        let anchor = DVec2::new(200.0, 300.0);
        let world = cam.screen_to_world(anchor);
        let mut m = Motion::new();
        m.zoom_to(4.0, anchor);
        for _ in 0..200 {
            m.last_tick -= Duration::from_millis(8); // pretend 8 ms passed
            if !m.tick(&mut cam) {
                break;
            }
        }
        assert!(!m.active());
        assert!((cam.zoom - 4.0).abs() < 1e-9);
        assert!((cam.screen_to_world(anchor) - world).length() < 1e-6);
    }

    #[test]
    fn flies_to_another_view() {
        let mut cam = Camera::new(DVec2::new(1000.0, 800.0));
        for (to, zoom) in [(DVec2::new(5000.0, -300.0), 0.2), (DVec2::new(-40.0, 10.0), 3.0), (DVec2::new(900.0, 10.0), 3.0)] {
            let mut m = Motion::new();
            m.fly_to(&cam, to, zoom);
            let mut left = (cam.center - to).length();
            let mut steps = 0;
            loop {
                m.last_tick -= Duration::from_millis(8);
                let more = m.tick(&mut cam);
                let d = (cam.center - to).length();
                assert!(d <= left + 1e-6, "never away from it");
                left = d;
                steps += 1;
                if !more {
                    break;
                }
            }
            assert!((20..=60).contains(&steps), "{steps}");
            assert_eq!((cam.center, cam.zoom), (to, zoom));
        }
    }

    #[test]
    fn reduced_motion_is_there_at_once() {
        let mut cam = Camera::new(DVec2::new(1000.0, 800.0));
        let mut m = Motion::new();
        m.smooth = false;
        m.zoom_to(4.0, DVec2::new(200.0, 300.0));
        assert!(!m.tick(&mut cam) && cam.zoom == 4.0);
        m.fly_to(&cam, DVec2::new(50.0, 60.0), 0.5);
        assert!(!m.tick(&mut cam) && (cam.center, cam.zoom) == (DVec2::new(50.0, 60.0), 0.5));
        m.track_pan(DVec2::new(90.0, 0.0));
        m.release_pan();
        assert!(!m.active());
    }

    #[test]
    fn glide_slows_down_and_stops() {
        let mut cam = Camera::new(DVec2::new(1000.0, 800.0));
        let mut m = Motion::new();
        m.glide = Some(DVec2::new(2000.0, 0.0));
        let mut steps = 0;
        while m.active() && steps < 1000 {
            m.last_tick -= Duration::from_millis(8);
            m.tick(&mut cam);
            steps += 1;
        }
        assert!(!m.active() && steps < 1000);
        assert!(cam.center.x < -200.0); // moved against the throw (view follows the drag)
    }

    #[test]
    fn sides_and_corners_of_the_box() {
        let at = |w: f64, h: f64, x: f64, y: f64| box_handle(DVec2::ZERO, DVec2::new(w, h), DVec2::new(x, y), 1.0);
        assert_eq!(at(400.0, 300.0, 3.0, -3.0), Some((-1, -1)));
        assert_eq!(at(400.0, 300.0, 405.0, 295.0), Some((1, 1)));
        assert_eq!(at(400.0, 300.0, 402.0, 150.0), Some((1, 0)));
        assert_eq!(at(400.0, 300.0, -4.0, 150.0), Some((-1, 0)));
        assert_eq!(at(400.0, 300.0, 200.0, 3.0), Some((0, -1)));
        assert_eq!(at(400.0, 300.0, 200.0, 304.0), Some((0, 1)));
        assert_eq!(at(400.0, 300.0, 200.0, 150.0), None);
        assert_eq!(at(400.0, 300.0, 410.0, 150.0), None);
        assert_eq!(at(400.0, 300.0, 200.0, -400.0), None);
        // Small on screen: its inside can still be grabbed to move it.
        assert_eq!(at(60.0, 24.0, 30.0, 12.0), None);
        assert_eq!(at(60.0, 24.0, 30.0, 5.0), None);
        assert_eq!(at(60.0, 24.0, 30.0, 26.0), Some((0, 1)));
    }
}
