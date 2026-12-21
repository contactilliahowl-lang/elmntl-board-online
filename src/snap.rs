//! Snapping, like Figma: while moving, scaling or cropping, the edges being dragged are pulled
//! onto the edges and centre lines of other things on screen, and a guide line shows it.
//! Off with Preferences > General > Snap to edges (`Prefs::snap`).

use std::collections::HashSet;

use glam::DVec2;

use crate::app::App;
use crate::board::{Board, Item, ItemId};

/// How close (logical px on screen) an edge has to come to be caught.
pub const CATCH_PX: f64 = 6.0;

/// A line something can snap to: where it is on its axis and how far it runs along the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub at: f64,
    pub from: f64,
    pub to: f64,
}

/// The lines of the things on screen, per axis: [x lines (vertical), y lines (horizontal)].
#[derive(Default)]
pub struct Targets {
    pub lines: [Vec<Line>; 2],
}

/// A guide to draw: on axis 0 a vertical line at x = `line.at`, on axis 1 a horizontal one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub axis: usize,
    pub line: Line,
}

impl Targets {
    /// Edges and centres of `items` (pen lines left out: their box isn't something you see).
    pub fn of(items: &[&Item]) -> Targets {
        let mut t = Targets::default();
        for it in items.iter().filter(|it| it.stroke.is_none()) {
            let (min, max) = (it.pos, it.max());
            for a in 0..2 {
                let b = 1 - a;
                for at in [min[a], (min[a] + max[a]) * 0.5, max[a]] {
                    t.lines[a].push(Line { at, from: min[b], to: max[b] });
                }
            }
        }
        t
    }

    /// The nearest target to any of `lines` on axis `a`, within `tol`: (which of `lines`, the
    /// target's position).
    fn nearest(&self, a: usize, lines: &[f64], tol: f64) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64, f64)> = None;
        for (i, &l) in lines.iter().enumerate() {
            for t in &self.lines[a] {
                let d = (t.at - l).abs();
                if d <= tol && best.is_none_or(|b| d < b.2) {
                    best = Some((i, t.at, d));
                }
            }
        }
        best.map(|(i, at, _)| (i, at))
    }

    /// Guides for a box from `min` to `max`: every target line one of its lines on axis `a`
    /// lies on (`which`: 0 = min, 1 = centre, 2 = max), drawn across both.
    fn guides(&self, min: DVec2, max: DVec2, a: usize, which: &[usize], out: &mut Vec<Guide>) {
        let b = 1 - a;
        let mid = (min + max) * 0.5;
        for &w in which {
            let at = [min, mid, max][w][a];
            let eps = 1e-6 * at.abs().max(1.0);
            let mut line: Option<Line> = None;
            for t in self.lines[a].iter().filter(|t| (t.at - at).abs() <= eps) {
                let l = line.get_or_insert(Line { at, from: min[b], to: max[b] });
                l.from = l.from.min(t.from);
                l.to = l.to.max(t.to);
            }
            if let Some(line) = line {
                out.push(Guide { axis: a, line });
            }
        }
    }

    /// Moving a box (`min`, `max` where it would be now): how much further it goes to snap, and
    /// its guides. Each axis: its sides and its centre, whichever is nearest a target.
    pub fn snap_move(&self, min: DVec2, max: DVec2, tol: f64) -> (DVec2, Vec<Guide>) {
        let mut fix = DVec2::ZERO;
        for a in 0..2 {
            if let Some((i, at)) = self.nearest(a, &[min[a], (min[a] + max[a]) * 0.5, max[a]], tol) {
                fix[a] = at - [min[a], (min[a] + max[a]) * 0.5, max[a]][i];
            }
        }
        let mut guides = Vec::new();
        for a in 0..2 {
            self.guides(min + fix, max + fix, a, &[0, 1, 2], &mut guides);
        }
        (fix, guides)
    }

    /// Scaling about `anchor` with `diag` (to the corner or side being dragged) at `s`: the
    /// scale that snaps the dragged side(s) onto a target, if one is near. The ratio stays,
    /// so only the nearer of x and y decides.
    pub fn snap_scale(&self, anchor: DVec2, diag: DVec2, s: f64, tol: f64) -> f64 {
        let mut best: Option<(f64, f64)> = None; // (distance, scale)
        for a in 0..2 {
            if diag[a].abs() < 1e-9 {
                continue;
            }
            let edge = anchor[a] + diag[a] * s;
            if let Some((_, at)) = self.nearest(a, &[edge], tol) {
                let d = (at - edge).abs();
                let snapped = (at - anchor[a]) / diag[a];
                if snapped > 0.01 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, snapped));
                }
            }
        }
        best.map_or(s, |b| b.1)
    }

    /// The guides of a scaled box: its dragged sides (`side`: -1 = min, 1 = max, 0 = not).
    pub fn scale_guides(&self, min: DVec2, max: DVec2, side: (i8, i8)) -> Vec<Guide> {
        let mut out = Vec::new();
        for (a, s) in [(0, side.0), (1, side.1)] {
            if s != 0 {
                self.guides(min, max, a, &[if s < 0 { 0 } else { 2 }], &mut out);
            }
        }
        out
    }

    /// A point being dragged (a crop's side or corner): snapped on the axes that move.
    pub fn snap_point(&self, p: DVec2, side: (i8, i8), tol: f64) -> DVec2 {
        let mut p = p;
        for (a, s) in [(0, side.0), (1, side.1)] {
            if s != 0
                && let Some((_, at)) = self.nearest(a, &[p[a]], tol)
            {
                p[a] = at;
            }
        }
        p
    }
}

/// What a drag can snap to: the things in `view` (the visible part of the board) except
/// `skip` (what's being dragged).
pub fn on_screen(board: &mut Board, view: (DVec2, DVec2), skip: &HashSet<ItemId>) -> Targets {
    let near: HashSet<ItemId> = board.query_rect(view.0, view.1).into_iter().filter(|id| !skip.contains(id)).collect();
    let items: Vec<&Item> = board.items().iter().filter(|it| near.contains(&it.id)).collect();
    Targets::of(&items)
}

/// A drag that snaps: what to, and for a move where the box started and how far it went.
pub struct SnapDrag {
    pub targets: Targets,
    pub start: (DVec2, DVec2),
    /// How far the mouse took it, and how far it really went (snapped).
    pub raw: DVec2,
    pub done: DVec2,
}

/// Snapping for a drag of `ids` (None when it's off: `on` = `Prefs::snap`).
pub fn begin(on: bool, board: &mut Board, view: (DVec2, DVec2), ids: &HashSet<ItemId>) -> Option<SnapDrag> {
    if !on {
        return None;
    }
    let start = board.bounds(Some(ids))?;
    let targets = on_screen(board, view, ids);
    Some(SnapDrag { targets, start, raw: DVec2::ZERO, done: DVec2::ZERO })
}

impl App {
    /// How close counts as touching, in board units at this zoom.
    pub fn snap_tol(&self) -> f64 {
        CATCH_PX * self.window.scale_factor() / self.camera.zoom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(rects: &[(f64, f64, f64, f64)]) -> Targets {
        let items: Vec<Item> = rects
            .iter()
            .map(|&(x, y, w, h)| Item { id: 1, media: 7, pos: DVec2::new(x, y), size: DVec2::new(w, h), color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None })
            .collect();
        Targets::of(&items.iter().collect::<Vec<_>>())
    }

    #[test]
    fn moving_snaps_to_the_nearest_edge_or_centre() {
        let t = targets(&[(0.0, 0.0, 100.0, 100.0)]);
        // Left side 4 right of the other's right side: pulled onto it; y is far from anything.
        let (fix, guides) = t.snap_move(DVec2::new(104.0, 300.0), DVec2::new(154.0, 330.0), 6.0);
        assert_eq!(fix, DVec2::new(-4.0, 0.0));
        assert_eq!(guides, [Guide { axis: 0, line: Line { at: 100.0, from: 0.0, to: 330.0 } }]);
        // Centre on centre.
        let (fix, _) = t.snap_move(DVec2::new(27.0, 300.0), DVec2::new(77.0, 330.0), 6.0);
        assert_eq!(fix.x, -2.0);
        // Too far: nothing.
        let (fix, guides) = t.snap_move(DVec2::new(110.0, 300.0), DVec2::new(160.0, 330.0), 6.0);
        assert_eq!((fix, guides.len()), (DVec2::ZERO, 0));
    }

    #[test]
    fn scaling_snaps_the_dragged_corner() {
        let t = targets(&[(300.0, 0.0, 100.0, 100.0)]);
        // A 100 x 50 box from (0, 0), corner dragged to s = 2.97 (x = 297): snaps to x = 300.
        let s = t.snap_scale(DVec2::ZERO, DVec2::new(100.0, 50.0), 2.97, 6.0);
        assert!((s - 3.0).abs() < 1e-12);
        assert_eq!(t.scale_guides(DVec2::ZERO, DVec2::new(300.0, 150.0), (1, 1)).len(), 1);
        // y is nearer: 50 * 1.98 = 99 -> the other's bottom (100).
        let s = t.snap_scale(DVec2::ZERO, DVec2::new(100.0, 50.0), 1.98, 6.0);
        assert!((s - 2.0).abs() < 1e-12);
        // Nothing near.
        assert_eq!(t.snap_scale(DVec2::ZERO, DVec2::new(100.0, 50.0), 1.5, 6.0), 1.5);
    }

    #[test]
    fn crop_point_snaps_on_moving_axes_only() {
        let t = targets(&[(0.0, 0.0, 100.0, 100.0)]);
        assert_eq!(t.snap_point(DVec2::new(103.0, 48.0), (1, 0), 6.0), DVec2::new(100.0, 48.0));
        assert_eq!(t.snap_point(DVec2::new(103.0, 48.0), (1, 1), 6.0), DVec2::new(100.0, 50.0));
    }
}
