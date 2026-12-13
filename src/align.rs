//! Align, space evenly and tidy up the selection, like in Figma (buttons bottom left,
//! `ui::draw_activity`).
//!
//! What's aligned are units: a selected frame together with what lies on it, or a selected
//! item on its own. The math works on their boxes only and gives one offset per unit.

use std::collections::{HashMap, HashSet};

use glam::DVec2;

use crate::app::App;
use crate::board::ItemId;
use crate::frames;

type Rect = (DVec2, DVec2); // top left, size

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Top,
    Middle,
    Bottom,
    /// Equal gaps from left to right; the outer two stay.
    SpaceX,
    /// Equal gaps from top to bottom; the outer two stay.
    SpaceY,
    /// An even grid: rows kept, the same gap everywhere.
    Tidy,
}

impl Align {
    pub const ALL: [Align; 9] = [
        Align::Left,
        Align::Center,
        Align::Right,
        Align::Top,
        Align::Middle,
        Align::Bottom,
        Align::SpaceX,
        Align::SpaceY,
        Align::Tidy,
    ];

    /// Short name (test steps `align:<name>`, widget ids).
    pub fn name(self) -> &'static str {
        match self {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
            Align::Top => "top",
            Align::Middle => "middle",
            Align::Bottom => "bottom",
            Align::SpaceX => "across",
            Align::SpaceY => "down",
            Align::Tidy => "tidy",
        }
    }

    pub fn from_name(s: &str) -> Option<Align> {
        Align::ALL.into_iter().find(|a| a.name() == s)
    }

    pub fn tip(self) -> &'static str {
        match self {
            Align::Left => "Align left",
            Align::Center => "Align centres",
            Align::Right => "Align right",
            Align::Top => "Align top",
            Align::Middle => "Align middles",
            Align::Bottom => "Align bottom",
            Align::SpaceX => "Space evenly across",
            Align::SpaceY => "Space evenly down",
            Align::Tidy => "Tidy up: an even grid, the same gap everywhere",
        }
    }
}

/// How far each box moves.
pub fn offsets(kind: Align, rects: &[Rect]) -> Vec<DVec2> {
    let mut out = vec![DVec2::ZERO; rects.len()];
    if rects.len() < 2 {
        return out;
    }
    let min = rects.iter().fold(DVec2::INFINITY, |m, r| m.min(r.0));
    let max = rects.iter().fold(DVec2::NEG_INFINITY, |m, r| m.max(r.0 + r.1));
    let mid = (min + max) * 0.5;
    for (o, (pos, size)) in out.iter_mut().zip(rects) {
        match kind {
            Align::Left => o.x = min.x - pos.x,
            Align::Center => o.x = mid.x - (pos.x + size.x * 0.5),
            Align::Right => o.x = max.x - (pos.x + size.x),
            Align::Top => o.y = min.y - pos.y,
            Align::Middle => o.y = mid.y - (pos.y + size.y * 0.5),
            Align::Bottom => o.y = max.y - (pos.y + size.y),
            _ => {}
        }
    }
    match kind {
        Align::SpaceX => space(rects, &mut out, 0),
        Align::SpaceY => space(rects, &mut out, 1),
        Align::Tidy => tidy(rects, &mut out),
        _ => {}
    }
    out
}

/// Along axis `a` (0 = x, 1 = y): the first and the last stay, equal gaps between.
fn space(rects: &[Rect], out: &mut [DVec2], a: usize) {
    let n = rects.len();
    if n < 3 {
        return;
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| (rects[i].0[a] + rects[i].1[a] * 0.5).total_cmp(&(rects[j].0[a] + rects[j].1[a] * 0.5)));
    let (first, last) = (rects[order[0]], rects[order[n - 1]]);
    let sizes: f64 = rects.iter().map(|r| r.1[a]).sum();
    let gap = (last.0[a] + last.1[a] - first.0[a] - sizes) / (n - 1) as f64;
    let mut at = first.0[a];
    for i in order {
        out[i][a] = at - rects[i].0[a];
        at += rects[i].1[a] + gap;
    }
}

/// Rows as they are now (like `frames::in_order`), each from left to right.
fn rows(rects: &[Rect]) -> Vec<Vec<usize>> {
    let mut left: Vec<usize> = (0..rects.len()).collect();
    left.sort_by(|&i, &j| rects[i].0.y.total_cmp(&rects[j].0.y));
    let mut out = Vec::new();
    while let Some(&first) = left.first() {
        let (top, bottom) = (rects[first].0.y, rects[first].0.y + rects[first].1.y);
        let (mut row, rest): (Vec<usize>, Vec<usize>) =
            left.into_iter().partition(|&i| i == first || (top..=bottom).contains(&(rects[i].0.y + rects[i].1.y * 0.5)));
        row.sort_by(|&i, &j| rects[i].0.x.total_cmp(&rects[j].0.x));
        out.push(row);
        left = rest;
    }
    out
}

fn average(v: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = v.fold((0.0, 0), |(s, n), x| (s + x, n + 1));
    if n == 0 { 0.0 } else { (sum / n as f64).max(0.0) }
}

/// A grid from the current rows: columns as wide as their widest box, rows as tall as their
/// tallest, every gap across and down the average one they had (at least 0). Starts where
/// the selection starts; each box top left in its cell.
fn tidy(rects: &[Rect], out: &mut [DVec2]) {
    let rows = rows(rects);
    let gap_x = average(rows.iter().flat_map(|r| r.windows(2).map(|w| rects[w[1]].0.x - (rects[w[0]].0.x + rects[w[0]].1.x))));
    let top = |r: &Vec<usize>| r.iter().map(|&i| rects[i].0.y).fold(f64::INFINITY, f64::min);
    let bottom = |r: &Vec<usize>| r.iter().map(|&i| rects[i].0.y + rects[i].1.y).fold(f64::NEG_INFINITY, f64::max);
    let gap_y = average(rows.windows(2).map(|w| top(&w[1]) - bottom(&w[0])));
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut col_w = vec![0.0f64; cols];
    for r in &rows {
        for (c, &i) in r.iter().enumerate() {
            col_w[c] = col_w[c].max(rects[i].1.x);
        }
    }
    let start = rects.iter().fold(DVec2::INFINITY, |m, r| m.min(r.0));
    let mut y = start.y;
    for r in &rows {
        let mut x = start.x;
        for (c, &i) in r.iter().enumerate() {
            out[i] = DVec2::new(x, y) - rects[i].0;
            x += col_w[c] + gap_x;
        }
        y += r.iter().map(|&i| rects[i].1.y).fold(0.0, f64::max) + gap_y;
    }
}

impl App {
    /// The selection as units: each selected frame with what lies on it, then the other
    /// selected items on their own. Empty below 2 selected items.
    pub fn align_units(&self) -> Vec<(Rect, HashSet<ItemId>)> {
        if self.selection.len() < 2 {
            return Vec::new();
        }
        let items = self.board.items();
        let all_frames: Vec<_> = items.iter().filter(|it| it.is_frame()).collect();
        let mut units = Vec::new();
        let mut of_frame: HashMap<ItemId, usize> = HashMap::new();
        for f in all_frames.iter().filter(|f| self.selection.contains(&f.id)) {
            of_frame.insert(f.id, units.len());
            units.push(((f.pos, f.size), HashSet::from([f.id])));
        }
        for it in items.iter().filter(|it| !it.is_frame()) {
            let on = if of_frame.is_empty() { None } else { frames::frame_of(&all_frames, it).and_then(|f| of_frame.get(&f)) };
            match on {
                Some(&u) => {
                    units[u].1.insert(it.id);
                }
                None if self.selection.contains(&it.id) => units.push(((it.pos, it.size), HashSet::from([it.id]))),
                None => {}
            }
        }
        units
    }

    /// One click of an align button: one undo step, nothing if nothing moves.
    pub fn align(&mut self, kind: Align) {
        let units = self.align_units();
        let rects: Vec<Rect> = units.iter().map(|u| u.0).collect();
        let moves = offsets(kind, &rects);
        if !moves.iter().any(|d| d.length_squared() > 1e-12) {
            return;
        }
        self.board.checkpoint();
        for ((_, ids), d) in units.iter().zip(moves) {
            for id in ids {
                if let Some(it) = self.board.get_mut(*id) {
                    it.pos += d;
                }
            }
        }
        self.window.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        (DVec2::new(x, y), DVec2::new(w, h))
    }

    fn moved(kind: Align, rects: &[Rect]) -> Vec<Rect> {
        rects.iter().zip(offsets(kind, rects)).map(|(r, d)| (r.0 + d, r.1)).collect()
    }

    fn overlap(a: Rect, b: Rect) -> bool {
        a.0.cmplt(b.0 + b.1).all() && b.0.cmplt(a.0 + a.1).all()
    }

    #[test]
    fn aligns_edges_and_centres() {
        let rs = [r(10.0, 50.0, 100.0, 40.0), r(200.0, 0.0, 50.0, 200.0)];
        assert_eq!(moved(Align::Left, &rs), [r(10.0, 50.0, 100.0, 40.0), r(10.0, 0.0, 50.0, 200.0)]);
        assert_eq!(moved(Align::Right, &rs), [r(150.0, 50.0, 100.0, 40.0), r(200.0, 0.0, 50.0, 200.0)]);
        assert_eq!(moved(Align::Center, &rs), [r(80.0, 50.0, 100.0, 40.0), r(105.0, 0.0, 50.0, 200.0)]);
        assert_eq!(moved(Align::Top, &rs), [r(10.0, 0.0, 100.0, 40.0), r(200.0, 0.0, 50.0, 200.0)]);
        assert_eq!(moved(Align::Bottom, &rs), [r(10.0, 160.0, 100.0, 40.0), r(200.0, 0.0, 50.0, 200.0)]);
        assert_eq!(moved(Align::Middle, &rs), [r(10.0, 80.0, 100.0, 40.0), r(200.0, 0.0, 50.0, 200.0)]);
        // One alone never moves.
        assert_eq!(offsets(Align::Left, &rs[..1]), [DVec2::ZERO]);
    }

    #[test]
    fn spaces_evenly() {
        // Out of order on purpose; the outer two stay.
        let rs = [r(500.0, 7.0, 100.0, 10.0), r(0.0, 3.0, 100.0, 10.0), r(130.0, 9.0, 50.0, 10.0)];
        let m = moved(Align::SpaceX, &rs);
        assert_eq!(m[0], rs[0]);
        assert_eq!(m[1], rs[1]);
        // 600 wide, 250 of boxes: two gaps of 175.
        assert_eq!(m[2], r(275.0, 9.0, 50.0, 10.0));
        let down: Vec<Rect> = rs.iter().map(|(p, s)| (DVec2::new(p.y, p.x), DVec2::new(s.y, s.x))).collect();
        assert_eq!(moved(Align::SpaceY, &down)[2], r(9.0, 275.0, 10.0, 50.0));
    }

    #[test]
    fn two_dont_space() {
        let rs = [r(0.0, 0.0, 10.0, 10.0), r(100.0, 40.0, 10.0, 10.0)];
        assert_eq!(offsets(Align::SpaceX, &rs), [DVec2::ZERO; 2]);
        assert_eq!(offsets(Align::SpaceY, &rs), [DVec2::ZERO; 2]);
    }

    #[test]
    fn tidy_makes_even_grid() {
        // Two rows, uneven gaps (20 and 40 across, 60 down) and a bit crooked.
        let rs = [
            r(0.0, 0.0, 100.0, 100.0),
            r(120.0, 10.0, 100.0, 100.0),
            r(260.0, -5.0, 100.0, 100.0),
            r(5.0, 160.0, 100.0, 80.0),
            r(130.0, 170.0, 100.0, 100.0),
        ];
        let m = moved(Align::Tidy, &rs);
        // Gap across = (20 + 40 + 25) / 3; down = 160 - 110 = 50. Start = (0, -5).
        let g = 85.0 / 3.0;
        let want = [(0.0, -5.0), (100.0 + g, -5.0), (200.0 + 2.0 * g, -5.0), (0.0, 145.0), (100.0 + g, 145.0)];
        for (i, (x, y)) in want.into_iter().enumerate() {
            assert!(m[i].0.distance(DVec2::new(x, y)) < 1e-9, "{i}: {}", m[i].0);
        }
    }

    #[test]
    fn tidy_never_overlaps() {
        // Piled on top of each other (negative gaps), different sizes.
        let rs = [
            r(0.0, 0.0, 300.0, 200.0),
            r(50.0, 20.0, 100.0, 400.0),
            r(80.0, 30.0, 200.0, 50.0),
            r(10.0, 300.0, 150.0, 150.0),
            r(40.0, 310.0, 500.0, 100.0),
        ];
        let m = moved(Align::Tidy, &rs);
        for i in 0..m.len() {
            for j in i + 1..m.len() {
                assert!(!overlap(m[i], m[j]), "{i} {j}: {:?} {:?}", m[i], m[j]);
            }
        }
    }
}
