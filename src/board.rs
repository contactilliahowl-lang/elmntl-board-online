use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::DVec2;
use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};

pub type ItemId = u64;
pub type MediaId = u64;

/// Media id 0 is reserved for solid-color items: storyboard frames (and the stress test).
pub const SOLID_MEDIA: MediaId = 0;
/// Notes carry their content in `Item::note` instead of a media file.
pub const NOTE_MEDIA: MediaId = MediaId::MAX;
/// Comments (`Item::comment`, see `comments`).
pub const COMMENT_MEDIA: MediaId = MediaId::MAX - 1;

#[derive(Clone, Debug)]
pub struct Item {
    pub id: ItemId,
    pub media: MediaId,
    /// Top-left corner in world space.
    pub pos: DVec2,
    /// Size in world units.
    pub size: DVec2,
    /// Only used for solid items (linear RGB).
    pub color: [f32; 3],
    /// Text content for notes (media == NOTE_MEDIA). Shared, so undo snapshots are cheap.
    pub note: Option<Arc<crate::notes::Note>>,
    /// A cropped photo: the part of the picture that shows, as left, top, right, bottom in
    /// 0..1 of it. `pos` and `size` are those of that part. None = all of it.
    pub crop: Option<[f64; 4]>,
    /// A line drawn with the pen (see `draw`): a solid item, `color` is the ink.
    pub stroke: Option<Arc<crate::draw::Stroke>>,
    /// A comment on an area (media == COMMENT_MEDIA, see `comments`).
    pub comment: Option<Arc<crate::comments::Comment>>,
    /// Web links on a picture (a PDF's slides, see `pdf`): Ctrl+click opens them.
    pub links: Option<crate::pdf::Links>,
}

impl Item {
    pub fn is_comment(&self) -> bool {
        self.comment.is_some()
    }

    pub fn is_note(&self) -> bool {
        self.note.is_some()
    }

    /// A storyboard frame (see `frames`).
    pub fn is_frame(&self) -> bool {
        self.media == SOLID_MEDIA && self.note.is_none() && self.stroke.is_none()
    }
}

impl Item {
    pub fn max(&self) -> DVec2 {
        self.pos + self.size
    }

    /// Where all of the picture would be: top left corner and size.
    pub fn whole(&self) -> (DVec2, DVec2) {
        let [u0, v0, u1, v1] = self.crop.unwrap_or(WHOLE);
        let size = self.size / DVec2::new(u1 - u0, v1 - v0);
        (self.pos - DVec2::new(u0, v0) * size, size)
    }

    /// Crop it: move the sides that `side` names (-1 = left / top, 1 = right / bottom, 0 = not
    /// that way) to `p`. The picture stays where it is, and shows at most all of itself.
    pub fn crop_to(&mut self, side: (i8, i8), p: DVec2) {
        let (origin, full) = self.whole();
        let least = (full * 0.02).min(self.size);
        let (mut min, mut max) = (self.pos, self.max());
        match side.0 {
            -1 => min.x = p.x.min(max.x - least.x).max(origin.x),
            1 => max.x = p.x.max(min.x + least.x).min(origin.x + full.x),
            _ => {}
        }
        match side.1 {
            -1 => min.y = p.y.min(max.y - least.y).max(origin.y),
            1 => max.y = p.y.max(min.y + least.y).min(origin.y + full.y),
            _ => {}
        }
        let (a, b) = ((min - origin) / full, (max - origin) / full);
        (self.pos, self.size) = (min, max - min);
        self.crop = good_crop([a.x, a.y, b.x, b.y]);
    }
}

const WHOLE: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

/// A crop from a file or another app, if it makes sense. None for (nearly) the whole picture.
pub fn good_crop(c: [f64; 4]) -> Option<[f64; 4]> {
    let c = c.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { -1.0 });
    let real = c.iter().all(|v| *v >= 0.0) && c[2] - c[0] > 1e-4 && c[3] - c[1] > 1e-4;
    let whole = c.iter().zip(WHOLE).all(|(a, b)| (a - b).abs() < 1e-6);
    (real && !whole).then_some(c)
}

/// Every app makes new item ids in its own range (`tag << 40`, `tag` = a random number kept in
/// the profile), so boards edited by several people (online, or offline copies pushed later)
/// never get two items with the same id. Ids are saved in the board file.
static ID_BASE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const RANGE: u64 = 1 << 40;

pub fn set_id_tag(tag: u64) {
    ID_BASE.store(tag << 40, std::sync::atomic::Ordering::Relaxed);
}

fn id_base() -> u64 {
    ID_BASE.load(std::sync::atomic::Ordering::Relaxed)
}

type Entry = GeomWithData<Rectangle<[f64; 2]>, ItemId>;

const UNDO_LIMIT: usize = 200;

/// All items on the board, in draw order (last = on top).
///
/// Undo works by snapshotting the item list before each edit. Items are tiny
/// (no pixel data, media is shared by id), so even 10k items is ~0.5 MB per step.
pub struct Board {
    items: Vec<Item>,
    index: HashMap<ItemId, usize>,
    tree: RTree<Entry>,
    /// Item list order/membership changed -> id index must be rebuilt.
    index_dirty: bool,
    /// Some item geometry changed -> R-tree must be rebuilt before the next spatial query.
    tree_dirty: bool,
    next_id: ItemId,
    undo: Vec<Vec<Item>>,
    redo: Vec<Vec<Item>>,
    /// Bumped on every edit; compared with the saved revision to show unsaved changes.
    pub revision: u64,
    /// Bumped whenever items may have changed at all, also during a drag (live boards save
    /// their copy by it).
    pub edits: u64,
}

impl Board {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            index: HashMap::new(),
            tree: RTree::new(),
            index_dirty: false,
            tree_dirty: false,
            next_id: id_base().max(1),
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            edits: 0,
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn refresh_index(&mut self) {
        if self.index_dirty {
            self.index = self.items.iter().enumerate().map(|(i, it)| (it.id, i)).collect();
            self.index_dirty = false;
        }
    }

    /// Rebuild the spatial index if anything moved. Cheap lookups (get/get_mut) never
    /// trigger this, so editing 1000 items costs one rebuild, not 1000.
    fn refresh(&mut self) {
        self.refresh_index();
        if !self.tree_dirty {
            return;
        }
        let entries: Vec<Entry> = self
            .items
            .iter()
            .filter(|it| !it.is_comment()) // (never hit, selected or snapped to)
            .map(|it| {
                let max = it.max();
                GeomWithData::new(Rectangle::from_corners([it.pos.x, it.pos.y], [max.x, max.y]), it.id)
            })
            .collect();
        self.tree = RTree::bulk_load(entries);
        self.tree_dirty = false;
    }

    fn mark_structure_changed(&mut self) {
        self.index_dirty = true;
        self.tree_dirty = true;
        self.edits += 1;
    }

    pub fn get(&mut self, id: ItemId) -> Option<&Item> {
        self.refresh_index();
        let i = *self.index.get(&id)?;
        self.items.get(i)
    }

    pub fn get_mut(&mut self, id: ItemId) -> Option<&mut Item> {
        self.refresh_index();
        let i = *self.index.get(&id)?;
        self.tree_dirty = true;
        self.edits += 1;
        self.items.get_mut(i)
    }

    /// Mutate every item using a given media (used when real image size becomes known).
    pub fn for_media_mut(&mut self, media: MediaId, mut f: impl FnMut(&mut Item)) {
        for it in self.items.iter_mut().filter(|it| it.media == media) {
            f(it);
            self.tree_dirty = true;
            self.edits += 1;
        }
        for snapshot in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            for it in snapshot.iter_mut().filter(|it| it.media == media) {
                f(it);
            }
        }
    }

    pub fn new_item(&mut self, media: MediaId, pos: DVec2, size: DVec2) -> ItemId {
        self.push_item(Item { id: 0, media, pos, size, color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None })
    }

    /// Append an item on top (assigns a fresh id). O(1): the index is updated in place.
    pub fn push_item(&mut self, mut item: Item) -> ItemId {
        self.refresh_index();
        item.id = self.next_id;
        self.next_id += 1;
        let id = item.id;
        self.index.insert(id, self.items.len());
        self.items.push(item);
        self.tree_dirty = true;
        self.edits += 1;
        id
    }

    /// Add an item keeping its id (loading a board, online changes). A fresh id if it has
    /// none or the id is taken.
    pub fn insert_with_id(&mut self, item: Item) -> ItemId {
        self.refresh_index();
        if item.id == 0 || self.index.contains_key(&item.id) {
            return self.push_item(item);
        }
        let id = item.id;
        self.bump_next(id);
        self.index.insert(id, self.items.len());
        self.items.push(item);
        self.tree_dirty = true;
        self.edits += 1;
        id
    }

    /// Never hand out an id that's already used in our own range.
    fn bump_next(&mut self, id: ItemId) {
        let base = id_base().max(1);
        if id >= base && id < base + RANGE && id >= self.next_id {
            self.next_id = id + 1;
        }
    }

    /// (With them their comments.)
    pub fn remove(&mut self, ids: &HashSet<ItemId>) {
        let comments = crate::comments::owned_by(&self.items, ids);
        self.items.retain(|it| !ids.contains(&it.id) && !comments.contains(&it.id));
        self.mark_structure_changed();
    }

    /// Call before any edit so it can be undone.
    pub fn checkpoint(&mut self) {
        self.revision += 1;
        self.undo.push(self.items.clone());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(prev) => {
                self.revision += 1;
                self.redo.push(std::mem::replace(&mut self.items, prev));
                self.mark_structure_changed();
                true
            }
            None => false,
        }
    }

    /// These files don't exist any more: undo and redo never bring back an item that shows one.
    pub fn forget_media(&mut self, gone: &HashSet<MediaId>) {
        if gone.is_empty() {
            return;
        }
        for snap in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            snap.retain(|it| !gone.contains(&it.media));
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.revision += 1;
                self.undo.push(std::mem::replace(&mut self.items, next));
                self.mark_structure_changed();
                true
            }
            None => false,
        }
    }

    /// Everything bigger or smaller by `s` around `anchor`: positions and sizes alike, so the
    /// gaps and proportions stay and nothing comes to overlap. (Notes, drawings and comments are
    /// drawn from their box, so they follow.) Call `checkpoint` first.
    pub fn scale_all(&mut self, anchor: DVec2, s: f64) {
        for it in &mut self.items {
            it.pos = anchor + (it.pos - anchor) * s;
            it.size *= s;
        }
        self.tree_dirty = true;
        self.edits += 1;
    }

    /// Mark the board as changed without an undo step (e.g. pausing a video).
    pub fn touch(&mut self) {
        self.revision += 1;
    }

    /// Topmost item under a world point. A stroke only near its line (`tol` away at most).
    pub fn hit_test(&mut self, p: DVec2, tol: f64) -> Option<ItemId> {
        self.refresh();
        let on_line = |id: &ItemId| {
            let it = self.index.get(id).and_then(|i| self.items.get(*i));
            it.is_none_or(|it| it.stroke.as_ref().is_none_or(|s| crate::draw::edge_distance(it, s, p) <= tol))
        };
        self.tree
            .locate_all_at_point(&[p.x, p.y])
            .map(|e| e.data)
            .filter(on_line)
            .max_by_key(|id| self.index.get(id).copied().unwrap_or(0))
    }

    /// Items intersecting a world rectangle, in draw order.
    pub fn query_rect(&mut self, min: DVec2, max: DVec2) -> Vec<ItemId> {
        self.refresh();
        let env = AABB::from_corners([min.x, min.y], [max.x, max.y]);
        let mut hits: Vec<(usize, ItemId)> = self
            .tree
            .locate_in_envelope_intersecting(&env)
            .map(|e| (self.index.get(&e.data).copied().unwrap_or(0), e.data))
            .collect();
        hits.sort_unstable_by_key(|(i, _)| *i);
        hits.into_iter().map(|(_, id)| id).collect()
    }

    /// On top of everything. Frames: on top of the other frames, they stay below the rest.
    pub fn bring_to_front(&mut self, ids: &HashSet<ItemId>) {
        self.reorder(|it| (!it.is_frame(), ids.contains(&it.id)));
    }

    /// Below everything but the frames. Frames: below the other frames.
    pub fn send_to_back(&mut self, ids: &HashSet<ItemId>) {
        self.reorder(|it| (!it.is_frame(), !ids.contains(&it.id)));
    }

    fn reorder(&mut self, key: impl Fn(&Item) -> (bool, bool)) {
        if !self.items.is_sorted_by_key(&key) {
            self.items.sort_by_key(key); // (keeps the order among equals)
            self.mark_structure_changed();
        }
    }

    /// Bounding box of the given items, or of everything when `ids` is None.
    pub fn bounds(&self, ids: Option<&HashSet<ItemId>>) -> Option<(DVec2, DVec2)> {
        let mut it = self.items.iter().filter(|it| ids.is_none_or(|s| s.contains(&it.id)));
        let first = it.next()?;
        let (mut min, mut max) = (first.pos, first.max());
        for item in it {
            min = min.min(item.pos);
            max = max.max(item.max());
        }
        Some((min, max))
    }

    /// Apply changes made by someone else on an online board: items are added/updated
    /// with their own ids, removed, or re-ordered. The undo history is patched the same
    /// way, so undoing your own steps never brings back or erases a teammate's work.
    pub fn apply_remote(&mut self, upserts: Vec<Item>, removes: &HashSet<ItemId>, order: Option<&[ItemId]>) {
        fn patch(list: &mut Vec<Item>, upserts: &[Item], removes: &HashSet<ItemId>, order: Option<&[ItemId]>) {
            if !removes.is_empty() {
                list.retain(|it| !removes.contains(&it.id));
            }
            for u in upserts {
                match list.iter_mut().find(|it| it.id == u.id) {
                    Some(it) => *it = u.clone(),
                    None => list.push(u.clone()),
                }
            }
            if let Some(order) = order {
                let rank: HashMap<ItemId, usize> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
                // Items the order doesn't know (added meanwhile) stay on top, in their order.
                list.sort_by_key(|it| rank.get(&it.id).copied().unwrap_or(usize::MAX));
            }
        }
        patch(&mut self.items, &upserts, removes, order);
        for snap in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            patch(snap, &upserts, removes, order);
        }
        for u in &upserts {
            self.bump_next(u.id);
        }
        self.revision += 1;
        self.mark_structure_changed();
    }

    pub fn contains_id(&mut self, id: ItemId) -> bool {
        self.refresh_index();
        self.index.contains_key(&id)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn scale_all_keeps_gaps_in_proportion() {
        let mut b = Board::new();
        let a = b.new_item(1, DVec2::new(0.0, 0.0), DVec2::new(100.0, 50.0));
        let c = b.new_item(2, DVec2::new(110.0, 0.0), DVec2::new(40.0, 40.0));
        b.checkpoint();
        b.scale_all(DVec2::new(50.0, 25.0), 10.0);
        let (ia, ic) = (b.get(a).unwrap().clone(), b.get(c).unwrap().clone());
        assert_eq!(ia.size, DVec2::new(1000.0, 500.0));
        assert_eq!(ic.size, DVec2::new(400.0, 400.0));
        // The 10-unit gap is now 100: still apart, same proportions.
        assert!((ic.pos.x - ia.max().x - 100.0).abs() < 1e-9);
        assert_eq!(ia.pos, DVec2::new(-450.0, -225.0));
        assert!(b.undo());
        assert_eq!(b.get(a).unwrap().size, DVec2::new(100.0, 50.0));
    }

    use super::*;

    #[test]
    fn crop_keeps_the_picture_in_place() {
        let mut b = Board::new();
        let id = b.new_item(1, DVec2::new(100.0, 200.0), DVec2::new(400.0, 300.0));
        let mut it = b.get(id).unwrap().clone();
        let whole = it.whole();
        it.crop_to((-1, 0), DVec2::new(200.0, 0.0)); // left side
        assert_eq!((it.pos, it.size), (DVec2::new(200.0, 200.0), DVec2::new(300.0, 300.0)));
        assert_eq!(it.crop, Some([0.25, 0.0, 1.0, 1.0]));
        it.crop_to((1, 1), DVec2::new(400.0, 350.0)); // bottom right corner
        assert_eq!(it.crop, Some([0.25, 0.0, 0.75, 0.5]));
        assert_eq!(it.whole(), whole);
        // Moved and scaled: the same part shows.
        (it.pos, it.size) = (it.pos * 2.0, it.size * 2.0);
        assert_eq!(it.whole(), (whole.0 * 2.0, whole.1 * 2.0));
        // Past the other side: a sliver stays. Outwards: only as far as the picture goes.
        it.crop_to((1, 0), DVec2::new(-9999.0, 0.0));
        assert!((it.size.x - 16.0).abs() < 1e-9, "{:?}", it.size);
        it.crop_to((1, 1), DVec2::splat(9999.0));
        it.crop_to((-1, -1), DVec2::splat(-9999.0));
        assert_eq!(it.crop, None);
        assert!((it.pos - whole.0 * 2.0).length() < 1e-9 && (it.size - whole.1 * 2.0).length() < 1e-9);
        assert_eq!(good_crop([0.5, 0.0, 0.5, 1.0]), None);
        assert_eq!(good_crop([f64::NAN, 0.0, 0.5, 1.0]), None);
    }

    #[test]
    fn front_keeps_their_order() {
        let mut b = Board::new();
        let ids: Vec<ItemId> = (0..4).map(|_| b.new_item(1, DVec2::ZERO, DVec2::ONE)).collect();
        let order = |b: &Board| b.items().iter().map(|it| it.id).collect::<Vec<_>>();
        b.bring_to_front(&HashSet::from([ids[2], ids[0]]));
        assert_eq!(order(&b), [ids[1], ids[3], ids[0], ids[2]]);
        let edits = b.edits;
        b.bring_to_front(&HashSet::from([ids[2]]));
        assert_eq!(b.edits, edits, "nothing to do");
    }

    #[test]
    fn undo_skips_files_that_are_gone() {
        let mut b = Board::new();
        let one = b.new_item(1, DVec2::ZERO, DVec2::ONE);
        let two = b.new_item(2, DVec2::ZERO, DVec2::ONE);
        b.checkpoint();
        b.remove(&HashSet::from([one, two]));
        b.forget_media(&HashSet::from([1]));
        assert!(b.undo());
        assert_eq!(b.items().iter().map(|it| it.id).collect::<Vec<_>>(), [two]);
    }
}
