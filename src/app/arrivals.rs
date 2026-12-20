//! Downloads from socials arriving on the board (Illia, 21 Dec: the animation from the
//! "image generation" page). While a download runs, a dark card with drifting dot clouds
//! waits where the media will land. When they're there, the card splits into one card per
//! picture, each growing into that picture's own shape; then each picture, one after the
//! other, fades in from 0 to 100 % on its card and comes into focus from a blur while dots
//! over it fade away. Only on this PC: cards are no board items (never saved, never sent).

use super::*;

/// How long a downloaded picture takes to come into focus (fully there after `SHOW`).
pub(super) const REVEAL: Duration = Duration::from_millis(1800);
const SHOW: f32 = 0.9;
/// Pictures of one download start their reveal this far apart.
pub(super) const REVEAL_STAGGER: Duration = Duration::from_millis(350);
/// The waiting card fades in and out this fast; a picture's card takes `GROW` to take its shape.
const CARD_IN: f32 = 0.4;
const CARD_OUT: f32 = 0.3;
const GROW: f32 = 0.5;
/// The cards' colour: a dark grey, just lighter than the board (#0d0d0d).
const CARD_COLOR: u32 = 0x181818;

/// The card shown while a download runs.
pub(super) struct Waiting {
    job: String,
    owner: u64,
    /// World space.
    min: DVec2,
    size: DVec2,
    born: Instant,
    /// Fading out since (the files are there, or it failed).
    gone: Option<Instant>,
    /// Each card's clouds drift differently.
    seed: f32,
}

/// The card under one arriving picture, in the picture's shape.
pub(super) struct Card {
    id: ItemId,
    owner: u64,
    /// It grows from here (the waiting card, world space), or fades in if None.
    from: Option<(DVec2, DVec2)>,
    born: Instant,
    seed: f32,
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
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

    /// A card for every download of the showing board, gone when its files are there or it failed.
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
            self.waiting.push(Waiting { job, owner, min, size, born: now, gone: None, seed });
        }
        for w in &mut self.waiting {
            // Failed, cancelled, or another board is showing now.
            if w.gone.is_none() && (w.owner != owner || !self.grab.jobs.iter().any(|j| j.id == w.job)) {
                w.gone = Some(now);
            }
        }
        self.waiting.retain(|w| w.gone.is_none_or(|g| g.elapsed().as_secs_f32() < CARD_OUT));
        // A picture's card goes once the picture covers it (or the picture was deleted).
        let cards = std::mem::take(&mut self.cards);
        self.cards = cards
            .into_iter()
            .filter(|c| {
                c.owner != owner
                    || (self.board.get(c.id).is_some()
                        && (self.fade_queue.iter().any(|(q, _)| *q == c.id)
                            || self.reveal_time(c.id).is_some_and(|t| t < SHOW)))
            })
            .collect();
        if !self.waiting.is_empty() || !self.cards.is_empty() {
            self.animating = true;
        }
    }

    /// The download `job` finished: its files go where its card is.
    pub(super) fn waiting_spot(&self, job: &str) -> Option<DVec2> {
        self.waiting.iter().find(|w| w.job == job && w.gone.is_none()).map(|w| w.min + w.size * 0.5)
    }

    /// Its files are on the board: the waiting card splits into a card per picture.
    pub(super) fn landed(&mut self, job: &str, ids: &[ItemId]) {
        let now = Instant::now();
        let from = self.waiting.iter_mut().find(|w| w.job == job).map(|w| {
            w.gone = Some(now);
            (w.min, w.size)
        });
        let owner = self.media.owner;
        for (n, id) in ids.iter().enumerate() {
            let seed = self.new_seed(n + 1);
            self.cards.push(Card { id: *id, owner, from, born: now, seed });
        }
        self.revealing.extend(ids.iter().copied());
    }

    /// The picture's card has its shape: it may start showing.
    pub(super) fn card_ready(&self, id: ItemId) -> bool {
        self.cards.iter().find(|c| c.id == id).is_none_or(|c| c.born.elapsed().as_secs_f32() >= GROW)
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
        self.cards.iter().find(|c| c.id == id).map_or(0.0, |c| c.seed)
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

    /// The card under an arriving picture (`rect` = the picture on screen), drawn before it.
    pub(super) fn arrival_card(&self, id: ItemId, rect: [f32; 4]) -> Option<Instance> {
        let c = self.cards.iter().find(|c| c.id == id && c.owner == self.media.owner)?;
        let age = c.born.elapsed().as_secs_f32();
        let (rect, a) = match c.from {
            Some((min, size)) => {
                let (p, s) = (self.camera.world_to_screen(min), size * self.camera.zoom);
                let from = [p.x as f32, p.y as f32, s.x as f32, s.y as f32];
                let k = ease_out(age / GROW);
                (std::array::from_fn(|i| from[i] + (rect[i] - from[i]) * k), 1.0)
            }
            None => (rect, ease_out(age / CARD_IN)),
        };
        let mut color = rgb_hex(CARD_COLOR, self.linear_output);
        color[3] = a;
        Some(Instance { rect, color, uv: [0.0, 0.0, 1.0, 1.0], fx: [0.0, 1.0, self.cloud_clock() + c.seed, self.dot_spacing()] })
    }

    /// The waiting cards of the showing board.
    pub(super) fn waiting_cards(&self) -> Vec<Instance> {
        let owner = self.media.owner;
        let clock = self.cloud_clock();
        let mut card = rgb_hex(CARD_COLOR, self.linear_output);
        self.waiting
            .iter()
            .filter(|w| w.owner == owner)
            .map(|w| {
                let mut a = ease_out(w.born.elapsed().as_secs_f32() / CARD_IN);
                if let Some(g) = w.gone {
                    a *= 1.0 - (g.elapsed().as_secs_f32() / CARD_OUT).clamp(0.0, 1.0);
                }
                card[3] = a;
                let (p, s) = (self.camera.world_to_screen(w.min), w.size * self.camera.zoom);
                Instance {
                    rect: [p.x as f32, p.y as f32, s.x as f32, s.y as f32],
                    color: card,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    fx: [0.0, 1.0, clock + w.seed, self.dot_spacing()],
                }
            })
            .collect()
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
