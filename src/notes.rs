//! Notes: text objects on the board.
//!
//! Text is rasterized into a texture (on a background thread) and drawn like an image,
//! so zooming scales it smoothly with no re-layout or size flicker. When you zoom in
//! past the texture's resolution, a sharper version is rendered in power-of-two steps.
//! The font is Rubik (embedded from assets/fonts, covers Latin + Cyrillic), the same font
//! the in-place editor and the rest of the UI use, so text looks the same while editing
//! and after.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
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
/// Links in the text: this colour and underlined.
pub const LINK_COLOR: [u8; 3] = [0xb4, 0x5c, 0xff];
/// Alpha of `Note::color` that marks a note in that colour (the backdrop has it, the letters
/// are black or white). So it needs nothing new in files and on live boards, and versions before
/// 0.6.16 show letters in that colour.
const SOLID: u8 = 254;
/// What the circles above a note offer: the usual see-through one, then solid ones.
pub const COLORS: [[u8; 4]; 8] = [
    DEFAULT_COLOR,
    [0xf5, 0xf5, 0xf5, SOLID],
    [0xff, 0xd8, 0x4d, SOLID],
    [0xff, 0x8a, 0x3d, SOLID],
    [0xe8, 0x48, 0x3f, SOLID],
    [0x4f, 0xc2, 0x7a, SOLID],
    [0x5b, 0x9d, 0xff, SOLID],
    [0xc2, 0xbc, 0xff, SOLID],
];
const LINK_LINE_EM: f32 = 0.06;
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

    /// How it's drawn.
    pub fn look(&self) -> NoteLook {
        look(self.color)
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
        // (Asked for several times per note and frame.)
        thread_local!(static KNOWN: RefCell<HashMap<u64, DVec2>> = RefCell::default());
        let key = self.key();
        if let Some(size) = KNOWN.with_borrow(|k| k.get(&key).copied()) {
            return size;
        }
        let l = layout(&self.text, self.size);
        let w = (l.width + 2.0 * l.pad).max(self.size * 1.5);
        let h = l.lines as f32 * l.line_h + 2.0 * l.pad;
        let size = DVec2::new(w as f64, h as f64);
        KNOWN.with_borrow_mut(|k| {
            if k.len() > 4096 {
                k.clear();
            }
            k.insert(key, size);
        });
        size
    }

    /// The box of a note that was `h` high, with the text as this version lays it out (an older
    /// one may have made it wider): same height (= text size), so nothing looks squashed.
    pub fn box_of_height(&self, w: f64, h: f64) -> DVec2 {
        let nat = self.natural_size();
        let scale = h / nat.y.max(1e-9);
        if scale.is_finite() && scale > 0.0 { DVec2::new(nat.x * scale, h) } else { DVec2::new(w, h) }
    }

    /// The link at a point of the note's box (world units at scale 1).
    pub fn link_at(&self, p: DVec2) -> Option<String> {
        let l = layout(&self.text, self.size);
        let (x, y) = (p.x as f32 - l.pad, p.y as f32 - l.pad);
        let hit = l.links.iter().find(|r| (r.x0..=r.x1).contains(&x) && (0.0..l.line_h).contains(&(y - r.line as f32 * l.line_h)))?;
        let link = &self.text[hit.range.clone()];
        Some(if link.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("www.")) { format!("https://{link}") } else { link.to_string() })
    }
}

pub struct NoteLook {
    /// The letters.
    pub ink: [u8; 4],
    pub link: [u8; 3],
    /// Solid backdrop; None: the dark see-through one.
    pub fill: Option<[u8; 3]>,
}

pub fn look(color: [u8; 4]) -> NoteLook {
    let [r, g, b, a] = color;
    if a != SOLID {
        return NoteLook { ink: color, link: LINK_COLOR, fill: None };
    }
    let light = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    let ink = if light > 125.0 { [0x14, 0x12, 0x22] } else { [0xff; 3] };
    // (Purple links can't be read on every colour: there they're just underlined.)
    NoteLook { ink: [ink[0], ink[1], ink[2], 255], link: ink, fill: Some([r, g, b]) }
}

/// Width of the line under links, for a font size (whole pixels).
pub fn link_line(px: f32) -> f32 {
    (px * LINK_LINE_EM).round().max(1.0)
}

/// Where the web links are in a text (bytes): http://, https:// or www., up to the next space,
/// without the punctuation of the sentence around them.
pub fn links(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some((i, start)) = text[from..].char_indices().map(|(i, _)| from + i).find_map(|i| {
        let rest = &text.as_bytes()[i..];
        let begins = ["https://", "http://", "www."].into_iter().find(|s| rest.get(..s.len()).is_some_and(|r| r.eq_ignore_ascii_case(s.as_bytes())))?;
        // (Not in the middle of a word.)
        let before = text[..i].chars().next_back();
        (!before.is_some_and(char::is_alphanumeric)).then_some((i, begins.len()))
    }) {
        let mut end = text[i..]
            .find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '`' | '«' | '»' | '“' | '”'))
            .map_or(text.len(), |n| i + n);
        while let Some(c) = text[i..end].chars().next_back() {
            let part = &text[i..end];
            let drop = match c {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '…' => true,
                ')' => part.matches(')').count() > part.matches('(').count(),
                ']' => part.matches(']').count() > part.matches('[').count(),
                _ => false,
            };
            if !drop {
                break;
            }
            end -= c.len_utf8();
        }
        if end > i + start {
            out.push(i..end);
        }
        from = end.max(i + start);
    }
    out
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

/// A link in a laid out text.
struct LinkRun {
    range: Range<usize>,
    line: usize,
    x0: f32,
    x1: f32,
}

struct Glyph {
    id: GlyphId,
    /// From the start of the text; y = from the baseline, downwards.
    x: f32,
    y: f32,
    line: usize,
    /// Part of a link.
    link: bool,
}

struct Layout {
    glyphs: Vec<Glyph>,
    links: Vec<LinkRun>,
    width: f32,
    lines: usize,
    line_h: f32,
    ascent: f32,
    pad: f32,
}

/// Height of a line of text, for a font size.
pub fn line_height(px: f32) -> f32 {
    let sf = font().as_scaled(px_scale(px));
    sf.height() + sf.line_gap()
}

/// Letters of a piece of text with the font's own spacing between pairs (like egui's layout;
/// without it "//" or "AV" is too wide): glyph, where it is in the text, x, y. And the width.
fn shape(text: &str, px: f32) -> (Vec<(GlyphId, usize, f32, f32)>, f32) {
    static FONT: OnceLock<harfrust::Font> = OnceLock::new();
    let shaper = FONT.get_or_init(|| harfrust::Font::new(harfrust::font::Blob::from(crate::theme::RUBIK_TTF), 0).expect("bundled font"));
    let mut buf = harfrust::Buffer::new();
    buf.push_str(text);
    buf.guess_segment_properties();
    let mut out = Vec::with_capacity(text.len());
    let mut x = 0.0;
    if harfrust::shape(&harfrust::ShaperFont::new(shaper), &mut buf, harfrust::ShapeOptions::new()).is_err() {
        return (out, x);
    }
    let k = px / font().units_per_em().unwrap_or(1000.0);
    let space = font().h_advance_unscaled(font().glyph_id(' '));
    for (g, p) in buf.glyph_infos().iter().zip(buf.glyph_positions()) {
        let at = g.cluster as usize;
        let mut advance = p.x_advance as f32 * k;
        let mut id = GlyphId(g.glyph_id as u16);
        match text[at..].chars().next() {
            Some('\t') => (id, advance) = (font().glyph_id(' '), space * 4.0 * k),
            Some('\r') => continue,
            _ => {}
        }
        out.push((id, at, x + p.x_offset as f32 * k, -p.y_offset as f32 * k));
        x += advance;
    }
    (out, x)
}

fn layout(text: &str, px: f32) -> Layout {
    let mut glyphs = Vec::new();
    let mut width = 0.0f32;
    let mut lines = 0;
    let mut runs = Vec::new();
    let mut found = links(text).into_iter().peekable();
    let mut start = 0;
    for (li, line) in text.split('\n').enumerate() {
        lines = li + 1;
        let end = start + line.len();
        let mut x = 0.0f32;
        let mut at = start;
        // Text and links in turn, each shaped by itself (as in `ui::note_job`).
        while at < end {
            let next = found.next_if(|r| r.start < end);
            for (part, link) in [(at..next.as_ref().map_or(end, |r| r.start), false), (next.clone().unwrap_or(end..end), true)] {
                let (shaped, w) = shape(&text[part.clone()], px);
                glyphs.extend(shaped.into_iter().map(|(id, _, gx, y)| Glyph { id, x: x + gx, y, line: li, link }));
                if link && !part.is_empty() {
                    runs.push(LinkRun { range: part.clone(), line: li, x0: x, x1: x + w });
                }
                x += w;
            }
            at = next.map_or(end, |r| r.end);
        }
        width = width.max(x);
        start = end + 1;
    }
    let ascent = font().as_scaled(px_scale(px)).ascent();
    Layout { glyphs, links: runs, width, lines: lines.max(1), line_h: line_height(px), ascent, pad: px * PAD_EM }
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
    // (Negative = part of a link.)
    let mut coverage = vec![0f32; (w * h) as usize];
    let mut ink = |x: i64, y: i64, c: f32, link: bool| {
        if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
            let a = &mut coverage[(y as u32 * w + x as u32) as usize];
            if c > a.abs() {
                *a = if link { -c } else { c };
            }
        }
    };
    // Lines sit on whole pixels, rounded the way the editor does it (`ui::note_galley`).
    let pad = l.pad.round();
    let top = |line: usize| pad + (line as f32 * l.line_h).round();
    let ascent = (l.ascent + l.line_h.round() - l.line_h).round();
    for Glyph { id, x, y, line, link } in &l.glyphs {
        let glyph = id.with_scale_and_position(px_scale(px), point(pad + x, top(*line) + ascent + y));
        if let Some(outline) = font().outline_glyph(glyph) {
            let b = outline.px_bounds();
            outline.draw(|gx, gy, c| {
                ink(b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64, c, *link);
            });
        }
    }
    // The lines under links, where egui draws them in the editor.
    for r in &l.links {
        let mid = top(r.line) + ascent - l.ascent + font().as_scaled(px_scale(px)).height();
        let y0 = (mid - link_line(px) * 0.5).round() as i64;
        for y in y0..y0 + link_line(px) as i64 {
            for x in (pad + r.x0).round() as i64..(pad + r.x1).round() as i64 {
                ink(x, y, 1.0, true);
            }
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
    let NoteLook { ink: [r, g, bl, alpha], link, fill } = note.look();
    let bg_a = if fill.is_some() { 1.0 } else { 1.0 - (1.0 - BACKDROP_ALPHA as f32 / 255.0).powf(2.2) };
    // Letters too: what egui shows for each coverage (it makes thin parts stronger and blends in
    // gamma space), turned into the colour that gives the same on the board.
    let canvas = to_lin(crate::theme::BG32.r());
    let behind = fill.map_or([crate::theme::BG32.r() as f32 * (1.0 - BACKDROP_ALPHA as f32 / 255.0); 3], |f| f.map(f32::from));
    let table = |rgb: [u8; 3]| -> Vec<[u8; 4]> {
        (0..256).map(|i| {
            let c = i as f32 / 255.0;
            let ta = (2.0 * c - c * c) * alpha as f32 / 255.0;
            let out_a = ta + bg_a * (1.0 - ta);
            let [r, g, b] = std::array::from_fn(|n| {
                let shown = rgb[n] as f32 * ta + behind[n] * (1.0 - ta);
                let l = shown / 255.0;
                let l = if l <= 0.04045 { l / 12.92 } else { ((l + 0.055) / 1.055).powf(2.4) };
                to_srgb(((l - canvas * (1.0 - out_a)) / out_a).max(0.0))
            });
            [r, g, b, (out_a * 255.0).round() as u8]
        }).collect()
    };
    let (lut, link_lut) = (table([r, g, bl]), table(link));
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for c in coverage {
        let lut = if c < 0.0 { &link_lut } else { &lut };
        rgba.extend_from_slice(&lut[(c.abs().min(1.0) * 255.0).round() as usize]);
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

/// Practically the same: a picture made for one fits the other pixel for pixel.
pub fn same_scale(a: f32, b: f32) -> bool {
    (a / b - 1.0).abs() < 1e-5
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
Second line", "ELMNTL WORKS 2026", "see https://www.behance.net/a_b?c=1 ok", "AVATAR To.Ty, файл: ГА\n\nУТ\thttps://x.com/i/history"] {
            let size = 32.0;
            let g = crate::ui::note_galley(&ctx, text, crate::theme::note_font(size), egui::Color32::WHITE, egui::Color32::WHITE);
            let l = layout(text, size);
            // Each letter in the same place.
            let there = g.rows.iter().enumerate().flat_map(|(i, r)| r.row.glyphs.iter().map(move |g| (i, g.pos.x, g.font_ascent)));
            for (ours, (line, x, ascent)) in l.glyphs.iter().zip(there) {
                assert_eq!(ours.line, line);
                assert!((ours.x - x).abs() <= 1.0, "{text:?}: x egui {x} vs note {}", ours.x);
                assert!((l.ascent - ascent).abs() < 0.1, "ascent egui {ascent} vs note {}", l.ascent);
            }
            let (ew, eh) = (g.size().x, g.size().y);
            let (nw, nh) = (l.width, l.lines as f32 * l.line_h);
            assert!((ew - nw).abs() < 0.1, "{text:?}: width egui {ew} vs note {nw}");
            assert!((eh - nh).abs() <= 1.0, "{text:?}: height egui {eh} vs note {nh}");
        }
    }

    #[test]
    fn finds_links() {
        let found = |t: &'static str| links(t).into_iter().map(|r| &t[r]).collect::<Vec<_>>();
        assert_eq!(found("ref: https://x.com/a/1, і ще (www.behance.net/b)."), ["https://x.com/a/1", "www.behance.net/b"]);
        assert_eq!(found("HTTP://a.com/b_(c)\nhttps://www.d.com/?q=a&b=%20#z"), ["HTTP://a.com/b_(c)", "https://www.d.com/?q=a&b=%20#z"]);
        assert_eq!(found("привітhttps://a.com https:// www. awww.x file.png http\\x"), [""; 0]);
        assert_eq!(found("\"https://a.com\"<https://b.com>"), ["https://a.com", "https://b.com"]);
    }

    /// Several links in a big note, with text after them and empty lines between.
    #[test]
    fn each_link_of_a_big_note_is_its_own() {
        let text = "https://www.behance.net/gallery/1 - the grid\n\n\nhttps://x.com/a - motion, also www.b.com\r\n\nплан: https://c.com/план\nno link here";
        let n = Note::new(text.into());
        let l = layout(text, n.size);
        let open = |line: usize, x: f32| n.link_at(DVec2::new((l.pad + x) as f64, (l.pad + (line as f32 + 0.5) * l.line_h) as f64));
        let want = [(0, "https://www.behance.net/gallery/1"), (3, "https://x.com/a"), (3, "https://www.b.com"), (5, "https://c.com/план")];
        assert_eq!(l.links.len(), want.len());
        for (r, (line, url)) in l.links.iter().zip(want) {
            assert_eq!(r.line, line);
            for x in [r.x0 + 1.0, (r.x0 + r.x1) * 0.5, r.x1 - 1.0] {
                assert_eq!(open(line, x).as_deref(), Some(url));
            }
            // Just beside it there's text, or nothing.
            assert_eq!(open(line, r.x1 + 4.0), None);
            assert_eq!(open(line, r.x0 - 4.0), None);
        }
        for line in [1, 2, 4, 6] {
            assert_eq!(open(line, 30.0), None, "line {line}");
        }
    }

    #[test]
    fn links_are_coloured_and_clickable() {
        let n = Note::new("Привіт\nsee www.a.com/b ok".into());
        let s = n.natural_size();
        let pad = (n.size * PAD_EM) as f64;
        let row = |line: f64| pad + (s.y - 2.0 * pad) * (line + 0.5) / 2.0;
        assert_eq!(n.link_at(DVec2::new(s.x * 0.5, row(1.0))).as_deref(), Some("https://www.a.com/b"));
        for (x, line) in [(0.5, 0.0), (0.1, 1.0), (0.95, 1.0)] {
            assert_eq!(n.link_at(DVec2::new(s.x * x, row(line))), None, "{x} {line}");
        }
        let purple = |n: &Note| {
            rasterize(n, 1.0)[0].data.chunks(4).filter(|p| p[2] > 200 && p[1] < 120).count()
        };
        assert!(purple(&n) > 200, "{}", purple(&n));
        assert_eq!(purple(&Note::new("no link".into())), 0);
    }

    #[test]
    fn natural_size_scales_linearly() {
        let a = Note { text: "Hello".into(), size: 20.0, color: DEFAULT_COLOR };
        let b = Note { text: "Hello".into(), size: 40.0, color: DEFAULT_COLOR };
        let (sa, sb) = (a.natural_size(), b.natural_size());
        assert!((sb.x / sa.x - 2.0).abs() < 0.02 && (sb.y / sa.y - 2.0).abs() < 0.02);
    }
}
