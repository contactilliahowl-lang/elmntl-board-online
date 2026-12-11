//! Notes: text objects on the board.
//!
//! Text is rasterized into a texture (on a background thread) and drawn like an image,
//! so zooming scales it smoothly with no re-layout or size flicker. When you zoom in
//! past the texture's resolution, a sharper version is rendered in power-of-two steps.
//! The font is Rubik (embedded from assets/fonts, covers Latin + Cyrillic), the same font
//! the in-place editor and the rest of the UI use, so text looks the same while editing
//! and after.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use std::thread;

use ab_glyph::{Font, FontRef, GlyphId, PxScale, ScaleFont, point};
use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::DVec2;

use crate::board::ItemId;
use crate::media::{MipLevel, build_mips};

/// Font size of new notes, in world units (= screen px at 100% zoom).
pub const DEFAULT_SIZE: f32 = 32.0;
pub const DEFAULT_COLOR: [u8; 4] = [242, 242, 242, 255];
/// Padding around the text, as a fraction of the font size.
pub const PAD_EM: f32 = 0.35;
/// Dark backdrop behind note text (alpha as egui draws it in the editor).
pub const BACKDROP_ALPHA: u8 = 80;
const MAX_SIDE: f32 = 8192.0;
const MAX_PIXELS: f32 = 24_000_000.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    pub size: f32,
    pub color: [u8; 4],
}

impl Note {
    pub fn new(text: String) -> Self {
        Self { text, size: DEFAULT_SIZE, color: DEFAULT_COLOR }
    }

    /// Identity of the rendered look (text + style).
    pub fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.text.hash(&mut h);
        self.size.to_bits().hash(&mut h);
        self.color.hash(&mut h);
        h.finish()
    }

    /// Size of the note box at scale 1 (world units).
    pub fn natural_size(&self) -> DVec2 {
        let l = layout(&self.text, self.size);
        let w = (l.width + 2.0 * l.pad).max(self.size * 1.5);
        let h = l.lines as f32 * l.line_h + 2.0 * l.pad;
        DVec2::new(w as f64, h as f64)
    }
}

fn font() -> &'static FontRef<'static> {
    static FONT: OnceLock<FontRef<'static>> = OnceLock::new();
    FONT.get_or_init(|| FontRef::try_from_slice(crate::theme::RUBIK_TTF).expect("bundled font"))
}

/// ab_glyph's PxScale is the font's full height; egui (and CSS) treat a font size as
/// the em size. Convert so notes match the egui editor exactly.
fn px_scale(px: f32) -> PxScale {
    let f = font();
    PxScale::from(px * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0))
}

struct Layout {
    glyphs: Vec<(GlyphId, f32, usize)>,
    width: f32,
    lines: usize,
    line_h: f32,
    ascent: f32,
    pad: f32,
}

fn layout(text: &str, px: f32) -> Layout {
    let sf = font().as_scaled(px_scale(px));
    let line_h = sf.height() + sf.line_gap();
    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    let mut lines = 0;
    for (li, line) in text.split('\n').enumerate() {
        lines = li + 1;
        let mut x = 0.0f32;
        let mut prev: Option<GlyphId> = None;
        for c in line.chars() {
            if c == '\r' {
                continue;
            }
            let id = sf.glyph_id(if c == '\t' { ' ' } else { c });
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            glyphs.push((id, x, li));
            x += sf.h_advance(id) * if c == '\t' { 4.0 } else { 1.0 };
            prev = Some(id);
        }
        width = width.max(x);
    }
    Layout { glyphs, width, lines: lines.max(1), line_h, ascent: sf.ascent(), pad: px * PAD_EM }
}

/// Largest raster scale that keeps the texture within GPU/memory limits.
pub fn max_scale(note: &Note) -> f32 {
    let n = note.natural_size();
    let (w, h) = (n.x as f32, n.y as f32);
    (MAX_SIDE / w.max(h)).min((MAX_PIXELS / (w * h)).sqrt()).max(0.05)
}

/// Rasterize at `scale` pixels per world unit -> RGBA (straight alpha) mip chain.
pub fn rasterize(note: &Note, scale: f32) -> Vec<MipLevel> {
    let px = note.size * scale;
    let l = layout(&note.text, px);
    let nat = note.natural_size();
    let w = ((nat.x as f32 * scale).ceil() as u32).max(1);
    let h = ((nat.y as f32 * scale).ceil() as u32).max(1);
    let mut coverage = vec![0f32; (w * h) as usize];
    for (id, x, line) in &l.glyphs {
        let glyph = id.with_scale_and_position(
            px_scale(px),
            point(l.pad + x, l.pad + l.ascent + *line as f32 * l.line_h),
        );
        if let Some(outline) = font().outline_glyph(glyph) {
            let b = outline.px_bounds();
            outline.draw(|gx, gy, c| {
                let x = b.min.x as i64 + gx as i64;
                let y = b.min.y as i64 + gy as i64;
                if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                    let a = &mut coverage[(y as u32 * w + x as u32) as usize];
                    *a = a.max(c);
                }
            });
        }
    }
    // Composite the text over the same dark backdrop the editor shows. egui blends in
    // gamma space while the canvas blends in linear space, so convert the backdrop
    // alpha to look identical. Coverage is quantized to 256 levels -> lookup table.
    let to_lin = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let to_srgb = |l: f32| {
        let s = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let [r, g, bl, alpha] = note.color;
    let bg_a = 1.0 - (1.0 - BACKDROP_ALPHA as f32 / 255.0).powf(2.2);
    let text_lin = [to_lin(r), to_lin(g), to_lin(bl)];
    let lut: Vec<[u8; 4]> = (0..256)
        .map(|i| {
            let ta = i as f32 / 255.0 * alpha as f32 / 255.0;
            let out_a = ta + bg_a * (1.0 - ta);
            let k = if out_a > 0.0 { ta / out_a } else { 0.0 }; // backdrop is black
            [to_srgb(text_lin[0] * k), to_srgb(text_lin[1] * k), to_srgb(text_lin[2] * k), (out_a * 255.0).round() as u8]
        })
        .collect();
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for c in coverage {
        rgba.extend_from_slice(&lut[(c.clamp(0.0, 1.0) * 255.0).round() as usize]);
    }
    let img = image::RgbaImage::from_raw(w, h, rgba).expect("buffer size");
    build_mips(img)
}

// ---------------------------------------------------------------------------
// Background rasterizer
// ---------------------------------------------------------------------------

pub struct RasterJob {
    pub item: ItemId,
    pub key: u64,
    pub scale: f32,
    pub note: Note,
}

pub struct RasterResult {
    pub item: ItemId,
    pub key: u64,
    pub scale: f32,
    pub mips: Vec<MipLevel>,
}

pub struct Rasterizer {
    tx: Sender<RasterJob>,
    rx: Receiver<RasterResult>,
}

impl Rasterizer {
    pub fn new() -> Self {
        let (tx, job_rx) = unbounded::<RasterJob>();
        let (res_tx, rx) = unbounded::<RasterResult>();
        thread::Builder::new()
            .name("note-raster".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    let mips = rasterize(&job.note, job.scale);
                    if res_tx.send(RasterResult { item: job.item, key: job.key, scale: job.scale, mips }).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn note rasterizer");
        Self { tx, rx }
    }

    pub fn submit(&self, job: RasterJob) {
        let _ = self.tx.send(job);
    }

    pub fn try_recv(&self) -> Option<RasterResult> {
        self.rx.try_recv().ok()
    }
}

/// Pick a raster scale (power of two) for a note shown at `px_per_unit` on screen.
pub fn bucket_for(px_per_unit: f64, max: f32) -> f32 {
    let b = 2f32.powf((px_per_unit.max(1e-6) as f32).log2().ceil());
    b.clamp(0.0625, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_raster_cover_cyrillic() {
        let n = Note::new("Привіт, ґїє!\nSecond line".into());
        let s = n.natural_size();
        assert!(s.x > 100.0 && s.y > 60.0, "two lines of text: {s:?}");
        let mips = rasterize(&n, 2.0);
        let top = &mips[0];
        assert_eq!(top.width, (s.x as f32 * 2.0).ceil() as u32);
        let inked = top.data.chunks(4).filter(|p| p[0] > 200).count();
        assert!(inked > 500, "glyphs were drawn ({inked} px)");
        assert!(top.data.chunks(4).all(|p| p[3] > 0), "backdrop covers the whole note");
        // Cyrillic glyphs exist in the font (not .notdef = id 0).
        let sf = font().as_scaled(PxScale::from(32.0));
        for c in ['П', 'ґ', 'ї', 'є'] {
            assert_ne!(sf.glyph_id(c).0, 0, "missing glyph for {c}");
        }
    }

    /// The editor (egui) and the finished note (ab_glyph) must lay text out the same, or
    /// the note jumps when you finish typing.
    #[test]
    fn editor_and_note_measure_the_same() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        for text in ["Hello world", "Привіт, ґїє!
Second line", "ELMNTL WORKS 2026"] {
            let size = 32.0;
            let g = ctx.fonts_mut(|f| {
                f.layout_no_wrap(text.to_string(), crate::theme::note_font(size), egui::Color32::WHITE)
            });
            let l = layout(text, size);
            let (ew, eh) = (g.size().x, g.size().y);
            let (nw, nh) = (l.width, l.lines as f32 * l.line_h);
            assert!((ew - nw).abs() < nw * 0.02 + 1.0, "{text:?}: width egui {ew} vs note {nw}");
            assert!((eh - nh).abs() < nh * 0.02 + 1.0, "{text:?}: height egui {eh} vs note {nh}");
        }
    }

    #[test]
    fn natural_size_scales_linearly() {
        let a = Note { text: "Hello".into(), size: 20.0, color: DEFAULT_COLOR };
        let b = Note { text: "Hello".into(), size: 40.0, color: DEFAULT_COLOR };
        let (sa, sb) = (a.natural_size(), b.natural_size());
        assert!((sb.x / sa.x - 2.0).abs() < 0.02 && (sb.y / sa.y - 2.0).abs() < 0.02);
    }
}
