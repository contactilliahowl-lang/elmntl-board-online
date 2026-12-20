//! Downloads from socials arriving on the board (Illia, 21 Dec: the animation from the
//! "image generation" page). While a download runs, a dark card with drifting dot clouds
//! waits where the media will land. As soon as the helper knows how many files are coming
//! and their shapes (from the post, before they're downloaded), the card splits into one card
//! per file, each growing into its own shape and place ("firstly it must analyze how many
//! images are coming and prep anim"). When the files are there, each lands in its card and,
//! one after the other, fades in from 0 to 100 % and comes into focus from a blur while dots
//! over it fade away. Only on this PC: cards are no board items (never saved, never sent).

use super::*;

/// How long a downloaded picture takes to come into focus (fully there after `SHOW`).
pub(super) const REVEAL: Duration = Duration::from_millis(1800);
const SHOW: f32 = 0.9;
/// Pictures of one download start their reveal this far apart.
pub(super) const REVEAL_STAGGER: Duration = Duration::from_millis(350);
/// Cards fade in and out this fast, and take `GROW` to move into a new shape.
const CARD_IN: f32 = 0.4;
const CARD_OUT: f32 = 0.3;
const GROW: f32 = 0.6;
/// The cards' colour: a dark grey, just lighter than the board (#0d0d0d).
const CARD_COLOR: u32 = 0x181818;

/// Where the files of a download will go (world space), made from their shapes.
#[derive(Clone)]
pub(super) struct Plan {
    pub(super) slots: Vec<(DVec2, DVec2)>,
    /// The grid they're in (top-left, cell height, gap), for several files.
    pub(super) grid: Option<(DVec2, f64, f64)>,
}

/// The card shown while a download runs, until it knows what's coming.
pub(super) struct Waiting {
    job: String,
    owner: u64,
    /// World space.
    min: DVec2,
    size: DVec2,
    /// The zoom when it appeared: its plan keeps that scale.
    zoom: f64,
    born: Instant,
    /// Split into a card per file since (it fades out under them).
    split: Option<Instant>,
    /// The download ended (files there, or it failed).
    gone: Option<Instant>,
    seed: f32,
    /// The shapes `plan` was made for.
    shapes: Vec<DVec2>,
    plan: Option<Plan>,
}

/// The card of one file that's coming, in its shape and place; under the picture once it's there.
pub(super) struct Card {
    job: String,
    owner: u64,
    n: usize,
    /// It moves from here to `to` (world space), starting at `moved`. None = it fades in.
    from: Option<(DVec2, DVec2)>,
    to: (DVec2, DVec2),
    moved: Instant,
    item: Option<ItemId>,
    born: Instant,
    gone: Option<Instant>,
    seed: f32,
}

impl Card {
    fn moving(&self) -> f32 {
        ease_out(self.moved.elapsed().as_secs_f32() / GROW)
    }

    /// Where it is now, world space.
    fn rect(&self) -> (DVec2, DVec2) {
        match self.from {
            Some(from) => {
                let k = self.moving() as f64;
                (from.0.lerp(self.to.0, k), from.1.lerp(self.to.1, k))
            }
            None => self.to,
        }
    }

    fn alpha(&self) -> f32 {
        let mut a = if self.from.is_none() { ease_out(self.born.elapsed().as_secs_f32() / CARD_IN) } else { 1.0 };
        if let Some(g) = self.gone {
            a *= 1.0 - (g.elapsed().as_secs_f32() / CARD_OUT).clamp(0.0, 1.0);
        }
        a
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

fn faded(since: Option<Instant>) -> f32 {
    since.map_or(1.0, |g| 1.0 - (g.elapsed().as_secs_f32() / CARD_OUT).clamp(0.0, 1.0))
}

impl App {
    /// Seconds for the clouds' motion (kept small, so it stays exact in f32).
    fn cloud_clock(&self) -> f32 {
        (self.start.elapsed().as_secs_f64() % 3600.0) as f32
    }

    /// Dot spacing on screen: 6 pixels at 100 % Windows scaling.
    fn dot_spacing(&self) -> f32 {
        6.0 * self.window.scale_factor() as f32
    }

    fn new_seed(&self, n: usize) -> f32 {
        (n as f32 * 37.3 + self.start.elapsed().subsec_millis() as f32 * 0.1) % 100.0
    }

    /// Where files of these shapes go around `centre`: the same places the import would pick.
    fn make_plan(&mut self, shapes: &[DVec2], centre: DVec2, zoom: f64) -> Plan {
        // Not known yet: like the others (or square).
        let known = shapes.iter().copied().find(|s| s.x > 0.0 && s.y > 0.0).unwrap_or(DVec2::splat(1080.0));
        let sizes: Vec<DVec2> = shapes.iter().map(|s| if s.x > 0.0 && s.y > 0.0 { *s } else { known }).collect();
        let gap = 24.0 / zoom;
        let (mut slots, mut grid) = if sizes.len() == 1 {
            let max_side = self.camera.viewport.min_element() * 0.6 / zoom;
            let size = sizes[0] * (max_side / sizes[0].max_element()).min(1.0);
            (vec![(centre - size * 0.5, size)], None)
        } else {
            let (cell_h, cell_gap) = (240.0 / zoom, 12.0 / zoom);
            let origin = centre - grid_block(&sizes, cell_h, cell_gap) * 0.5;
            (layout_grid_at(&sizes, origin, cell_h, cell_gap), Some((origin, cell_h, cell_gap)))
        };
        if let Some((min, max)) = slots.iter().map(|(p, s)| (*p, *p + *s)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) {
            let shift = free_spot(&mut self.board, min, max, gap);
            for (p, _) in &mut slots {
                *p += shift;
            }
            if let Some(g) = grid.as_mut() {
                g.0 += shift;
            }
            // All of them in view (zoom out, never in).
            let (min, max) = (min + shift, max + shift);
            let (vmin, vmax) = self.camera.visible_world();
            if min.x < vmin.x || min.y < vmin.y || max.x > vmax.x || max.y > vmax.y {
                let z = self.camera.zoom;
                self.camera.fit(min.min(vmin), max.max(vmax), 0.04);
                self.camera.zoom = self.camera.zoom.min(z);
            }
        }
        Plan { slots, grid }
    }

    /// A card for every download of the showing board; split into a card per file as soon as
    /// their number and shapes are known; gone when the files are there or it failed.
    pub(super) fn update_waiting(&mut self) {
        let now = Instant::now();
        let owner = self.media.owner;
        let new: Vec<(String, DVec2)> = self
            .grab
            .jobs
            .iter()
            .filter(|j| j.owner == owner && !self.waiting.iter().any(|w| w.job == j.id))
            .map(|j| (j.id.clone(), j.anchor))
            .collect();
        for (job, anchor) in new {
            let zoom = self.camera.zoom;
            let h = self.camera.viewport.y * 0.35 / zoom;
            let size = DVec2::new(h * 1.5, h);
            let mut min = anchor - size * 0.5;
            let gap = 24.0 / zoom;
            min += free_spot(&mut self.board, min, min + size, gap);
            // Not on top of another waiting card either.
            while self.waiting.iter().any(|w| {
                w.gone.is_none() && min.x < w.min.x + w.size.x + gap && w.min.x < min.x + size.x + gap
                    && min.y < w.min.y + w.size.y + gap && w.min.y < min.y + size.y + gap
            }) {
                min.x += size.x + gap;
            }
            let seed = self.new_seed(self.waiting.len());
            self.waiting.push(Waiting {
                job,
                owner,
                min,
                size,
                zoom,
                born: now,
                split: None,
                gone: None,
                seed,
                shapes: Vec::new(),
                plan: None,
            });
        }

        // What's coming is known (or changed): a card per file, in its shape and place.
        for i in 0..self.waiting.len() {
            let w = &self.waiting[i];
            if w.gone.is_some() || w.owner != owner {
                continue;
            }
            let Some(job) = self.grab.jobs.iter().find(|j| j.id == w.job) else { continue };
            if job.shapes.is_empty() || job.shapes == w.shapes {
                continue;
            }
            let shapes = job.shapes.clone();
            let (centre, zoom, from, name) = (w.min + w.size * 0.5, w.zoom, (w.min, w.size), w.job.clone());
            let plan = self.make_plan(&shapes, centre, zoom);
            for (n, slot) in plan.slots.iter().enumerate() {
                if let Some(c) = self.cards.iter_mut().find(|c| c.job == name && c.n == n && c.gone.is_none()) {
                    c.from = Some(c.rect());
                    c.to = *slot;
                    c.moved = now;
                } else {
                    let seed = self.new_seed(n + 1);
                    self.cards.push(Card { job: name.clone(), owner, n, from: Some(from), to: *slot, moved: now, item: None, born: now, gone: None, seed });
                }
            }
            for c in self.cards.iter_mut().filter(|c| c.job == name && c.n >= plan.slots.len() && c.gone.is_none()) {
                c.gone = Some(now);
            }
            let w = &mut self.waiting[i];
            w.split.get_or_insert(now);
            w.shapes = shapes;
            w.plan = Some(plan);
        }

        for w in &mut self.waiting {
            // Done, failed, cancelled, or another board is showing now.
            if w.gone.is_none() && (w.owner != owner || !self.grab.jobs.iter().any(|j| j.id == w.job)) {
                w.gone = Some(now);
            }
        }
        self.waiting.retain(|w| w.gone.is_none_or(|g| g.elapsed().as_secs_f32() < CARD_OUT));

        let leaving: Vec<usize> = (0..self.cards.len())
            .filter(|&i| {
                let c = &self.cards[i];
                c.gone.is_none()
                    && match c.item {
                        // The picture covers it now (or was deleted).
                        Some(id) => self.board.get(id).is_none() || self.reveal_time(id).is_some_and(|t| t >= SHOW),
                        // Its download failed or another board is showing.
                        None => c.owner != owner || !self.grab.jobs.iter().any(|j| j.id == c.job),
                    }
            })
            .collect();
        for i in leaving {
            self.cards[i].gone = Some(now);
        }
        self.cards.retain(|c| c.gone.is_none_or(|g| g.elapsed().as_secs_f32() < CARD_OUT));
        if !self.waiting.is_empty() || !self.cards.is_empty() {
            self.animating = true;
        }
    }

    /// The download `job` finished: where its files go (its card's centre, and the planned
    /// places if what came matches what was announced).
    pub(super) fn waiting_spot(&self, job: &str) -> Option<(DVec2, Option<Plan>)> {
        self.waiting.iter().find(|w| w.job == job && w.gone.is_none()).map(|w| (w.min + w.size * 0.5, w.plan.clone()))
    }

    /// Its files are on the board: each lands in its card (new cards for any not announced).
    pub(super) fn landed(&mut self, job: &str, ids: &[ItemId]) {
        let now = Instant::now();
        let owner = self.media.owner;
        let start = self.waiting.iter().find(|w| w.job == job).map(|w| (w.min, w.size));
        for (n, id) in ids.iter().enumerate() {
            let Some(it) = self.board.get(*id) else { continue };
            let to = (it.pos, it.size);
            if let Some(c) = self.cards.iter_mut().find(|c| c.job == job && c.n == n && c.gone.is_none()) {
                c.from = Some(c.rect());
                c.to = to;
                c.moved = now;
                c.item = Some(*id);
            } else {
                let seed = self.new_seed(n + 1);
                self.cards.push(Card { job: job.to_string(), owner, n, from: start, to, moved: now, item: Some(*id), born: now, gone: None, seed });
            }
        }
        for c in self.cards.iter_mut().filter(|c| c.job == job && c.item.is_none()) {
            c.gone.get_or_insert(now);
        }
        if let Some(w) = self.waiting.iter_mut().find(|w| w.job == job) {
            w.gone.get_or_insert(now);
        }
        self.revealing.extend(ids.iter().copied());
    }

    /// The picture's card has its shape and place: it may start showing.
    pub(super) fn card_ready(&self, id: ItemId) -> bool {
        self.cards.iter().find(|c| c.item == Some(id)).is_none_or(|c| c.moving() >= 1.0)
    }

    /// How a downloaded item looks `t` seconds into its reveal: opacity, blur in pixels (for
    /// a picture `short` pixels across its short side), and the strength of the dots over it.
    pub(super) fn reveal_look(t: f32, short: f32) -> (f32, f32, f32) {
        let u = (t / REVEAL.as_secs_f32()).clamp(0.0, 1.0);
        let alpha = ease_out(t / SHOW);
        let blur = (short * 0.1).clamp(0.0, 36.0) * (1.0 - u).powf(1.6);
        let dots = 1.0 - smooth(0.2, 0.8, u);
        (alpha, blur, dots)
    }

    /// The item is in its reveal: seconds since it started (None = not revealing).
    pub(super) fn reveal_time(&self, id: ItemId) -> Option<f32> {
        if !self.revealing.contains(&id) {
            return None;
        }
        let start = self.fade_start.get(&id)?;
        Some(Instant::now().saturating_duration_since(*start).as_secs_f32())
    }

    fn card_seed(&self, id: ItemId) -> f32 {
        self.cards.iter().find(|c| c.item == Some(id)).map_or(0.0, |c| c.seed)
    }

    /// Dots over a revealing item, drawn right after it (the same clouds as on its card).
    pub(super) fn reveal_dots(&self, id: ItemId, rect: [f32; 4], strength: f32) -> Instance {
        Instance {
            rect,
            color: [1.0, 1.0, 1.0, strength],
            uv: [0.0, 0.0, 1.0, 1.0],
            fx: [0.0, 2.0, self.cloud_clock() + self.card_seed(id), self.dot_spacing()],
        }
    }

    fn card_instance(&self, rect: [f32; 4], alpha: f32, seed: f32) -> Instance {
        let mut color = rgb_hex(CARD_COLOR, self.linear_output);
        color[3] = alpha;
        Instance { rect, color, uv: [0.0, 0.0, 1.0, 1.0], fx: [0.0, 1.0, self.cloud_clock() + seed, self.dot_spacing()] }
    }

    fn screen_rect(&self, (min, size): (DVec2, DVec2)) -> [f32; 4] {
        let (p, s) = (self.camera.world_to_screen(min), size * self.camera.zoom);
        [p.x as f32, p.y as f32, s.x as f32, s.y as f32]
    }

    /// The card under an arrived picture (`rect` = the picture on screen), drawn before it.
    pub(super) fn arrival_card(&self, id: ItemId, rect: [f32; 4]) -> Option<Instance> {
        let c = self.cards.iter().find(|c| c.item == Some(id) && c.owner == self.media.owner)?;
        let rect = match c.from {
            Some(from) => {
                let from = self.screen_rect(from);
                let k = c.moving();
                std::array::from_fn(|i| from[i] + (rect[i] - from[i]) * k)
            }
            None => rect,
        };
        Some(self.card_instance(rect, c.alpha(), c.seed))
    }

    /// The waiting cards of the showing board, and the cards of files still coming.
    pub(super) fn waiting_cards(&self) -> Vec<Instance> {
        let owner = self.media.owner;
        let mut out: Vec<Instance> = self
            .waiting
            .iter()
            .filter(|w| w.owner == owner)
            .map(|w| {
                let a = ease_out(w.born.elapsed().as_secs_f32() / CARD_IN) * faded(w.split.or(w.gone));
                self.card_instance(self.screen_rect((w.min, w.size)), a, w.seed)
            })
            .collect();
        for c in self.cards.iter().filter(|c| c.owner == owner && c.item.is_none()) {
            out.push(self.card_instance(self.screen_rect(c.rect()), c.alpha(), c.seed));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_goes_from_hidden_and_blurred_to_sharp() {
        let (a, blur, dots) = App::reveal_look(0.0, 400.0);
        assert_eq!(a, 0.0);
        assert!(blur > 30.0);
        assert_eq!(dots, 1.0);
        let (a, blur, dots) = App::reveal_look(REVEAL.as_secs_f32(), 400.0);
        assert_eq!(a, 1.0);
        assert_eq!(blur, 0.0);
        assert_eq!(dots, 0.0);
        // Fully there before it's fully sharp.
        assert_eq!(App::reveal_look(SHOW, 400.0).0, 1.0);
        assert!(App::reveal_look(SHOW, 400.0).1 > 0.0);
    }
}
