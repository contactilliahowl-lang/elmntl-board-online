//! Drawing: the pen (B) and the eraser (E) in the tool strip.
//!
//! Every press-to-release of the pen is one item of its own (`Item::stroke`), so it's clicked,
//! moved, scaled, copied, deleted and undone like a photo. While the button is held the line
//! drawn so far shows as it goes (`Drag::Draw`); on release its points are simplified and
//! stored as a line (vectors), so it stays sharp at every zoom. The graphics card draws it as
//! round pieces (`render::Seg`). The eraser takes away whole strokes.
//!
//! A stroke is a solid item (`SOLID_MEDIA`) with `Item::color` = its colour (linear RGB) and
//! its points in `Stroke`, relative to the item's box: files, live boards and undo keep it
//! with no other changes.

use std::collections::HashSet;
use std::sync::Arc;

use glam::DVec2;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::board::{Item, ItemId, SOLID_MEDIA};
use crate::tools::Drag;

/// The line of a stroke.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Stroke {
    /// Line width as a part of the box's width + height (so scaling the item scales it).
    pub w: f32,
    /// Points: x, y, x, y ... with 0 = left / top and 65535 = right / bottom of the box.
    pub p: Vec<u16>,
    /// A filled shape instead of a line: `FILL_RECT` or `FILL_ELLIPSE` (0: a line). The points
    /// are its outline, which is what apps before 0.7.9 draw.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub fill: u8,
    /// A filled rectangle's corner radius, as a part of the box's width + height. Of a line: how
    /// far it was turned, as a part of a full turn (`angle`): its points are the turned ones, this
    /// is only for the box around it. (In here, so that older apps and board servers keep it.)
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub r: f32,
}

pub const FILL_RECT: u8 = 1;
pub const FILL_ELLIPSE: u8 = 2;

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

const Q: f64 = 65535.0;

/// A filled shape that was turned: its middle, and half its width and half its height as arrows.
/// Stored as exactly four points (an outline has more, or ends where it starts): a rectangle's
/// corners, or the ends of an ellipse's axes.
#[derive(Clone, Copy, Debug)]
pub struct Turned {
    pub c: DVec2,
    pub u: DVec2,
    pub v: DVec2,
}

impl Turned {
    /// Half its width and height.
    pub fn half(&self) -> DVec2 {
        DVec2::new(self.u.length(), self.v.length())
    }

    pub fn angle(&self) -> f64 {
        self.u.y.atan2(self.u.x)
    }
}

impl Stroke {
    /// The points in 0..1 of the box.
    pub fn points(&self) -> impl Iterator<Item = DVec2> + '_ {
        self.p.chunks_exact(2).map(|c| DVec2::new(c[0] as f64 / Q, c[1] as f64 / Q))
    }

    pub fn width(&self, size: DVec2) -> f64 {
        self.w as f64 * (size.x + size.y)
    }

    /// The filled shape's box (inside the item's, by half the outline), when it is one.
    pub fn fill_box(&self, pos: DVec2, size: DVec2) -> Option<(DVec2, DVec2)> {
        let m = self.width(size) * 0.5;
        (self.fill != 0).then(|| (pos + m, pos + size - m))
    }

    /// The filled shape, when it was turned (`fill_box` has no meaning then).
    pub fn turned(&self, pos: DVec2, size: DVec2) -> Option<Turned> {
        if self.fill == 0 || self.p.len() != 8 || self.p[..2] == self.p[6..] {
            return None;
        }
        let w = self.world(pos, size);
        let c = (w[0] + w[2]) * 0.5;
        Some(match self.fill {
            FILL_ELLIPSE => Turned { c, u: (w[0] - w[2]) * 0.5, v: (w[1] - w[3]) * 0.5 },
            _ => Turned { c, u: (w[1] - w[0]) * 0.5, v: (w[3] - w[0]) * 0.5 },
        })
    }

    /// How far it was turned (radians).
    pub fn angle(&self, pos: DVec2, size: DVec2) -> f64 {
        match self.turned(pos, size) {
            Some(t) => t.angle(),
            None if self.fill == 0 => self.r as f64 * std::f64::consts::TAU,
            None => 0.0,
        }
    }

    /// Where an arrow starts and its tip, if the line is one (`shape_points`: to the tip, one
    /// side of the head, back to the tip, the other side).
    pub fn arrow_ends(&self, pos: DVec2, size: DVec2) -> Option<(DVec2, DVec2)> {
        let p = &self.p;
        if self.fill != 0 || p.len() != 10 || p[2..4] != p[6..8] || p[..2] == p[2..4] {
            return None;
        }
        let w = self.world(pos, size);
        let (a, b) = (w[2].distance(w[1]), w[4].distance(w[1]));
        let even = (a - b).abs() <= a.max(b) * 0.05 + size.max_element() / 20000.0;
        even.then_some((w[0], w[1]))
    }

    pub fn round(&self, size: DVec2) -> f64 {
        self.r as f64 * (size.x + size.y)
    }

    /// Something that can be drawn (from a file or another app).
    pub fn good(self) -> Option<Stroke> {
        let ok = !self.p.is_empty()
            && self.p.len() % 2 == 0
            && self.w.is_finite()
            && self.w > 0.0
            && self.w <= 1.0
            && self.fill <= FILL_ELLIPSE
            && self.r.is_finite()
            && (0.0..=1.0).contains(&self.r);
        ok.then_some(self)
    }

    /// The points in world units, for an item at `pos` with `size`.
    pub fn world(&self, pos: DVec2, size: DVec2) -> Vec<DVec2> {
        self.points().map(|q| pos + q * size).collect()
    }
}

/// A finished line from points in world units: its box (top left, size) and the stroke.
/// Points nearer than `tolerance` to the simplified line are left out.
pub fn make(pts: &[DVec2], width: f64, tolerance: f64) -> (DVec2, DVec2, Stroke) {
    boxed(&simplify(pts, tolerance), width)
}

/// The same with all its points.
fn boxed(pts: &[DVec2], width: f64) -> (DVec2, DVec2, Stroke) {
    let r = width * 0.5;
    let (mut min, mut max) = (pts[0], pts[0]);
    for p in pts {
        min = min.min(*p);
        max = max.max(*p);
    }
    let (min, max) = (min - r, max + r);
    let size = max - min;
    (min, size, Stroke { w: (width / (size.x + size.y)) as f32, p: quantize(pts, min, size), ..Default::default() })
}

fn quantize(pts: &[DVec2], min: DVec2, size: DVec2) -> Vec<u16> {
    let q = |v: f64| (v.clamp(0.0, 1.0) * Q).round() as u16;
    pts.iter().flat_map(|k| { let n = (*k - min) / size; [q(n.x), q(n.y)] }).collect()
}

/// An arrow from `from` to `tip` (world units).
pub fn arrow(from: DVec2, tip: DVec2, width: f64) -> (DVec2, DVec2, Stroke) {
    boxed(&shape_points(Pen::Arrow, from, tip, 0.0, width, false), width)
}

/// A drawing turned by `angle` (radians, clockwise) around `c`: its new box and stroke.
pub fn turn(it: &Item, c: DVec2, angle: f64) -> Option<(DVec2, DVec2, Stroke)> {
    let s = it.stroke.as_ref()?;
    if angle == 0.0 {
        return Some((it.pos, it.size, (**s).clone()));
    }
    let by = DVec2::from_angle(angle);
    let at = |p: DVec2| c + by.rotate(p - c);
    let width = s.width(it.size);
    let Some((min, max)) = s.fill_box(it.pos, it.size) else {
        let pts: Vec<DVec2> = s.world(it.pos, it.size).into_iter().map(at).collect();
        let (pos, size, mut turned) = boxed(&pts, width);
        turned.r = (s.r as f64 + angle / std::f64::consts::TAU).rem_euclid(1.0) as f32;
        return Some((pos, size, turned));
    };
    let h = (max - min) * 0.5;
    let t = s.turned(it.pos, it.size).unwrap_or(Turned { c: min + h, u: DVec2::new(h.x, 0.0), v: DVec2::new(0.0, h.y) });
    let (c, u, v) = (at(t.c), by.rotate(t.u), by.rotate(t.v));
    let (pts, half) = match s.fill {
        FILL_ELLIPSE => ([c + u, c + v, c - u, c - v], DVec2::new(u.x.hypot(v.x), u.y.hypot(v.y))),
        _ => ([c - u - v, c + u - v, c + u + v, c - u + v], u.abs() + v.abs()),
    };
    let half = half.max(DVec2::splat(1e-6));
    let (pos, size) = (c - half, half * 2.0);
    let part = |v: f64| (v / (size.x + size.y)).clamp(0.0, 1.0) as f32;
    Some((pos, size, Stroke { w: part(width), p: quantize(&pts, pos, size), fill: s.fill, r: part(s.round(it.size)) }))
}

/// A box that can be turned: the one around a selection (world units).
#[derive(Clone, Copy, Debug)]
pub struct TurnBox {
    pub c: DVec2,
    /// Half its width and height.
    pub half: DVec2,
    /// Radians, clockwise.
    pub angle: f64,
}

impl TurnBox {
    /// Around these items. Turned when all of them are turned the same way, else upright.
    pub fn around<'a>(items: impl Iterator<Item = &'a Item> + Clone) -> Option<TurnBox> {
        let angle_of = |it: &Item| it.stroke.as_ref().map_or(0.0, |s| s.angle(it.pos, it.size));
        let mut angle = angle_of(items.clone().next()?);
        let same = |a: f64, b: f64| (a - b).sin().abs() < 1e-3 && (a - b).cos() > 0.0;
        if same(angle, 0.0) || !items.clone().all(|it| same(angle_of(it), angle)) {
            angle = 0.0;
        }
        let back = DVec2::from_angle(-angle);
        let (mut min, mut max) = (DVec2::INFINITY, DVec2::NEG_INFINITY);
        let mut add = |p: DVec2, r: f64| {
            let p = back.rotate(p);
            (min, max) = (min.min(p - r), max.max(p + r));
        };
        for it in items {
            match it.stroke.as_ref().filter(|_| angle != 0.0) {
                None => {
                    add(it.pos, 0.0);
                    add(it.max(), 0.0);
                }
                Some(s) => match s.turned(it.pos, it.size) {
                    Some(t) => {
                        add(t.c - t.u - t.v, 0.0);
                        add(t.c + t.u + t.v, 0.0);
                    }
                    None => {
                        let r = s.width(it.size) * 0.5;
                        s.points().for_each(|q| add(it.pos + q * it.size, r));
                    }
                },
            }
        }
        Some(TurnBox { c: DVec2::from_angle(angle).rotate((min + max) * 0.5), half: (max - min) * 0.5, angle })
    }

    /// From its middle, in its own directions.
    pub fn local(&self, p: DVec2) -> DVec2 {
        DVec2::from_angle(-self.angle).rotate(p - self.c)
    }

    pub fn world(&self, q: DVec2) -> DVec2 {
        self.c + DVec2::from_angle(self.angle).rotate(q)
    }

    pub fn contains(&self, p: DVec2) -> bool {
        self.local(p).abs().cmple(self.half).all()
    }

    /// As they were before it was turned: top left, top right, bottom right, bottom left.
    pub fn corners(&self) -> [DVec2; 4] {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|s| self.world(self.half * DVec2::from(s)))
    }
}

/// The end of an arrow from `a` towards `b` at a multiple of 45 degrees (Shift).
pub fn even_end(a: DVec2, b: DVec2) -> DVec2 {
    use std::f64::consts::FRAC_PI_4;
    let d = b - a;
    a + DVec2::from_angle((d.y.atan2(d.x) / FRAC_PI_4).round() * FRAC_PI_4) * d.length()
}

/// Fewer points, none of the left-out ones further than `tolerance` from the line
/// (Ramer-Douglas-Peucker). Never empty when `pts` isn't.
pub fn simplify(pts: &[DVec2], tolerance: f64) -> Vec<DVec2> {
    let mut pts: Vec<DVec2> = pts.to_vec();
    pts.dedup();
    if pts.len() <= 2 {
        return pts;
    }
    let mut keep = vec![false; pts.len()];
    let last = pts.len() - 1;
    (keep[0], keep[last]) = (true, true);
    let mut todo = vec![(0, last)];
    while let Some((a, b)) = todo.pop() {
        let (mut far, mut at) = (0.0, 0);
        for i in a + 1..b {
            let d = seg_dist(pts[i], pts[a], pts[b]);
            if d > far {
                (far, at) = (d, i);
            }
        }
        if far > tolerance {
            keep[at] = true;
            todo.push((a, at));
            todo.push((at, b));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

fn seg_dist(p: DVec2, a: DVec2, b: DVec2) -> f64 {
    let ab = b - a;
    let len2 = ab.length_squared();
    let t = if len2 > 0.0 { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (p - (a + ab * t)).length()
}

/// How far `p` is from the edge of the line (0 or less = on it).
pub fn edge_distance(it: &Item, s: &Stroke, p: DVec2) -> f64 {
    if let Some(t) = s.turned(it.pos, it.size) {
        let (d, h) = (p - t.c, t.half());
        let q = DVec2::new(d.dot(t.u.normalize_or_zero()), d.dot(t.v.normalize_or_zero()));
        return fill_distance(s.fill, -h, h, s.round(it.size), q);
    }
    if let Some((min, max)) = s.fill_box(it.pos, it.size) {
        return fill_distance(s.fill, min, max, s.round(it.size), p);
    }
    let pts = s.world(it.pos, it.size);
    let d = match pts.len() {
        1 => (p - pts[0]).length(),
        _ => pts.windows(2).map(|w| seg_dist(p, w[0], w[1])).fold(f64::MAX, f64::min),
    };
    d - s.width(it.size) * 0.5
}

/// How far a point is outside a filled shape (below 0: inside).
pub fn fill_distance(fill: u8, min: DVec2, max: DVec2, round: f64, p: DVec2) -> f64 {
    let (c, h) = ((min + max) * 0.5, ((max - min) * 0.5).max(DVec2::splat(1e-9)));
    let d = p - c;
    if fill == FILL_ELLIPSE {
        let k = (d / h).length();
        let g = (d / (h * h)).length();
        return if g > 1e-12 { k * (k - 1.0) / g } else { -h.min_element() };
    }
    let r = round.clamp(0.0, h.min_element());
    let q = d.abs() - h + r;
    q.max(DVec2::ZERO).length() + q.x.max(q.y).min(0.0) - r
}

/// The points to draw on screen: those closer than `min_px` to the last one drawn are skipped
/// (far away a long line costs next to nothing), the last one always stays.
pub fn screen_points(pts: impl Iterator<Item = DVec2>, to_screen: impl Fn(DVec2) -> DVec2, min_px: f64) -> Vec<DVec2> {
    let mut out: Vec<DVec2> = Vec::new();
    let mut skipped = None;
    for p in pts.map(to_screen) {
        match out.last() {
            Some(l) if (p - *l).length_squared() < min_px * min_px => skipped = Some(p),
            _ => {
                out.push(p);
                skipped = None;
            }
        }
    }
    out.extend(skipped);
    out
}

/// Which tool the pointer is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pen {
    Draw,
    Erase,
    /// Shapes: drawn as pen lines (so they save, travel and erase like them).
    Rect,
    Ellipse,
    Arrow,
}

impl Pen {
    /// It draws (in the pen's colours).
    pub fn draws(self) -> bool {
        self != Pen::Erase
    }

    /// What it leaves: a line, or a filled rectangle or ellipse.
    pub fn fill(self) -> u8 {
        match self {
            Pen::Rect => FILL_RECT,
            Pen::Ellipse => FILL_ELLIPSE,
            _ => 0,
        }
    }

    pub fn shape(self) -> bool {
        matches!(self, Pen::Rect | Pen::Ellipse | Pen::Arrow)
    }
}

/// The line of a shape dragged from `a` to `b` (world units): a rectangle with corners
/// rounded by `round`, an ellipse, or an arrow with a head for a line `width` wide. `even`
/// (Shift): a square, a circle, an arrow at a multiple of 45 degrees.
pub fn shape_points(pen: Pen, a: DVec2, b: DVec2, round: f64, width: f64, even: bool) -> Vec<DVec2> {
    use std::f64::consts::PI;
    let mut d = b - a;
    if even && pen != Pen::Arrow {
        let s = d.x.abs().max(d.y.abs());
        d = DVec2::new(s.copysign(d.x), s.copysign(d.y));
    }
    let (min, max) = (a.min(a + d), a.max(a + d));
    let arc = |out: &mut Vec<DVec2>, c: DVec2, r: DVec2, from: f64, n: usize| {
        for k in 0..=n {
            let t = from + 0.5 * PI * k as f64 / n as f64;
            out.push(c + DVec2::new(t.cos(), t.sin()) * r);
        }
    };
    match pen {
        Pen::Arrow => {
            if even {
                d = even_end(a, b) - a;
            }
            let (b, len) = (a + d, d.length());
            if len < 1e-9 {
                return vec![a, b];
            }
            let back = -d / len * (width * 5.0).min(len * 0.45);
            let turn = |v: DVec2, t: f64| DVec2::new(v.x * t.cos() - v.y * t.sin(), v.x * t.sin() + v.y * t.cos());
            vec![a, b, b + turn(back, 0.5), b, b + turn(back, -0.5)]
        }
        Pen::Ellipse => {
            let mut out = Vec::with_capacity(73);
            for q in 0..4 {
                arc(&mut out, (min + max) * 0.5, (max - min) * 0.5, q as f64 * 0.5 * PI, 18);
                out.pop();
            }
            out.push(out[0]);
            out
        }
        _ => {
            let r = round.min((max - min).min_element() * 0.5).max(0.0);
            if r <= 1e-9 {
                return vec![min, DVec2::new(max.x, min.y), max, DVec2::new(min.x, max.y), min];
            }
            let mut out = Vec::with_capacity(41);
            let rr = DVec2::splat(r);
            arc(&mut out, DVec2::new(max.x - r, min.y + r), rr, -0.5 * PI, 8);
            arc(&mut out, DVec2::new(max.x - r, max.y - r), rr, 0.0, 8);
            arc(&mut out, DVec2::new(min.x + r, max.y - r), rr, 0.5 * PI, 8);
            arc(&mut out, DVec2::new(min.x + r, min.y + r), rr, PI, 8);
            out.push(out[0]);
            out
        }
    }
}

/// The pen's colours, sRGB.
pub const COLORS: [[u8; 3]; 9] = [
    [0xff, 0xff, 0xff],
    [0x00, 0x00, 0x00],
    [0x82, 0x87, 0x8c],
    [0xff, 0x4d, 0x4d],
    [0xff, 0x9f, 0x1a],
    [0xff, 0xe1, 0x4d],
    [0x3d, 0xdc, 0x84],
    [0x3d, 0x8b, 0xff],
    [0xc2, 0xbc, 0xff],
];

/// Pen and eraser size on screen, in pixels.
pub const MIN_SIZE: f32 = 1.0;
pub const MAX_SIZE: f32 = 200.0;

/// A new point only after the mouse moved this far on screen (px).
const STEP_PX: f64 = 0.75;
/// Simplified on release: no point moves further than this on screen (px), so nothing jumps.
const SIMPLIFY_PX: f64 = 0.25;

pub fn linear([r, g, b]: [u8; 3]) -> [f32; 3] {
    [r, g, b].map(|c| crate::render::srgb_to_linear(c as f32 / 255.0))
}

impl App {
    /// Pen, eraser, or neither (the normal mouse).
    pub fn set_pen(&mut self, pen: Option<Pen>) {
        if matches!(self.tool.drag, Drag::Draw { .. } | Drag::Erase { .. }) {
            self.tool.drag = Drag::None;
        }
        self.tool.pen = pen;
        if pen.is_some() {
            self.tool.frame = false;
            self.tool.comment = false;
            self.tool.note = false;
            self.commit_edit();
            self.selection.clear();
        }
        self.window.request_redraw();
    }

    /// The board server knows strokes (an older one would lose them).
    fn can_draw(&self) -> bool {
        self.online.as_ref().is_none_or(|on| on.can_draw())
    }

    /// Pen size or eraser size, by the mouse wheel.
    pub fn pen_wheel(&mut self, steps: f32) {
        let size = match self.tool.pen {
            Some(Pen::Rect) => {
                // (Ctrl+scroll on the rectangle: rounder or sharper corners.)
                let r = &mut self.prefs.shape_round;
                *r = (*r + steps * 4.0).clamp(0.0, 400.0).round();
                let r = *r;
                self.prefs.save();
                self.set_status(if r > 0.0 { format!("Rounded corners: {r:.0}") } else { "Sharp corners".to_string() });
                self.window.request_redraw();
                return;
            }
            Some(Pen::Erase) => &mut self.prefs.eraser_size,
            Some(Pen::Arrow) => &mut self.prefs.shape_size,
            Some(Pen::Draw) => &mut self.prefs.pen_size,
            Some(_) | None => return,
        };
        *size = (*size * 1.15f32.powf(steps)).clamp(MIN_SIZE, MAX_SIZE);
        if (*size - size.round()).abs() < 0.08 {
            *size = size.round();
        }
        // (An arrow being drawn takes it at once: thicker or thinner until the button is up.)
        let px = *size as f64;
        if self.tool.pen == Some(Pen::Arrow)
            && let Drag::Draw { width, .. } = &mut self.tool.drag
        {
            *width = px / self.camera.zoom;
        }
        self.prefs.save();
        self.window.request_redraw();
    }

    /// The left button went down with the pen or eraser.
    pub fn pen_press(&mut self, pen: Pen) {
        let world = self.camera.screen_to_world(self.cursor);
        match pen {
            Pen::Draw | Pen::Rect | Pen::Ellipse | Pen::Arrow => {
                if !self.can_draw() {
                    self.set_status("The board server needs the newest version for drawing");
                    return;
                }
                // (Shapes have a size of their own; a filled one only a hairline for old apps.)
                let px = match pen {
                    Pen::Arrow => self.prefs.shape_size,
                    Pen::Rect | Pen::Ellipse => 1.0,
                    _ => self.prefs.pen_size,
                };
                let width = px as f64 / self.camera.zoom;
                self.tool.drag = Drag::Draw { points: vec![world], width };
            }
            Pen::Erase => {
                self.tool.drag = Drag::Erase { last: world, erased: false };
                self.erase_along(world, world);
            }
        }
    }

    /// The mouse moved while drawing or erasing.
    pub fn pen_moved(&mut self, p: DVec2) {
        let w = self.camera.screen_to_world(p);
        let zoom = self.camera.zoom;
        let shape = self.tool.pen.is_some_and(Pen::shape);
        match &mut self.tool.drag {
            Drag::Draw { .. } if shape => {} // (from where it started)
            Drag::Draw { points, .. } => {
                let last = *points.last().expect("a point");
                if (w - last).length() * zoom >= STEP_PX {
                    points.push(w);
                }
            }
            Drag::Erase { last, .. } => {
                let from = std::mem::replace(last, w);
                self.erase_along(from, w);
            }
            _ => {}
        }
    }

    /// The line being drawn right now as it looks (Shift: straight from where it started),
    /// and for a filled shape its kind and corner radius.
    pub fn live_stroke(&self) -> Option<(Vec<DVec2>, f64, [f32; 3], u8, f64)> {
        let Drag::Draw { points, width } = &self.tool.drag else { return None };
        let here = self.camera.screen_to_world(self.cursor);
        let pts = if let Some(pen) = self.tool.pen.filter(|p| p.shape()) {
            let round = self.prefs.shape_round as f64 / self.camera.zoom;
            shape_points(pen, points[0], here, round, *width, self.mods.shift_key())
        } else if self.mods.shift_key() {
            vec![points[0], self.camera.screen_to_world(self.cursor)]
        } else {
            points.clone()
        };
        let fill = self.tool.pen.map_or(0, Pen::fill);
        Some((pts, *width, linear(self.prefs.pen_color), fill, self.prefs.shape_round as f64 / self.camera.zoom))
    }

    /// The button came up: the line becomes an item of its own.
    pub fn finish_stroke(&mut self) {
        let Some((pts, width, color, fill, round)) = self.live_stroke() else { return };
        self.tool.drag = Drag::None;
        // (A shape from a click, not a drag: nothing.)
        let (lo, hi) = pts.iter().fold((pts[0], pts[0]), |(a, b), p| (a.min(*p), b.max(*p)));
        if self.tool.pen.is_some_and(Pen::shape) && (hi - lo).max_element() * self.camera.zoom < 3.0 {
            return;
        }
        let (pos, size, mut stroke) = make(&pts, width, SIMPLIFY_PX / self.camera.zoom);
        if fill != 0 {
            stroke.fill = fill;
            stroke.r = if fill == FILL_RECT { (round / (size.x + size.y)).clamp(0.0, 1.0) as f32 } else { 0.0 };
        }
        self.board.checkpoint();
        self.board.push_item(Item { id: 0, media: SOLID_MEDIA, pos, size, color, note: None, crop: None, comment: None, stroke: Some(Arc::new(stroke)), links: None });
        self.tool.shape.drew();
    }

    /// Take away the strokes the eraser passes over between two points.
    fn erase_along(&mut self, from: DVec2, to: DVec2) {
        let r = self.prefs.eraser_size as f64 * 0.5 / self.camera.zoom;
        let hits = self.board.query_rect(from.min(to) - r, from.max(to) + r);
        let steps = ((to - from).length() / (r * 0.5).max(1e-9)).ceil().clamp(1.0, 500.0) as usize;
        let gone: HashSet<ItemId> = hits
            .into_iter()
            .filter(|id| {
                let Some(it) = self.board.get(*id) else { return false };
                let Some(s) = &it.stroke else { return false };
                (0..=steps).any(|i| edge_distance(it, s, from.lerp(to, i as f64 / steps as f64)) <= r)
            })
            .collect();
        if gone.is_empty() {
            return;
        }
        if let Drag::Erase { erased, .. } = &mut self.tool.drag
            && !std::mem::replace(erased, true)
        {
            self.board.checkpoint(); // one undo step for the whole drag
        }
        self.board.remove(&gone);
        self.selection.retain(|id| !gone.contains(id));
    }

    /// Alt+click with the pen: that colour.
    pub fn set_pen_color(&mut self, c: [u8; 3]) {
        self.prefs.pen_color = c;
        self.prefs.save();
        self.window.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filled_shapes_are_hit_inside() {
        let (min, max) = (DVec2::ZERO, DVec2::new(200.0, 100.0));
        assert!(fill_distance(FILL_RECT, min, max, 0.0, DVec2::new(100.0, 50.0)) < 0.0);
        assert!((fill_distance(FILL_RECT, min, max, 0.0, DVec2::new(210.0, 50.0)) - 10.0).abs() < 1e-9);
        // A round corner: the box's corner is outside.
        assert!(fill_distance(FILL_RECT, min, max, 30.0, DVec2::new(1.0, 1.0)) > 0.0);
        assert!(fill_distance(FILL_ELLIPSE, min, max, 0.0, DVec2::new(100.0, 50.0)) < 0.0);
        assert!(fill_distance(FILL_ELLIPSE, min, max, 0.0, DVec2::new(5.0, 5.0)) > 0.0);
        // Old files and apps: no fill is a line.
        let s: Stroke = serde_json::from_str(r#"{"w":0.1,"p":[1,2]}"#).unwrap();
        assert_eq!((s.fill, s.r), (0, 0.0));
        assert!(!serde_json::to_string(&s).unwrap().contains("fill"));
    }

    #[test]
    fn shapes_have_their_lines() {
        let (a, b) = (DVec2::new(0.0, 0.0), DVec2::new(200.0, 100.0));
        let sharp = shape_points(Pen::Rect, a, b, 0.0, 4.0, false);
        assert_eq!(sharp, vec![a, DVec2::new(200.0, 0.0), b, DVec2::new(0.0, 100.0), a]);
        // Rounded: no corner point, everything inside the box, closed.
        let round = shape_points(Pen::Rect, a, b, 20.0, 4.0, false);
        assert!(round.iter().all(|p| p.cmpge(a - 1e-9).all() && p.cmple(b + 1e-9).all()) && !round.contains(&a));
        assert!(round[0].distance(*round.last().unwrap()) < 1e-9);
        // Shift: a square, a circle.
        let sq = shape_points(Pen::Rect, a, b, 0.0, 4.0, true);
        assert_eq!(sq[2], DVec2::new(200.0, 200.0));
        let c = shape_points(Pen::Ellipse, a, b, 0.0, 4.0, true);
        assert!(c.iter().all(|p| (p.distance(DVec2::splat(100.0)) - 100.0).abs() < 1e-6));
        // An arrow: the line and a head at its end.
        let ar = shape_points(Pen::Arrow, a, DVec2::new(100.0, 0.0), 0.0, 4.0, false);
        assert_eq!((ar[0], ar[1], ar[3]), (a, DVec2::new(100.0, 0.0), DVec2::new(100.0, 0.0)));
        assert!(ar[2].x < 100.0 && ar[4].x < 100.0 && ar[2].y * ar[4].y < 0.0);
    }

    fn p(x: f64, y: f64) -> DVec2 {
        DVec2::new(x, y)
    }

    #[test]
    fn simplify_keeps_the_shape() {
        // A straight line: only its ends stay.
        let line: Vec<DVec2> = (0..100).map(|i| p(i as f64, 0.0)).collect();
        assert_eq!(simplify(&line, 0.25), [p(0.0, 0.0), p(99.0, 0.0)]);
        // A corner stays.
        let mut corner = line.clone();
        corner.extend((1..50).map(|i| p(99.0, i as f64)));
        assert_eq!(simplify(&corner, 0.25), [p(0.0, 0.0), p(99.0, 0.0), p(99.0, 49.0)]);
        // A circle: every left-out point is within the tolerance of the result.
        let circle: Vec<DVec2> = (0..=400).map(|i| { let a = i as f64 / 400.0 * std::f64::consts::TAU; p(a.cos() * 100.0, a.sin() * 100.0) }).collect();
        let s = simplify(&circle, 0.25);
        assert!(s.len() < 100 && s.len() > 10, "{}", s.len());
        for q in &circle {
            let d = s.windows(2).map(|w| seg_dist(*q, w[0], w[1])).fold(f64::MAX, f64::min);
            assert!(d <= 0.25 + 1e-9, "{d}");
        }
        // A dot, and the same point many times.
        assert_eq!(simplify(&[p(5.0, 5.0)], 0.25), [p(5.0, 5.0)]);
        assert_eq!(simplify(&[p(5.0, 5.0); 4], 0.25), [p(5.0, 5.0)]);
    }

    #[test]
    fn a_stroke_lands_where_it_was_drawn() {
        let pts = [p(100.0, 200.0), p(300.0, 260.0), p(320.0, 400.0)];
        let (pos, size, s) = make(&pts, 10.0, 0.01);
        assert_eq!(pos, p(95.0, 195.0));
        assert_eq!(size, p(230.0, 210.0));
        assert!((s.width(size) - 10.0).abs() < 1e-4);
        for (a, b) in s.world(pos, size).iter().zip(pts) {
            assert!((*a - b).length() < 0.01, "{a} {b}");
        }
        // Scaled twice as big: twice as wide.
        assert!((s.width(size * 2.0) - 20.0).abs() < 1e-3);
        // A dot has a box as big as the pen.
        let (pos, size, s) = make(&[p(10.0, 10.0)], 4.0, 0.01);
        assert_eq!((pos, size, s.p.len()), (p(8.0, 8.0), p(4.0, 4.0), 2));
        assert!(Stroke { w: 0.0, p: vec![1, 2], ..Default::default() }.good().is_none());
        assert!(Stroke { w: 0.1, p: vec![1], ..Default::default() }.good().is_none());
        assert!(Stroke { w: 0.1, p: vec![1, 2], fill: 3, ..Default::default() }.good().is_none());
        assert!(Stroke { w: 0.1, p: vec![1, 2], r: f32::NAN, ..Default::default() }.good().is_none());
        assert!(s.good().is_some());
    }

    fn drawing(pos: DVec2, size: DVec2, s: Stroke) -> Item {
        Item { id: 1, media: SOLID_MEDIA, pos, size, color: [1.0; 3], note: None, crop: None, stroke: Some(Arc::new(s)), comment: None, links: None }
    }

    #[test]
    fn turned_lines_keep_their_shape() {
        let (pos, size, s) = make(&[p(0.0, 0.0), p(100.0, 0.0), p(100.0, 50.0)], 4.0, 0.01);
        let it = drawing(pos, size, s);
        let (pos, size, s) = turn(&it, p(0.0, 0.0), 90f64.to_radians()).unwrap();
        for (a, b) in s.world(pos, size).iter().zip([p(0.0, 0.0), p(0.0, 100.0), p(-50.0, 100.0)]) {
            assert!((*a - b).length() < 0.01, "{a} {b}");
        }
        assert!((s.width(size) - 4.0).abs() < 1e-3);
    }

    #[test]
    fn turned_shapes_are_tight_and_come_back() {
        for fill in [FILL_RECT, FILL_ELLIPSE] {
            let (pos, size) = (p(-101.0, -51.0), p(202.0, 102.0));
            let s = Stroke { w: 2.0 / 304.0, p: vec![0; 10], fill, r: 10.0 / 304.0 };
            let it = drawing(pos, size, s);
            let (pos, size, s) = turn(&it, DVec2::ZERO, 30f64.to_radians()).unwrap();
            let it = drawing(pos, size, s.clone().good().expect("can be stored"));
            let t = s.turned(pos, size).expect("turned");
            assert!((t.half() - p(100.0, 50.0)).length() < 0.02 && (t.angle().to_degrees() - 30.0).abs() < 0.02);
            assert!((s.round(size) - 10.0).abs() < 1e-3);
            // Hit on its long axis, not where that was before.
            let along = DVec2::from_angle(30f64.to_radians());
            assert!(edge_distance(&it, &s, along * 98.0) < 0.0 && edge_distance(&it, &s, p(98.0, -40.0)) > 0.0);
            if fill == FILL_ELLIPSE {
                // The box touches it on the side.
                let inside = |x: f64| (-600..600).any(|y| edge_distance(&it, &s, p(x, y as f64 * 0.1)) <= 0.0);
                assert!(inside(size.x * 0.5 - 0.2) && !inside(size.x * 0.5 + 0.2));
            }
            // The rest of the way round, and scaled.
            let (pos, size, s) = turn(&it, DVec2::ZERO, 330f64.to_radians()).unwrap();
            assert!((size - p(200.0, 100.0)).length() < 0.05 && (pos - p(-100.0, -50.0)).length() < 0.05, "{pos} {size}");
            assert!((s.turned(pos * 2.0, size * 2.0).unwrap().half() - p(200.0, 100.0)).length() < 0.05);
        }
    }

    #[test]
    fn the_box_turns_with_the_drawing() {
        let (pos, size, s) = make(&[p(0.0, 0.0), p(100.0, 10.0), p(200.0, 0.0), p(150.0, 60.0)], 4.0, 0.01);
        let line = drawing(pos, size, s);
        let rect = drawing(p(300.0, 0.0), p(100.0, 50.0), Stroke { w: 1e-6, p: vec![0; 10], fill: FILL_RECT, r: 0.0 });
        let turned = |it: &Item, deg: f64| {
            let (pos, size, s) = turn(it, p(7.0, -30.0), deg.to_radians()).unwrap();
            drawing(pos, size, s.good().expect("can be stored"))
        };
        let near = |a: DVec2, b: DVec2| (a - b).length() < 0.05;
        for it in [&line, &rect] {
            let was = TurnBox::around([it].into_iter()).unwrap();
            assert!(was.angle == 0.0 && near(was.c - was.half, it.pos) && near(was.half * 2.0, it.size));
            // Twice, past half a turn: the same size, at the new angle.
            let b = TurnBox::around([&turned(&turned(it, 130.0), 75.0)].into_iter()).unwrap();
            assert!(near(b.half, was.half), "{b:?} {was:?}");
            assert!((b.angle - 205f64.to_radians()).sin().abs() < 1e-3);
            assert!(near(b.c, p(7.0, -30.0) + DVec2::from_angle(205f64.to_radians()).rotate(was.c - p(7.0, -30.0))));
            assert!(near(b.world(b.local(p(1.0, 2.0))), p(1.0, 2.0)) && b.contains(b.c));
            // All the way round it's upright again.
            assert_eq!(TurnBox::around([&turned(&turned(it, 130.0), 230.0)].into_iter()).unwrap().angle, 0.0);
        }
        // Together: turned the same way they have one turned box, otherwise an upright one.
        let (a, b) = (turned(&line, 30.0), turned(&rect, 30.0));
        let both = TurnBox::around([&a, &b].into_iter()).unwrap();
        let was = TurnBox::around([&line, &rect].into_iter()).unwrap();
        assert!(near(both.half, was.half) && (both.angle.to_degrees() - 30.0).abs() < 0.05);
        assert_eq!(TurnBox::around([&a, &rect].into_iter()).unwrap().angle, 0.0);
    }

    #[test]
    fn drawn_shapes_are_not_taken_for_turned_ones() {
        // Also tiny ones, whose outline has only a few points left.
        for pen in [Pen::Rect, Pen::Ellipse] {
            for n in 1..60 {
                let pts = shape_points(pen, DVec2::ZERO, p(n as f64, 3.0), 2.0, 1.0, false);
                let (pos, size, mut s) = make(&pts, 1.0, SIMPLIFY_PX);
                s.fill = pen.fill();
                assert!(s.turned(pos, size).is_none(), "{pen:?} {n}");
            }
        }
    }

    #[test]
    fn arrows_are_known_and_can_be_changed() {
        let (a, b) = (p(10.0, 20.0), p(300.0, 120.0));
        let near = |x: Option<(DVec2, DVec2)>, a: DVec2, b: DVec2| x.is_some_and(|(c, d)| (c - a).length() < 0.02 && (d - b).length() < 0.02);
        let (pos, size, s) = make(&shape_points(Pen::Arrow, a, b, 0.0, 4.0, false), 4.0, SIMPLIFY_PX);
        assert!(near(s.arrow_ends(pos, size), a, b));
        // Turned, it's still one.
        let (pos, size, s) = turn(&drawing(pos, size, s), a, 1.0).unwrap();
        let to = a + DVec2::from_angle(1.0).rotate(b - a);
        assert!(near(s.arrow_ends(pos, size), a, to));
        // Thicker, with its ends where they were.
        let (pos, size, s) = arrow(a, b, 30.0);
        assert!(near(s.arrow_ends(pos, size), a, b) && (s.width(size) - 30.0).abs() < 1e-3);
        // Other lines aren't arrows.
        let (pos, size, s) = make(&[a, b, p(0.0, 5.0), p(50.0, 5.0), p(9.0, 99.0)], 4.0, 0.01);
        assert!(s.arrow_ends(pos, size).is_none());
        assert!((even_end(DVec2::ZERO, p(100.0, 8.0)) - p(100.3, 0.0)).length() < 0.1);
    }

    #[test]
    fn only_the_line_is_hit() {
        // An L: the corner inside its box isn't the line.
        let (pos, size, s) = make(&[p(0.0, 0.0), p(100.0, 0.0), p(100.0, 100.0)], 4.0, 0.01);
        let it = Item { id: 1, media: SOLID_MEDIA, pos, size, color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None };
        assert!(edge_distance(&it, &s, p(50.0, 1.0)) <= 0.0);
        assert!(edge_distance(&it, &s, p(101.0, 50.0)) <= 0.0);
        assert!(edge_distance(&it, &s, p(30.0, 70.0)) > 20.0);
    }

    #[test]
    fn far_away_points_are_skipped() {
        let pts = (0..1000).map(|i| p(i as f64 * 0.01, 0.0));
        let s = screen_points(pts, |q| q, 0.75);
        assert_eq!(s.first(), Some(&p(0.0, 0.0)));
        assert_eq!(s.last(), Some(&p(9.99, 0.0)));
        assert!(s.len() <= 15, "{}", s.len());
    }
}
