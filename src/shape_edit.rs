//! Changing a drawing that's on the board: turning it (the round handle by its box), and an
//! arrow's ends and thickness (double-click it).
//!
//! Nothing new is stored: a turned line is its points turned, a turned filled shape keeps four
//! points instead of its outline (`draw::Turned`). So older apps and board servers keep them.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec2;

use crate::app::App;
use crate::board::{Item, ItemId};
use crate::draw::{self, Pen};
use crate::tools::{DOUBLE_CLICK_DIST, DOUBLE_CLICK_TIME, Drag};

/// The round handle: how far from the box, and how near the mouse has to be (points).
const HANDLE_OUT: f64 = 26.0;
const HANDLE_REACH: f64 = 12.0;
/// With Shift it turns in these steps (degrees).
const STEP_DEG: f64 = 15.0;
/// Scrolling on is one undo step.
const ONE_SCROLL: Duration = Duration::from_millis(800);

/// Drawings being turned.
pub struct Turning {
    /// What they turn around, and their box as it was (world).
    pub center: DVec2,
    pub bounds: (DVec2, DVec2),
    /// The direction the handle was grabbed in, and how far it has turned since (radians).
    from: f64,
    pub angle: f64,
    press: DVec2,
    started: bool,
    start: Vec<Item>,
}

/// An end of an arrow being dragged.
pub struct ArrowEnd {
    id: ItemId,
    /// The tip, or the other end.
    tip: bool,
    /// The end that stays.
    other: DVec2,
    /// From the end to where it was grabbed.
    off: DVec2,
    width: f64,
    press: DVec2,
    started: bool,
}

/// The arrow that's being edited.
#[derive(Clone, Copy)]
pub struct ArrowNow {
    pub id: ItemId,
    pub from: DVec2,
    pub tip: DVec2,
    /// World units.
    pub width: f64,
}

#[derive(Default)]
pub struct ShapeEdit {
    /// The arrow that was double-clicked.
    pub arrow: Option<ItemId>,
    /// The last press on an arrow (for the double-click).
    last: Option<(Instant, DVec2, ItemId)>,
    last_wheel: Option<Instant>,
}

impl ShapeEdit {
    /// A new line was drawn: the next press isn't the second one of a double-click.
    pub fn drew(&mut self) {
        self.last = None;
    }
}

fn angle_of(d: DVec2) -> f64 {
    d.y.atan2(d.x)
}

/// The same angle in -180..180 degrees (as radians), with Shift in steps.
fn tidy_angle(a: f64, steps: bool) -> f64 {
    use std::f64::consts::{PI, TAU};
    let a = (a + PI).rem_euclid(TAU) - PI;
    let step = STEP_DEG.to_radians();
    if steps { (a / step).round() * step } else { a }
}

/// Above the middle of the box; below it where there's no room. Always in the window.
fn handle_spot(min: DVec2, max: DVec2, view: DVec2, ppp: f64) -> DVec2 {
    let (out, edge) = (HANDLE_OUT * ppp, 16.0 * ppp);
    let fit = |v: f64, size: f64| v.clamp(edge, (size - edge).max(edge));
    let x = fit((min.x + max.x) * 0.5, view.x).clamp(min.x, max.x);
    let y = if min.y - out >= edge { min.y - out } else { max.y + out };
    DVec2::new(x, fit(y, view.y))
}

impl App {
    /// The arrow that's being edited, if it's still there and nothing else is going on.
    pub fn editing_arrow(&self) -> Option<ArrowNow> {
        let id = self.tool.shape.arrow?;
        let t = &self.tool;
        if t.pen.is_some() || t.frame || t.note || t.comment || self.selection.len() != 1 || !self.selection.contains(&id) {
            return None;
        }
        self.arrow(id)
    }

    fn arrow(&self, id: ItemId) -> Option<ArrowNow> {
        let it = self.board.items().iter().find(|it| it.id == id)?;
        let s = it.stroke.as_ref()?;
        let (from, tip) = s.arrow_ends(it.pos, it.size)?;
        Some(ArrowNow { id, from, tip, width: s.width(it.size) })
    }

    /// Where the handle that turns the selection is (screen pixels): only drawings turn.
    pub fn turn_handle(&self) -> Option<DVec2> {
        let t = &self.tool;
        let free = matches!(t.drag, Drag::None) && t.pen.is_none() && !t.frame && !t.note && !t.comment;
        if !free || self.selection.is_empty() || self.editing.is_some() || self.editing_arrow().is_some() {
            return None;
        }
        if !self.board.items().iter().filter(|it| self.selection.contains(&it.id)).all(|it| it.stroke.is_some()) {
            return None;
        }
        let [min, _, max, _] = self.selection_corners_screen()?;
        let view = self.camera.viewport;
        if max.cmplt(DVec2::ZERO).any() || min.cmpgt(view).any() {
            return None;
        }
        Some(handle_spot(min, max, view, self.egui_ctx.pixels_per_point() as f64))
    }

    pub fn on_turn_handle(&self, p: DVec2) -> bool {
        self.turn_handle().is_some_and(|h| self.near(p, h))
    }

    /// The end of the arrow being edited at a screen point (true = its tip).
    pub fn arrow_end_at(&self, p: DVec2) -> Option<bool> {
        let a = self.editing_arrow()?;
        let d = |w: DVec2| (p - self.camera.world_to_screen(w)).length();
        let (tip, at) = if d(a.tip) <= d(a.from) { (true, a.tip) } else { (false, a.from) };
        self.near(p, self.camera.world_to_screen(at)).then_some(tip)
    }

    fn near(&self, p: DVec2, at: DVec2) -> bool {
        (p - at).length() <= HANDLE_REACH * self.egui_ctx.pixels_per_point() as f64
    }

    /// The arrow under the mouse, or the only selected one when the mouse is in its box.
    fn arrow_at(&mut self, world: DVec2) -> Option<ItemId> {
        match self.board.hit_test(world, 4.0 * self.window.scale_factor() / self.camera.zoom) {
            Some(id) => self.arrow(id).map(|a| a.id),
            None => {
                let id = *self.selection.iter().next().filter(|_| self.selection.len() == 1)?;
                let it = self.board.get(id)?;
                let inside = world.cmpge(it.pos).all() && world.cmple(it.max()).all();
                self.arrow(id).filter(|_| inside).map(|a| a.id)
            }
        }
    }

    /// The left button went down with the normal mouse. True: that was for one of the handles,
    /// or the second click on an arrow.
    pub fn shape_press(&mut self) -> bool {
        let p = self.cursor;
        let world = self.camera.screen_to_world(p);
        if let (Some(tip), Some(a)) = (self.arrow_end_at(p), self.editing_arrow()) {
            let (end, other) = if tip { (a.tip, a.from) } else { (a.from, a.tip) };
            self.tool.drag = Drag::ArrowEnd(ArrowEnd { id: a.id, tip, other, off: world - end, width: a.width, press: p, started: false });
            return true;
        }
        if self.on_turn_handle(p)
            && let Some(bounds) = self.board.bounds(Some(&self.selection))
        {
            let center = (bounds.0 + bounds.1) * 0.5;
            let start = self.board.items().iter().filter(|it| self.selection.contains(&it.id)).cloned().collect();
            self.tool.drag = Drag::Turn(Turning { center, bounds, from: angle_of(world - center), angle: 0.0, press: p, started: false, start });
            return true;
        }
        self.arrow_press()
    }

    /// A press that may be the second one on an arrow: that opens it for editing (true).
    pub fn arrow_press(&mut self) -> bool {
        let plain = !self.mods.shift_key() && !self.cmd();
        let at = self.arrow_at(self.camera.screen_to_world(self.cursor)).filter(|_| plain);
        let now = Instant::now();
        let reach = DOUBLE_CLICK_DIST * self.window.scale_factor();
        let double = self.tool.shape.last.is_some_and(|(t, p, id)| {
            Some(id) == at && now.duration_since(t) <= DOUBLE_CLICK_TIME && (self.cursor - p).length() <= reach
        });
        self.tool.shape.last = at.filter(|_| !double).map(|id| (now, self.cursor, id));
        if let Some(id) = at.filter(|_| double) {
            self.edit_arrow(id);
            return true;
        }
        if self.tool.shape.arrow != at {
            self.tool.shape.arrow = None;
        }
        false
    }

    pub fn edit_arrow(&mut self, id: ItemId) {
        if self.arrow(id).is_none() {
            return;
        }
        self.select_tool();
        self.commit_edit();
        self.selection = HashSet::from([id]);
        self.tool.shape.arrow = Some(id);
        self.window.request_redraw();
    }

    /// The mouse moved while turning, or dragging an arrow's end.
    pub fn shape_moved(&mut self, p: DVec2) {
        let world = self.camera.screen_to_world(p);
        let shift = self.mods.shift_key();
        match std::mem::replace(&mut self.tool.drag, Drag::None) {
            Drag::Turn(mut t) => {
                if t.started || (p - t.press).length() >= 3.0 {
                    if !std::mem::replace(&mut t.started, true) {
                        self.board.checkpoint();
                    }
                    if (world - t.center).length() * self.camera.zoom > 2.0 {
                        t.angle = tidy_angle(angle_of(world - t.center) - t.from, shift);
                    }
                    for was in &t.start {
                        if let Some((pos, size, s)) = draw::turn(was, t.center, t.angle)
                            && let Some(it) = self.board.get_mut(was.id)
                        {
                            (it.pos, it.size, it.stroke) = (pos, size, Some(Arc::new(s)));
                        }
                    }
                }
                self.tool.drag = Drag::Turn(t);
            }
            Drag::ArrowEnd(mut e) => {
                if e.started || (p - e.press).length() >= 3.0 {
                    if !std::mem::replace(&mut e.started, true) {
                        self.board.checkpoint();
                    }
                    let end = if shift { draw::even_end(e.other, world - e.off) } else { world - e.off };
                    // (Shorter than this it would be no arrow any more.)
                    if (end - e.other).length() * self.camera.zoom >= 4.0 {
                        let (from, tip) = if e.tip { (e.other, end) } else { (end, e.other) };
                        self.set_arrow(ArrowNow { id: e.id, from, tip, width: e.width });
                    }
                }
                self.tool.drag = Drag::ArrowEnd(e);
            }
            other => self.tool.drag = other,
        }
    }

    fn set_arrow(&mut self, a: ArrowNow) {
        let (pos, size, s) = draw::arrow(a.from, a.tip, a.width);
        if let Some(it) = self.board.get_mut(a.id) {
            (it.pos, it.size, it.stroke) = (pos, size, Some(Arc::new(s)));
        }
        self.window.request_redraw();
    }

    /// The edited arrow's thickness as it looks on screen now (pixels, as the arrow tool's).
    pub fn arrow_px(&self) -> Option<f32> {
        self.editing_arrow().map(|a| (a.width * self.camera.zoom) as f32)
    }

    /// `step`: this is a new undo step.
    pub fn set_arrow_px(&mut self, px: f32, step: bool) {
        let Some(a) = self.editing_arrow() else { return };
        if step {
            self.board.checkpoint();
        }
        let px = px.clamp(draw::MIN_SIZE, draw::MAX_SIZE) as f64;
        self.set_arrow(ArrowNow { width: px / self.camera.zoom, ..a });
    }

    /// Ctrl+scroll while an arrow is edited.
    pub fn arrow_wheel(&mut self, steps: f32) {
        let Some(px) = self.arrow_px() else { return };
        let step = self.tool.shape.last_wheel.is_none_or(|t| t.elapsed() > ONE_SCROLL);
        self.tool.shape.last_wheel = Some(Instant::now());
        self.set_arrow_px(px * 1.15f32.powf(steps), step);
    }

    /// The arrow tool is on: a double-click on an arrow still opens it.
    pub fn arrow_tool(&self) -> bool {
        self.tool.pen == Some(Pen::Arrow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_stay_small_and_step() {
        let deg = |a: f64, s: bool| tidy_angle(a.to_radians(), s).to_degrees().round();
        assert_eq!(deg(350.0, false), -10.0);
        assert_eq!(deg(-200.0, false), 160.0);
        assert_eq!(deg(52.0, true), 45.0);
        assert_eq!(deg(53.0, true), 60.0);
    }

    #[test]
    fn the_handle_is_always_in_the_window() {
        let view = DVec2::new(1000.0, 800.0);
        let at = |a: (f64, f64), b: (f64, f64)| handle_spot(DVec2::from(a), DVec2::from(b), view, 1.0);
        assert_eq!(at((100.0, 200.0), (300.0, 400.0)), DVec2::new(200.0, 174.0));
        assert_eq!(at((100.0, 10.0), (300.0, 400.0)), DVec2::new(200.0, 426.0)); // no room above
        let h = at((-5000.0, -5000.0), (5000.0, 5000.0)); // zoomed in on it
        assert!(h.cmpge(DVec2::ZERO).all() && h.cmple(view).all(), "{h}");
        let h = at((900.0, 300.0), (3000.0, 400.0)); // half outside
        assert!(h.x >= 900.0 && h.x <= 1000.0);
    }
}
