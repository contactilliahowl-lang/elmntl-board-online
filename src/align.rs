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

/// Where each box goes (and how big it gets: only tidy up resizes). `fixed`: boxes that keep
/// their size (frames).
pub fn layout(kind: Align, rects: &[Rect], fixed: &[bool]) -> Vec<Rect> {
    match kind {
        Align::Tidy => tidy(rects, fixed),
        _ => rects.iter().zip(offsets(kind, rects)).map(|(r, d)| (r.0 + d, r.1)).collect(),
    }
}

/// How far each box moves (all but tidy up).
fn offsets(kind: Align, rects: &[Rect]) -> Vec<DVec2> {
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

/// Rows as they are now, top to bottom, each from left to right. A box joins the row above
/// when at least half of it (or of the row's smallest box) is level with that row.
fn rows(rects: &[Rect]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by(|&i, &j| rects[i].0.y.total_cmp(&rects[j].0.y).then(rects[i].0.x.total_cmp(&rects[j].0.x)));
    let mut rows: Vec<(Vec<usize>, f64, f64, f64)> = Vec::new(); // (boxes, top, bottom, smallest height)
    for i in order {
        let (top, h) = (rects[i].0.y, rects[i].1.y);
        match rows.last_mut() {
            Some((row, t, b, small)) if (b.min(top + h) - t.max(top)) >= 0.5 * h.min(*small) && *b > top => {
                row.push(i);
                (*t, *b, *small) = (t.min(top), b.max(top + h), small.min(h));
            }
            _ => rows.push((vec![i], top, top + h, h)),
        }
    }
    rows.into_iter()
        .map(|(mut row, ..)| {
            row.sort_by(|&i, &j| rects[i].0.x.total_cmp(&rects[j].0.x));
            row
        })
        .collect()
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) * 0.5 })
}

/// "Make it pretty": the rows as they are, each box (but `fixed` ones) scaled to its row's
/// middle height (ratio kept), and one gap everywhere, across and down: the average one they
/// had (at least 0; when everything overlaps, 5 % of the boxes' height). Starts at the
/// selection's top left. Pressing it again changes nothing.
fn tidy(rects: &[Rect], fixed: &[bool]) -> Vec<Rect> {
    if rects.len() < 2 {
        return rects.to_vec();
    }
    let rows = rows(rects);
    let right = |i: usize| rects[i].0.x + rects[i].1.x;
    let top = |r: &Vec<usize>| r.iter().map(|&i| rects[i].0.y).fold(f64::INFINITY, f64::min);
    let bottom = |r: &Vec<usize>| r.iter().map(|&i| rects[i].0.y + rects[i].1.y).fold(f64::NEG_INFINITY, f64::max);
    let gaps: Vec<f64> = rows
        .iter()
        .flat_map(|r| r.windows(2).map(|w| rects[w[1]].0.x - right(w[0])))
        .chain(rows.windows(2).map(|w| top(&w[1]) - bottom(&w[0])))
        .map(|g| g.max(0.0))
        .collect();
    let heights: Vec<Vec<f64>> =
        rows.iter().map(|r| r.iter().filter(|&&i| !fixed[i]).map(|&i| rects[i].1.y).collect()).collect();
    let mut gap = gaps.iter().sum::<f64>() / gaps.len().max(1) as f64;
    if gap <= 1e-9 {
        gap = 0.05 * median(rects.iter().map(|r| r.1.y).collect()).unwrap_or(0.0);
    }
    let start = rects.iter().fold(DVec2::INFINITY, |m, r| m.min(r.0));
    let mut out = rects.to_vec();
    let mut y = start.y;
    for (row, hs) in rows.iter().zip(heights) {
        let target = median(hs);
        let mut x = start.x;
        let mut row_h: f64 = 0.0;
        for &i in row {
            let size = match target {
                Some(h) if !fixed[i] && rects[i].1.y > 0.0 => rects[i].1 * (h / rects[i].1.y),
                _ => rects[i].1,
            };
            out[i] = (DVec2::new(x, y), size);
            x += size.x + gap;
            row_h = row_h.max(size.y);
        }
        y += row_h + gap;
    }
    out
}

impl App {
    /// The selection as units: each selected frame with what lies on it, then the other
    /// selected items on their own. Empty below 2 selected items.
    /// (The bool: it's a frame, which tidy up never resizes.)
    pub fn align_units(&self) -> Vec<(Rect, HashSet<ItemId>, bool)> {
        if self.selection.len() < 2 {
            return Vec::new();
        }
        let items = self.board.items();
        let all_frames: Vec<_> = items.iter().filter(|it| it.is_frame()).collect();
        let mut units = Vec::new();
        let mut of_frame: HashMap<ItemId, usize> = HashMap::new();
        for f in all_frames.iter().filter(|f| self.selection.contains(&f.id)) {
            of_frame.insert(f.id, units.len());
            units.push(((f.pos, f.size), HashSet::from([f.id]), true));
        }
        for it in items.iter().filter(|it| !it.is_frame()) {
            let on = if of_frame.is_empty() { None } else { frames::frame_of(&all_frames, it).and_then(|f| of_frame.get(&f)) };
            match on {
                Some(&u) => {
                    units[u].1.insert(it.id);
                }
                None if self.selection.contains(&it.id) => units.push(((it.pos, it.size), HashSet::from([it.id]), false)),
                None => {}
            }
        }
        units
    }

    /// One click of an align button: one undo step, nothing if nothing changes. A unit that
    /// tidy up resizes scales with everything in it, from its top left.
    pub fn align(&mut self, kind: Align) {
        let units = self.align_units();
        let rects: Vec<Rect> = units.iter().map(|u| u.0).collect();
        let fixed: Vec<bool> = units.iter().map(|u| u.2).collect();
        let new = layout(kind, &rects, &fixed);
        let tol = 1e-9;
        if !rects.iter().zip(&new).any(|(a, b)| a.0.distance(b.0) > tol || a.1.distance(b.1) > tol) {
            return;
        }
        self.board.checkpoint();
        for ((old, ids, _), (pos, size)) in units.iter().zip(new) {
            let k = if old.1.y > 0.0 { size.y / old.1.y } else { 1.0 };
            for id in ids {
                if let Some(it) = self.board.get_mut(*id) {
                    it.pos = pos + (it.pos - old.0) * k;
                    it.size *= k;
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

    fn tidied(rects: &[Rect]) -> Vec<Rect> {
        layout(Align::Tidy, rects, &vec![false; rects.len()])
    }

    fn near(a: Rect, b: Rect) -> bool {
        a.0.distance(b.0) < 1e-9 && a.1.distance(b.1) < 1e-9
    }

    #[test]
    fn tidy_makes_rows_of_one_height_and_one_gap() {
        // Two rows, crooked; heights 100, 150, 100 in the first, 80 and 120 in the second.
        // Gaps across 20, 40, 25; down 160 - 160 = 0.
        let rs = [
            r(0.0, 0.0, 100.0, 100.0),
            r(120.0, 10.0, 300.0, 150.0),
            r(460.0, -5.0, 100.0, 100.0),
            r(5.0, 160.0, 100.0, 80.0),
            r(130.0, 170.0, 100.0, 120.0),
        ];
        let m = tidied(&rs);
        let g = (20.0 + 40.0 + 25.0 + 0.0) / 4.0;
        // Row 1: middle height 100 -> the 150 one shrinks to 200 x 100. Starts at (0, -5).
        assert!(near(m[0], r(0.0, -5.0, 100.0, 100.0)), "{:?}", m[0]);
        assert!(near(m[1], r(100.0 + g, -5.0, 200.0, 100.0)), "{:?}", m[1]);
        assert!(near(m[2], r(300.0 + 2.0 * g, -5.0, 100.0, 100.0)), "{:?}", m[2]);
        // Row 2: middle of 80 and 120 = 100, one gap below row 1.
        assert!(near(m[3], r(0.0, 95.0 + g, 125.0, 100.0)), "{:?}", m[3]);
        assert!(near(m[4], r(125.0 + g, 95.0 + g, 100.0 / 1.2, 100.0)), "{:?}", m[4]);
    }

    #[test]
    fn tidy_twice_changes_nothing() {
        let rs = [
            r(0.0, 0.0, 300.0, 200.0),
            r(350.0, 40.0, 100.0, 400.0),
            r(80.0, 600.0, 200.0, 50.0),
            r(10.0, 700.0, 150.0, 150.0),
            r(400.0, 690.0, 500.0, 100.0),
            r(30.0, 1000.0, 90.0, 60.0),
        ];
        let once = tidied(&rs);
        let twice = tidied(&once);
        for (a, b) in once.iter().zip(&twice) {
            assert!(near(*a, *b), "{a:?} -> {b:?}");
        }
    }

    #[test]
    fn tidy_never_overlaps_and_keeps_frames() {
        // Piled on top of each other (no gap at all: 5 % of the height), a frame among them.
        let rs = [
            r(0.0, 0.0, 300.0, 200.0),
            r(50.0, 20.0, 100.0, 400.0),
            r(80.0, 30.0, 1920.0, 1080.0),
            r(10.0, 300.0, 150.0, 150.0),
        ];
        let m = layout(Align::Tidy, &rs, &[false, false, true, false]);
        assert_eq!(m[2].1, rs[2].1);
        for i in 0..m.len() {
            for j in i + 1..m.len() {
                assert!(!overlap(m[i], m[j]), "{i} {j}: {:?} {:?}", m[i], m[j]);
            }
        }
    }
}
