//! Downloads from socials arriving on the board (Illia, 21 Dec: the animation from the
//! "image generation" page): while a download runs, a dark card with drifting dot clouds
//! waits where the media will land; when they're there, each fades in from 0 to 100 % and
//! comes into focus from a blur while dots over it fade away. Only on this PC: the card is
//! no board item (never saved, never sent to teammates).

use super::*;

/// How long a downloaded picture takes to come into focus (fully there after `SHOW`).
pub(super) const REVEAL: Duration = Duration::from_millis(1800);
const SHOW: f32 = 0.9;
/// The waiting card fades in and out this fast.
const CARD_IN: f32 = 0.4;
const CARD_OUT: f32 = 0.5;
/// The waiting card's colour (from the design page: #262626 on a near-black page).
const CARD_COLOR: u32 = 0x262626;

/// The card shown while a download runs.
pub(super) struct Waiting {
    job: String,
    owner: u64,
    /// World space.
    pub(super) min: DVec2,
    pub(super) size: DVec2,
    born: Instant,
    /// The files are on the board: these items (the card goes once they start showing).
    landed: Option<Vec<ItemId>>,
    /// Fading out since.
    gone: Option<Instant>,
    /// Each card's clouds drift differently.
    seed: f32,
}

impl Waiting {
    pub(super) fn centre(&self) -> DVec2 {
        self.min + self.size * 0.5
    }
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

    /// A card for every download of the showing board, gone when its files show or it failed.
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
            let seed = (self.waiting.len() as f32 * 37.3 + self.start.elapsed().subsec_millis() as f32 * 0.1) % 100.0;
            self.waiting.push(Waiting { job, owner, min, size, born: now, landed: None, gone: None, seed });
        }
        for w in &mut self.waiting {
            if w.gone.is_some() {
                continue;
            }
            let leave = match &w.landed {
                // Its items have started to show (or were deleted meanwhile).
                Some(ids) => ids.iter().all(|id| !self.fade_queue.iter().any(|(q, _)| q == id)),
                // Failed, cancelled, or another board is showing now.
                None => w.owner != owner || !self.grab.jobs.iter().any(|j| j.id == w.job),
            };
            if leave {
                w.gone = Some(now);
            }
        }
        self.waiting.retain(|w| w.gone.is_none_or(|g| g.elapsed().as_secs_f32() < CARD_OUT));
        if !self.waiting.is_empty() {
            self.animating = true;
        }
    }

    /// The download `job` finished: its files go where its card is. Returns that spot.
    pub(super) fn waiting_spot(&self, job: &str) -> Option<DVec2> {
        self.waiting.iter().find(|w| w.job == job && w.gone.is_none()).map(Waiting::centre)
    }

    pub(super) fn landed(&mut self, job: &str, ids: &[ItemId]) {
        self.revealing.extend(ids.iter().copied());
        if let Some(w) = self.waiting.iter_mut().find(|w| w.job == job) {
            w.landed = Some(ids.to_vec());
        }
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

    /// Dots over a revealing item, drawn right after it.
    pub(super) fn reveal_dots(&self, rect: [f32; 4], strength: f32) -> Instance {
        Instance {
            rect,
            color: [1.0, 1.0, 1.0, strength],
            uv: [0.0, 0.0, 1.0, 1.0],
            fx: [0.0, 2.0, self.cloud_clock(), self.dot_spacing()],
        }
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
