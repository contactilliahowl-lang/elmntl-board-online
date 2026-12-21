//! Storyboard frames: white sheets in a few formats (`RATIOS`) that carry what's on them.
//!
//! A frame is a solid-color item (`SOLID_MEDIA`), so files, live boards and older versions know
//! it. Frames stay below everything else (`Board::bring_to_front`, `send_to_back`), and what
//! lies on one is found by its place: nothing is stored. Numbers follow the reading order.

use std::collections::HashSet;

use glam::DVec2;

use crate::app::App;
use crate::board::{Item, ItemId, SOLID_MEDIA};

/// What the frame tool can place: name and size.
pub const RATIOS: [(&str, DVec2); 4] = [
    ("9:16", DVec2::new(1080.0, 1920.0)),
    ("4:3", DVec2::new(1440.0, 1080.0)),
    ("16:9", DVec2::new(1920.0, 1080.0)),
    ("21:9", DVec2::new(2520.0, 1080.0)),
];
/// 16:9, the one to start with.
pub const WIDE: u8 = 2;
const GAP: f64 = 120.0;
/// Between rows (the numbers are there).
const ROW_GAP: f64 = 200.0;

type Rect = (DVec2, DVec2); // top left, size

fn inside(p: DVec2, (pos, size): Rect) -> bool {
    p.cmpge(pos).all() && p.cmple(pos + size).all()
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.0.cmplt(b.0 + b.1).all() && b.0.cmplt(a.0 + a.1).all()
}

fn rects(items: &[Item]) -> Vec<Rect> {
    items.iter().filter(|it| it.is_frame()).map(|it| (it.pos, it.size)).collect()
}

/// Right of `from`, further until it's free.
fn next_to(frames: &[Rect], from: Rect, size: DVec2) -> DVec2 {
    let mut pos = DVec2::new(from.0.x + from.1.x + GAP, from.0.y);
    while let Some(f) = frames.iter().find(|f| overlap(**f, (pos, size))) {
        pos.x = f.0.x + f.1.x + GAP;
    }
    pos
}

/// Where a click at `p` puts a new frame: in line with the frame it's next to, or around `p`.
fn spot(frames: &[Rect], p: DVec2, new: DVec2) -> DVec2 {
    if let Some(f) = frames.iter().rev().find(|f| inside(p, **f)) {
        return next_to(frames, *f, new);
    }
    let gap = DVec2::new(GAP, ROW_GAP);
    let free = p - new * 0.5;
    let blocked = frames.iter().any(|f| overlap(*f, (free, new)));
    frames
        .iter()
        .flat_map(|(pos, size)| {
            [
                DVec2::new(pos.x + size.x + GAP, pos.y),
                DVec2::new(pos.x, pos.y + size.y + ROW_GAP),
                DVec2::new(pos.x - new.x - GAP, pos.y),
                DVec2::new(pos.x, pos.y - new.y - ROW_GAP),
            ]
        })
        .filter(|at| blocked || inside(p, (*at - gap, new + gap * 2.0)))
        .filter(|at| !frames.iter().any(|f| overlap(*f, (*at, new))))
        .min_by(|a, b| a.distance_squared(free).total_cmp(&b.distance_squared(free)))
        .unwrap_or(free)
}

/// The frames in reading order: row by row, each from left to right.
pub fn in_order(items: &[Item]) -> Vec<&Item> {
    let mut left: Vec<&Item> = items.iter().filter(|it| it.is_frame()).collect();
    left.sort_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
    let mut out = Vec::with_capacity(left.len());
    while let Some(first) = left.first() {
        // A row: whose middle is level with its topmost frame.
        let (id, top, bottom) = (first.id, first.pos.y, first.max().y);
        let (mut row, rest): (Vec<&Item>, Vec<&Item>) =
            left.into_iter().partition(|it| it.id == id || (top..=bottom).contains(&(it.pos.y + it.size.y * 0.5)));
        row.sort_by(|a, b| a.pos.x.total_cmp(&b.pos.x));
        out.extend(row);
        left = rest;
    }
    out
}

/// `ids` and everything that lies on the frames among them (its middle is on the frame, and
/// it isn't much bigger than it).
pub fn with_contents(items: &[Item], ids: &HashSet<ItemId>) -> HashSet<ItemId> {
    let frames: Vec<&Item> = items.iter().filter(|it| it.is_frame()).collect();
    let mut out = ids.clone();
    if !frames.iter().any(|f| ids.contains(&f.id)) {
        return out;
    }
    for it in items.iter().filter(|it| !it.is_frame() && !it.is_comment()) {
        if frame_of(&frames, it).is_some_and(|f| ids.contains(&f)) {
            out.insert(it.id);
        }
    }
    out
}

/// What a selection box from `a` to `b` picks of the items it touches. Plainly: all of them,
/// a frame only when all of it is inside (or what's on it couldn't be selected). Ctrl
/// (`frames_first`): only frames as soon as it touches one, even just its edge.
pub fn box_pick(touched: &[&Item], a: DVec2, b: DVec2, frames_first: bool) -> Vec<ItemId> {
    let frames_only = frames_first && touched.iter().any(|it| it.is_frame());
    touched
        .iter()
        .filter(|it| match (it.is_frame(), frames_only) {
            (true, true) => true,
            (true, false) => it.pos.cmpge(a).all() && it.max().cmple(b).all(),
            (false, only) => !only,
        })
        .map(|it| it.id)
        .collect()
}

/// The frame `it` lies on (its middle is on the frame, and it isn't much bigger than it; a pen
/// line: most of its length is on it). `frames` in draw order.
pub fn frame_of(frames: &[&Item], it: &Item) -> Option<ItemId> {
    if let Some(s) = &it.stroke {
        let pts = s.world(it.pos, it.size);
        let parts: Vec<(DVec2, f64)> = pts.windows(2).map(|w| ((w[0] + w[1]) * 0.5, w[0].distance(w[1]))).collect();
        let all: f64 = parts.iter().map(|p| p.1).sum();
        if all <= 0.0 {
            return pts.first().and_then(|p| frames.iter().rev().find(|f| inside(*p, (f.pos, f.size)))).map(|f| f.id);
        }
        let on = |f: &Item| parts.iter().filter(|p| inside(p.0, (f.pos, f.size))).map(|p| p.1).sum::<f64>();
        return frames.iter().rev().find(|f| on(f) > 0.5 * all).map(|f| f.id);
    }
    let mid = it.pos + it.size * 0.5;
    frames.iter().rev().find(|f| inside(mid, (f.pos, f.size)) && it.size.cmple(f.size * 1.5).all()).map(|f| f.id)
}

/// Frames narrower than this on screen (points) show no name.
pub const NAME_FROM_PT: f64 = 70.0;

impl App {
    pub fn set_frame_tool(&mut self, on: bool) {
        self.tool.frame = on;
        if on {
            self.set_pen(None);
            self.tool.comment = false;
            self.tool.note = false;
            self.commit_edit();
            self.selection.clear();
        }
        self.window.request_redraw();
    }

    /// The frame whose name ("01" above its top left corner, see `ui::draw_frames`) is at a
    /// screen point: pressing it picks the frame, as in Figma.
    pub fn frame_name_at(&self, p: DVec2) -> Option<ItemId> {
        let ppp = self.egui_ctx.pixels_per_point() as f64;
        let at = p / ppp;
        in_order(self.board.items()).iter().rev().find_map(|f| {
            let min = self.camera.world_to_screen(f.pos) / ppp;
            let w = f.size.x * self.camera.zoom / ppp;
            // (The name shows from 70 points wide; it's about 20 wide, 13 high, 8 above.)
            let on = w >= NAME_FROM_PT && (min.x - 3.0..=min.x + 30.0).contains(&at.x) && (min.y - 26.0..=min.y - 3.0).contains(&at.y);
            on.then_some(f.id)
        })
    }

    /// Where the frame tool would put a frame now.
    pub fn frame_spot(&self) -> DVec2 {
        spot(&rects(self.board.items()), self.camera.screen_to_world(self.cursor), self.frame_format().1)
    }

    /// What the frame tool places now: name and size.
    pub fn frame_format(&self) -> (&'static str, DVec2) {
        *RATIOS.get(self.prefs.frame as usize).unwrap_or(&RATIOS[WIDE as usize])
    }

    pub fn place_frame(&mut self) {
        let (pos, size) = (self.frame_spot(), self.frame_format().1);
        self.board.checkpoint();
        let id = self.board.push_item(Item { id: 0, media: SOLID_MEDIA, pos, size, color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None });
        self.selection = HashSet::from([id]);
        self.board.bring_to_front(&self.selection); // (above the other frames, below the rest)
        self.tool.frame = self.mods.shift_key(); // Shift: more of them
    }

    /// How far duplicates of these go: frames to the right, where there's room.
    pub fn duplicate_offset(&self, ids: &HashSet<ItemId>) -> DVec2 {
        let mine: HashSet<ItemId> =
            self.board.items().iter().filter(|it| it.is_frame() && ids.contains(&it.id)).map(|it| it.id).collect();
        match self.board.bounds(Some(&mine)) {
            Some((min, max)) => next_to(&rects(self.board.items()), (min, max - min), max - min) - min,
            None => DVec2::splat(24.0 / self.camera.zoom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: DVec2 = RATIOS[WIDE as usize].1;

    fn item(id: ItemId, media: u64, x: f64, y: f64, size: DVec2) -> Item {
        Item { id, media, pos: DVec2::new(x, y), size, color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None }
    }

    #[test]
    fn frames_line_up() {
        assert_eq!(spot(&[], DVec2::new(1000.0, 1000.0), SIZE), DVec2::new(40.0, 460.0));
        let one = [(DVec2::ZERO, SIZE)];
        // Beside it, under it, and on it.
        assert_eq!(spot(&one, DVec2::new(2100.0, 300.0), SIZE), DVec2::new(1920.0 + GAP, 0.0));
        assert_eq!(spot(&one, DVec2::new(900.0, 1500.0), SIZE), DVec2::new(0.0, 1080.0 + ROW_GAP));
        assert_eq!(spot(&one, DVec2::new(500.0, 500.0), SIZE), DVec2::new(1920.0 + GAP, 0.0));
        // Far away: right there.
        assert_eq!(spot(&one, DVec2::new(9000.0, 9000.0), SIZE), DVec2::new(8040.0, 8460.0));
        let two = [one[0], (DVec2::new(1920.0 + GAP, 0.0), SIZE)];
        assert_eq!(spot(&two, DVec2::new(500.0, 500.0), SIZE), DVec2::new(2.0 * (1920.0 + GAP), 0.0));
        for x in 0..40 {
            for y in 0..40 {
                let at = spot(&two, DVec2::new(x as f64 * 200.0 - 2500.0, y as f64 * 120.0 - 1800.0), SIZE);
                assert!(!two.iter().any(|f| overlap(*f, (at, SIZE))), "{at}");
            }
        }
    }

    #[test]
    fn every_format_finds_room() {
        for (name, size) in RATIOS {
            let (w, h) = name.split_once(':').unwrap();
            assert!((size.x / size.y - w.parse::<f64>().unwrap() / h.parse::<f64>().unwrap()).abs() < 1e-9, "{name}");
            let frames: Vec<Rect> = vec![(DVec2::ZERO, SIZE), (DVec2::new(2040.0, 0.0), RATIOS[0].1)];
            for (x, y) in [(500.0, 500.0), (2100.0, 900.0), (900.0, 1500.0), (-400.0, 300.0), (3300.0, 100.0)] {
                let at = spot(&frames, DVec2::new(x, y), size);
                assert!(!frames.iter().any(|f| overlap(*f, (at, size))), "{name} {at}");
            }
        }
    }

    #[test]
    fn numbers_follow_the_reading_order() {
        let items = [
            item(1, SOLID_MEDIA, 2040.0, 15.0, SIZE), // (a bit lower: still the first row)
            item(2, SOLID_MEDIA, 0.0, 1200.0, SIZE),
            item(3, SOLID_MEDIA, 0.0, 0.0, SIZE),
            item(4, 7, 0.0, 0.0, SIZE),
            item(5, SOLID_MEDIA, 2040.0, 1190.0, SIZE),
        ];
        assert_eq!(in_order(&items).iter().map(|it| it.id).collect::<Vec<_>>(), [3, 1, 2, 5]);
    }

    #[test]
    fn a_big_line_is_on_the_frame_most_of_it_is_on() {
        let frame = item(1, SOLID_MEDIA, 0.0, 0.0, SIZE);
        let line = |pts: &[(f64, f64)]| {
            let pts: Vec<DVec2> = pts.iter().map(|&(x, y)| DVec2::new(x, y)).collect();
            let (pos, size, s) = crate::draw::make(&pts, 4.0, 0.5);
            Item { id: 2, media: SOLID_MEDIA, pos, size, color: [1.0; 3], note: None, crop: None, stroke: Some(std::sync::Arc::new(s)), comment: None, links: None }
        };
        // Much bigger than the frame, but mostly on it.
        let big = line(&[(-2500.0, 500.0), (-2000.0, 500.0), (100.0, 500.0), (1800.0, 300.0), (1800.0, 900.0), (100.0, 900.0), (100.0, 1500.0)]);
        assert_eq!(frame_of(&[&frame], &big), Some(1));
        // Mostly beside it.
        let off = line(&[(-3000.0, 500.0), (-100.0, 500.0), (300.0, 500.0)]);
        assert_eq!(frame_of(&[&frame], &off), None);
    }

    #[test]
    fn ctrl_box_prefers_frames() {
        let small = DVec2::new(200.0, 100.0);
        let items = [item(1, SOLID_MEDIA, 0.0, 0.0, SIZE), item(2, 7, 100.0, 100.0, small), item(3, 7, -500.0, 0.0, small)];
        let all: Vec<&Item> = items.iter().collect();
        // A box over the photo beside it and the frame's left edge.
        let (a, b) = (DVec2::new(-600.0, -50.0), DVec2::new(400.0, 400.0));
        assert_eq!(box_pick(&all, a, b, false), [2, 3]); // (the frame isn't all inside)
        assert_eq!(box_pick(&all, a, b, true), [1]);
        // No frame touched: as usual.
        assert_eq!(box_pick(&all[2..], a, b, true), [3]);
        // All of the frame inside: plain boxes take it too.
        let (a, b) = (DVec2::new(-600.0, -50.0), DVec2::new(2000.0, 1200.0));
        assert_eq!(box_pick(&all, a, b, false), [1, 2, 3]);
    }

    #[test]
    fn frames_carry_what_is_on_them() {
        let small = DVec2::new(200.0, 100.0);
        let items = [
            item(1, SOLID_MEDIA, 0.0, 0.0, SIZE),
            item(2, SOLID_MEDIA, 2040.0, 0.0, SIZE),
            item(3, 7, 100.0, 100.0, small),
            item(4, 7, 2100.0, 100.0, small),
            item(5, 7, 1850.0, 100.0, small), // mostly beside it
            item(6, 7, -2000.0, -1500.0, DVec2::new(6000.0, 4000.0)), // a huge picture around it
        ];
        assert_eq!(with_contents(&items, &HashSet::from([1])), HashSet::from([1, 3]));
        assert_eq!(with_contents(&items, &HashSet::from([4])), HashSet::from([4]));
        assert_eq!(with_contents(&items, &HashSet::from([1, 2])), HashSet::from([1, 2, 3, 4]));
    }
}
