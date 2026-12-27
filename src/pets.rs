//! Pets: a little animal that runs after someone's cursor on the board (Preferences > Profile).
//! Everyone sees everyone's, your own too. Only its name goes over the network (`proto::Look`);
//! the pictures are in the app (assets/pets, made by scripts/make_pets.py).
//!
//! It only moves while the cursor does: it trails behind, then stands, sits down after a few
//! seconds and falls asleep. Standing, sitting and sleeping are still pictures, so a resting pet
//! asks for no frames (only one when it sits down and one when it falls asleep).

use egui::{Color32, Pos2, Rect, Vec2};

/// A pet to pick. To add one: a sheet in assets/pets (see scripts/make_pets.py) and a line here.
pub struct Kind {
    /// Saved and sent (never change it): lowercase letters, digits, '-'.
    pub id: &'static str,
    pub name: &'static str,
    png: &'static [u8],
}

macro_rules! sheet {
    ($id:literal) => {
        include_bytes!(concat!("../assets/pets/", $id, ".png"))
    };
}

pub static PETS: [Kind; 4] = [
    Kind { id: "tuxedo", name: "Tuxedo", png: sheet!("tuxedo") },
    Kind { id: "siamese", name: "Siamese", png: sheet!("siamese") },
    Kind { id: "puppy", name: "Puppy", png: sheet!("puppy") },
    Kind { id: "red-panda", name: "Red panda", png: sheet!("red-panda") },
];

/// Seconds since the app started: the pets' clock (the same for stepping and drawing).
pub fn now() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// None: no pet (also one this version doesn't know).
pub fn kind(id: Option<&str>) -> Option<&'static Kind> {
    PETS.iter().find(|k| Some(k.id) == id)
}

/// The sheet: one row of square frames, facing right.
const FRAMES: usize = 7;
const STAND: usize = 0;
const RUN: usize = 1; // .. 4
const SIT: usize = 5;
const SLEEP: usize = 6;

/// One frame on screen (points). The animal fills about two thirds of it.
pub const SIZE: f32 = 50.0;
/// Where the frame's top-left corner is when it rests: below and to the right of the tip.
const REST: Vec2 = Vec2::new(-2.0, 2.0);

/// Seconds without moving before it sits down, and before it falls asleep.
const SIT_AFTER: f64 = 4.0;
const SLEEP_AFTER: f64 = 14.0;
/// How far it can fall behind (points); further jumps put it there at once.
const MAX_LAG: f32 = 60.0;
const JUMP: f32 = 400.0;
/// Behind by more than this: running.
const RUNNING: f32 = 2.5;

/// One pet's state. Its place is `lag` away from where it rests next to the cursor.
#[derive(Clone, Debug, Default)]
pub struct Buddy {
    lag: Vec2,
    left: bool,
    /// Run cycle, 0..1.
    phase: f32,
    moved_at: f64,
    last: Option<f64>,
}

impl Buddy {
    /// The cursor moved `moved` points on screen; `now` in seconds. True while it still moves
    /// by itself (it needs the next frame).
    pub fn step(&mut self, moved: Vec2, now: f64) -> bool {
        let dt = self.last.map_or(0.0, |t| (now - t).clamp(0.0, 0.1)) as f32;
        self.last = Some(now);
        if moved.length() > JUMP {
            self.lag = Vec2::ZERO; // somewhere else at once: it's just there
            self.moved_at = now;
            return false;
        }
        if moved.length() > 0.01 {
            self.moved_at = now;
        }
        self.lag -= moved;
        if self.lag.length() > MAX_LAG {
            self.lag = self.lag.normalized() * MAX_LAG;
        }
        let before = self.lag;
        self.lag *= (-dt * 7.0).exp();
        let went = before - self.lag;
        if went.x.abs() > 0.02 {
            self.left = went.x > 0.0; // (it moved the other way: `went` is what it made up)
        }
        if before.length() > RUNNING && dt > 0.0 {
            let speed = went.length() / dt; // points a second
            self.phase = (self.phase + dt * (2.2 + speed / 140.0).min(4.5)).fract();
        }
        if self.lag.length() < 0.3 {
            self.lag = Vec2::ZERO;
        }
        self.lag != Vec2::ZERO
    }

    /// It appears where it rests (the cursor came back, or was somewhere else).
    pub fn reset(&mut self, now: f64) {
        self.lag = Vec2::ZERO;
        self.moved_at = now;
        self.last = Some(now);
    }

    fn frame(&self, now: f64) -> usize {
        let still = now - self.moved_at;
        if self.lag.length() > RUNNING {
            RUN + (self.phase * 4.0) as usize % 4
        } else if still >= SLEEP_AFTER {
            SLEEP
        } else if still >= SIT_AFTER {
            SIT
        } else {
            STAND
        }
    }

    /// Seconds until it changes by itself while resting (sits down, falls asleep). None: it
    /// won't (or it's moving, which asks for frames anyway).
    pub fn next_change(&self, now: f64) -> Option<f64> {
        if self.lag != Vec2::ZERO {
            return None;
        }
        let still = now - self.moved_at;
        [SIT_AFTER, SLEEP_AFTER].into_iter().find(|t| *t > still).map(|t| t - still)
    }

    /// Where it is on screen, for a cursor tip at `tip`.
    pub fn rect(&self, tip: Pos2) -> Rect {
        Rect::from_min_size(tip + REST + self.lag, Vec2::splat(SIZE))
    }
}

/// Draws it, with a soft spot under its feet in the person's colour (that's how you tell whose
/// it is).
pub fn paint(p: &egui::Painter, tip: Pos2, kind: &Kind, b: &Buddy, color: Color32, now: f64) {
    let r = b.rect(tip);
    let feet = Pos2::new(r.left() + r.width() * 0.5, r.top() + r.height() * 0.905);
    let spot = egui::epaint::EllipseShape::filled(feet, Vec2::new(SIZE * 0.30, SIZE * 0.055), color.gamma_multiply(0.55));
    p.add(spot);
    let i = b.frame(now) as f32;
    let (x0, x1) = (i / FRAMES as f32, (i + 1.0) / FRAMES as f32);
    // (Facing left: the same picture, mirrored.)
    let uv = if b.left { Rect::from_min_max(Pos2::new(x1, 0.0), Pos2::new(x0, 1.0)) } else { Rect::from_min_max(Pos2::new(x0, 0.0), Pos2::new(x1, 1.0)) };
    p.image(texture(kind, p.ctx()).id(), r, uv, Color32::WHITE);
}

/// The whole sheet at the exact size on this screen (kept in egui's memory).
fn texture(kind: &Kind, ctx: &egui::Context) -> egui::TextureHandle {
    let px = (SIZE * ctx.pixels_per_point()).round().max(1.0) as u32;
    let key = egui::Id::unique(("pet-sheet", kind.id, px));
    if let Some(t) = ctx.data(|d| d.get_temp(key)) {
        return t;
    }
    let mut img = image::load_from_memory(kind.png).map(|i| i.to_rgba32f()).unwrap_or_else(|_| image::Rgba32FImage::new(FRAMES as u32, 1));
    // Premultiplied, or the edges would get a light rim when it's made smaller.
    for p in img.pixels_mut() {
        let a = p[3];
        (p[0], p[1], p[2]) = (p[0] * a, p[1] * a, p[2] * a);
    }
    let img = image::imageops::resize(&img, px * FRAMES as u32, px, image::imageops::FilterType::Triangle);
    let b = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let pixels = img.pixels().map(|p| Color32::from_rgba_premultiplied(b(p[0]), b(p[1]), b(p[2]), b(p[3]))).collect();
    let img = egui::ColorImage::new([(px as usize) * FRAMES, px as usize], pixels);
    let t = ctx.load_texture(format!("pet-{}", kind.id), img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

/// Standing next to a cursor tip at `tip` (the preview in the preferences).
pub fn paint_standing(p: &egui::Painter, tip: Pos2, kind: &Kind, color: Color32) {
    paint(p, tip, kind, &Buddy::default(), color, 0.0);
}

/// The standing picture alone (for the picker in the preferences).
pub fn paint_still(p: &egui::Painter, rect: Rect, kind: &Kind) {
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0 / FRAMES as f32, 1.0));
    p.image(texture(kind, p.ctx()).id(), rect, uv, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheets_are_whole() {
        for k in &PETS {
            let img = image::load_from_memory(k.png).unwrap();
            assert_eq!((img.width(), img.height()), (128 * FRAMES as u32, 128), "{}", k.id);
            let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
            assert!(k.id.len() <= 32 && k.id.bytes().all(ok));
            let sent = crate::online::proto::Look { pet: Some(k.id.into()), ..Default::default() }.checked();
            assert_eq!(sent.pet.as_deref(), Some(k.id));
        }
        assert!(kind(None).is_none());
        assert!(kind(Some("dragon-from-the-future")).is_none());
        assert_eq!(kind(Some("puppy")).unwrap().name, "Puppy");
    }

    #[test]
    fn runs_after_then_rests() {
        let mut b = Buddy::default();
        let mut t = 0.0;
        b.reset(t);
        assert_eq!(b.frame(t), STAND);
        // The cursor goes right: it falls behind, runs and faces right.
        for _ in 0..10 {
            t += 1.0 / 60.0;
            assert!(b.step(Vec2::new(6.0, 0.0), t));
        }
        assert!(b.rect(Pos2::ZERO).min.x < REST.x - 10.0);
        assert!((RUN..RUN + 4).contains(&b.frame(t)));
        assert!(!b.left);
        // The cursor stops: it catches up and stops asking for frames.
        let mut frames = 0;
        while b.step(Vec2::ZERO, t + frames as f64 / 60.0) {
            frames += 1;
            assert!(frames < 120, "never settles");
        }
        t += frames as f64 / 60.0;
        assert_eq!(b.rect(Pos2::ZERO).min, (Pos2::ZERO + REST));
        assert_eq!(b.frame(t), STAND);
        assert!(!b.left, "keeps facing where it went");
        // Sits down, then sleeps; each once.
        let sit = b.next_change(t).unwrap();
        assert!((sit - (SIT_AFTER - frames as f64 / 60.0)).abs() < 1e-6);
        assert_eq!(b.frame(t + sit + 0.01), SIT);
        let sleep = b.next_change(t + sit + 0.01).unwrap();
        assert_eq!(b.frame(t + sit + 0.01 + sleep + 0.01), SLEEP);
        assert_eq!(b.next_change(t + 100.0), None);
        // Wakes up when the cursor moves again, the other way.
        t += 100.0;
        b.step(Vec2::new(-5.0, 0.0), t);
        t += 1.0 / 60.0;
        b.step(Vec2::ZERO, t);
        assert!(b.left);
        assert_ne!(b.frame(t), SLEEP);
    }

    #[test]
    fn far_jumps_dont_run_across() {
        let mut b = Buddy::default();
        b.reset(0.0);
        assert!(!b.step(Vec2::new(900.0, 0.0), 0.016));
        assert_eq!(b.rect(Pos2::ZERO).min, Pos2::ZERO + REST);
        b.step(Vec2::new(200.0, 0.0), 0.032);
        assert!(b.rect(Pos2::ZERO).min.x >= REST.x - MAX_LAG - 0.01);
    }
}
