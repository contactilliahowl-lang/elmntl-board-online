use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::DVec2;
use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};

pub type ItemId = u64;
pub type MediaId = u64;

/// Media id 0 is reserved for solid-color items (used by the stress test).
pub const SOLID_MEDIA: MediaId = 0;
/// Notes carry their content in `Item::note` instead of a media file.
pub const NOTE_MEDIA: MediaId = MediaId::MAX;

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
}

impl Item {
    pub fn is_note(&self) -> bool {
        self.note.is_some()
    }
}

impl Item {
    pub fn max(&self) -> DVec2 {
        self.pos + self.size
    }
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
        self.push_item(Item { id: 0, media, pos, size, color: [1.0; 3], note: None })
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

    pub fn remove(&mut self, ids: &HashSet<ItemId>) {
        self.items.retain(|it| !ids.contains(&it.id));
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

    /// Mark the board as changed without an undo step (e.g. pausing a video).
    pub fn touch(&mut self) {
        self.revision += 1;
    }

    /// Topmost item under a world point.
    pub fn hit_test(&mut self, p: DVec2) -> Option<ItemId> {
        self.refresh();
        self.tree
            .locate_all_at_point(&[p.x, p.y])
            .map(|e| e.data)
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

    pub fn bring_to_front(&mut self, ids: &HashSet<ItemId>) {
        let (sel, mut rest): (Vec<Item>, Vec<Item>) = self.items.drain(..).partition(|it| ids.contains(&it.id));
        rest.extend(sel);
        self.items = rest;
        self.mark_structure_changed();
    }

    pub fn send_to_back(&mut self, ids: &HashSet<ItemId>) {
        let (mut sel, rest): (Vec<Item>, Vec<Item>) = self.items.drain(..).partition(|it| ids.contains(&it.id));
        sel.extend(rest);
        self.items = sel;
        self.mark_structure_changed();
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
    use super::*;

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
