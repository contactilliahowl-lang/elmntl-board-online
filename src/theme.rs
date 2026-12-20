//! Look of the HUD, from the Figma "Base workspace" design: colours, fonts, gradients,
//! and SVG icons (logo, tab close "x") rasterized into egui textures.

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Painter, Pos2, Rect, Shadow, Stroke};

// Figma colour variables.
pub const WHITE: Color32 = Color32::from_rgb(0xd7, 0xd7, 0xd7); // --white
pub const GREY: Color32 = Color32::from_rgb(0x82, 0x87, 0x8c); // --grey
pub const DARK_GREY: Color32 = Color32::from_rgb(0x43, 0x49, 0x50); // --darker-grey
pub const LILAC: Color32 = Color32::from_rgb(0xc2, 0xbc, 0xff); // active tab
/// Canvas background (#0d0d0d in the design).
pub const BG: u32 = 0x0d0d0d;
pub const BG32: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0d);
/// rgba(67,73,80,0.15) over the canvas: the File menu panel. Made opaque so it stays
/// readable over media.
pub const MENU_BG: Color32 = Color32::from_rgb(0x15, 0x16, 0x17);
/// rgba(67,73,80,0.25) over the canvas: active button / hovered menu row.
pub const BUTTON_ACTIVE_BG: Color32 = Color32::from_rgb(0x1b, 0x1c, 0x1e);

/// Hovered widget background (egui widgets: help window, sliders).
pub const TAB_BOTTOM: Color32 = Color32::from_rgb(0x25, 0x29, 0x2f);

// v0.4 design ("ELMNTL Board" Figma file): frosted-glass panels. These tints go over the
// blurred canvas (`ui::glass`), alpha as in the design.
const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color32 {
    Color32::from_rgba_unmultiplied_const(r, g, b, (a * 255.0 + 0.5) as u8)
}
/// File menu panel (black, not the design's blue-grey). Rounded 10.
pub const FILE_PANEL: Color32 = rgba(0, 0, 0, 0.5);
/// Active button / hovered menu row.
pub const BUTTON_FILL: Color32 = rgba(67, 73, 80, 0.25);
/// The same on glass of its own: as light over the empty board, and dark enough to read over
/// white (storyboard frames).
pub const BUTTON_GLASS: Color32 = rgba(30, 32, 35, 0.72);
/// V2: every panel of the HUD (top bar, menu, toolbar ...).
pub const PANEL: Color32 = rgba(0, 0, 0, 0.6);
/// V2: a tool, a row of a tool list, a tab, at rest.
pub const ITEM_FILL: Color32 = rgba(0, 0, 0, 0.45);
/// V2: a row of a tool list under the mouse, the arrow of the open list, the showing board's tab.
pub const LIST_HOVER: Color32 = rgba(0xb3, 0xb3, 0xb3, 0.16);
pub const ARROW_OPEN: Color32 = Color32::from_rgb(0x2a, 0x2a, 0x2a);
pub const TAB_ACTIVE: Color32 = rgba(67, 73, 80, 0.35);
/// Under a tab that's being dragged over the others.
pub const TAB_HELD: Color32 = Color32::from_rgb(0x15, 0x16, 0x18);
/// V2: the dot of a live board.
pub const LIVE: Color32 = Color32::from_rgb(0xc5, 0x99, 0xff);
/// V2: the soft dark glow behind the toolbar.
pub const DOCK_GLOW: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
/// Zoom pill: as readable over a white picture.
pub const ZOOM_FILL: Color32 = rgba(0, 0, 0, 0.45);
/// Zoom pill border.
pub const ZOOM_BORDER: Color32 = rgba(130, 135, 140, 0.25);
/// Height of the bottom darkening strip.
pub const STRIP_H: f32 = 181.0;
/// In timeout (`app/timeout.rs`): red, breathing, on top of the dark.
pub const STRIP_RED: [(f32, Color32); 5] = [
    (0.0, rgba(0, 0, 0, 0.0)),
    (0.25, rgba(70, 8, 8, 0.12)),
    (0.5, rgba(150, 18, 18, 0.28)),
    (0.75, rgba(205, 28, 28, 0.42)),
    (1.0, rgba(235, 40, 40, 0.55)),
];
/// Frame and letters of a timeout.
pub const TIMEOUT_RED: Color32 = Color32::from_rgb(235, 45, 45);
/// While downloading (Variant2): a slightly bluish dark, with `STRIP_PURPLE` on top.
pub const STRIP_DOWNLOADING: [(f32, Color32); 5] = [
    (0.0, rgba(12, 12, 12, 0.0)),
    (0.25, rgba(12, 10, 14, 0.25)),
    (0.5, rgba(14, 14, 18, 0.5)),
    (0.75, rgba(16, 17, 23, 0.75)),
    (1.0, rgba(19, 21, 27, 0.98)),
];
/// Purple glow laid over the darkening while downloading (variant 2).
pub const STRIP_PURPLE: [(f32, Color32); 5] = [
    (0.0, rgba(0, 0, 0, 0.0)),
    (0.25, rgba(30, 20, 50, 0.05)),
    (0.5, rgba(61, 31, 92, 0.1)),
    (0.75, rgba(93, 53, 139, 0.15)),
    (1.0, rgba(122, 71, 194, 0.2)),
];
/// Buttons and tabs.
pub const BTN_H: f32 = 40.0;

pub fn rubik(size: f32) -> FontId {
    FontId::proportional(size) // Rubik is the first proportional font
}

pub const RUBIK_TTF: &[u8] = include_bytes!("../assets/fonts/Rubik-Regular.ttf");

/// Font family of notes: Rubik, the same font `notes.rs` rasterizes with, so the note
/// editor matches the finished note exactly.
pub fn note_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("note".into()))
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("Rubik".into(), Arc::new(FontData::from_static(RUBIK_TTF)));
    let default_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = vec!["Rubik".to_string()];
    prop.extend(default_prop);
    // Notes use Rubik too (same file `notes.rs` rasterizes with), its letters not fitted to the
    // pixels: the finished note can't do that either (it's scaled).
    let free = egui::FontTweak { hinting: Some(false), ..Default::default() };
    fonts.font_data.insert("Rubik note".into(), Arc::new(FontData::from_static(RUBIK_TTF).tweak(free)));
    let mut note = prop.clone();
    note[0] = "Rubik note".into();
    fonts.families.insert(FontFamily::Name("note".into()), note);
    fonts.families.insert(FontFamily::Proportional, prop);
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles.insert(Body, rubik(14.0));
        s.text_styles.insert(Button, rubik(14.0));
        s.text_styles.insert(Small, rubik(11.0));
        s.text_styles.insert(Heading, rubik(18.0));
        s.text_styles.insert(Monospace, FontId::monospace(13.0));
        s.visuals = visuals();
    });
}

pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let square = CornerRadius::ZERO;
    v.window_corner_radius = square;
    v.menu_corner_radius = square;
    v.panel_fill = MENU_BG;
    v.window_fill = MENU_BG;
    v.window_stroke = Stroke::new(1.0, DARK_GREY);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    v.extreme_bg_color = BG32;
    v.faint_bg_color = BUTTON_ACTIVE_BG;
    v.weak_text_color = Some(GREY);
    v.hyperlink_color = LILAC;
    v.selection.bg_fill = LILAC.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, LILAC);

    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0, WHITE);
    w.noninteractive.bg_stroke = Stroke::new(1.0, DARK_GREY);
    w.noninteractive.bg_fill = MENU_BG;
    w.noninteractive.weak_bg_fill = MENU_BG;
    w.inactive.fg_stroke = Stroke::new(1.0, WHITE);
    w.inactive.bg_fill = DARK_GREY;
    w.inactive.weak_bg_fill = BUTTON_ACTIVE_BG;
    w.inactive.bg_stroke = Stroke::NONE;
    w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.hovered.bg_fill = GREY;
    w.hovered.weak_bg_fill = TAB_BOTTOM;
    w.hovered.bg_stroke = Stroke::new(1.0, GREY);
    w.active.fg_stroke = Stroke::new(1.5, LILAC);
    w.active.bg_fill = LILAC;
    w.active.weak_bg_fill = Color32::from_rgb(54, 41, 90);
    w.active.bg_stroke = Stroke::new(1.0, LILAC);
    w.open = w.active;
    for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        wv.corner_radius = square;
        wv.expansion = 0.0;
    }
    v
}

/// Vertical gradient over `rect`. `stops` are (0 = top .. 1 = bottom, colour), in order.
pub fn vgradient(painter: &Painter, rect: Rect, stops: &[(f32, Color32)]) {
    let mut mesh = Mesh::default();
    for (i, (t, c)) in stops.iter().enumerate() {
        let y = rect.top() + rect.height() * t;
        mesh.colored_vertex(Pos2::new(rect.left(), y), *c);
        mesh.colored_vertex(Pos2::new(rect.right(), y), *c);
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    painter.add(mesh);
}

/// Rounded rectangle (convex) filled with a vertical gradient from `top` to `bottom`.
pub fn rounded_vgradient(painter: &Painter, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    painter.add(rounded_mesh(rect, radius, 1.0 / painter.ctx().pixels_per_point(), |y| {
        let t = ((y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        lerp_color(top, bottom, t)
    }));
}

/// Colour of a vertical gradient (`stops` as in `vgradient`) at `t` (0 = top .. 1 = bottom).
pub fn gradient_at(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let Some(&(_, first)) = stops.first() else { return Color32::TRANSPARENT };
    if t <= stops[0].0 {
        return first;
    }
    for w in stops.windows(2) {
        let ((t0, a), (t1, b)) = (w[0], w[1]);
        if t <= t1 {
            return lerp_color(a, b, ((t - t0) / (t1 - t0).max(1e-6)).clamp(0.0, 1.0));
        }
    }
    stops[stops.len() - 1].1
}

/// Rounded rectangle (convex) whose colour depends on the screen y (`color_at(y)`).
pub fn rounded_mesh(rect: Rect, radius: f32, soft: f32, color_at: impl Fn(f32) -> Color32) -> Mesh {
    rounded_fan(rect, radius, soft, color_at(rect.center().y), color_at)
}

/// The upper half of a soft round glow: `color` in the middle, nothing at `radius`.
pub fn half_glow(painter: &Painter, center: Pos2, radius: egui::Vec2, color: Color32) {
    const N: u32 = 32;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for i in 0..=N {
        let a = std::f32::consts::PI * (1.0 + i as f32 / N as f32);
        mesh.colored_vertex(center + egui::vec2(a.cos() * radius.x, a.sin() * radius.y), Color32::TRANSPARENT);
        if i > 0 {
            mesh.add_triangle(0, i, i + 1);
        }
    }
    painter.add(mesh);
}

/// Rounded rectangle from one colour in the middle to the ones along its edge (by their y).
/// `soft`: one pixel in points. The edge fades out over that much, or the corners are steps.
pub fn rounded_fan(rect: Rect, radius: f32, soft: f32, center: Color32, color_at: impl Fn(f32) -> Color32) -> Mesh {
    let r = radius.min(rect.height() * 0.5).min(rect.width() * 0.5);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.center(), center);
    const SEG: usize = 10;
    let corners = [
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0f32),
        (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
        (Pos2::new(rect.left() + r, rect.top() + r), 180.0),
        (Pos2::new(rect.right() - r, rect.top() + r), 270.0),
    ];
    for (center, start) in corners {
        for i in 0..=SEG {
            let a = (start + 90.0 * i as f32 / SEG as f32).to_radians();
            let out = egui::vec2(a.cos(), a.sin());
            let p = center + out * (r - soft * 0.5);
            mesh.colored_vertex(p, color_at(p.y));
            mesh.colored_vertex(center + out * (r + soft * 0.5), Color32::TRANSPARENT);
        }
    }
    let n = mesh.vertices.len() as u32;
    for i in (1..n).step_by(2) {
        let next = if i + 2 < n { i + 2 } else { 1 };
        mesh.add_triangle(0, i, next);
        mesh.add_triangle(i, i + 1, next + 1);
        mesh.add_triangle(i, next + 1, next);
    }
    mesh
}

/// Blend two colours (Color32 stores premultiplied alpha, so this blends premultiplied).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}


// ---------------------------------------------------------------------------
// SVG icons
// ---------------------------------------------------------------------------

pub const LOGO_SVG: &str = include_str!("../assets/ui/logo.svg");
pub const X_SVG: &str = include_str!("../assets/ui/tab-x.svg");

/// The tools' icons, in the order of `TOOL_SVGS`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Select,
    Frame,
    Pen,
    Eraser,
    Arrow,
    Circle,
    Square,
    Note,
    Comment,
}
const TOOL_SVGS: [&str; 9] = [
    include_str!("../assets/ui/tool-select.svg"),
    include_str!("../assets/ui/tool-frame.svg"),
    include_str!("../assets/ui/tool-pen.svg"),
    include_str!("../assets/ui/tool-eraser.svg"),
    include_str!("../assets/ui/tool-arrow.svg"),
    include_str!("../assets/ui/tool-circle.svg"),
    include_str!("../assets/ui/tool-square.svg"),
    include_str!("../assets/ui/tool-note.svg"),
    include_str!("../assets/ui/tool-comment.svg"),
];
/// Their size in the toolbar and in its lists, over the size they're drawn in (24).
const TOOL_SCALES: [f32; 2] = [18.0 / 24.0, 12.0 / 24.0];

/// Every tool's icon for the toolbar and for its lists, with its size in points.
pub struct ToolIcons {
    icons: Vec<[(egui::TextureHandle, egui::Vec2); 2]>,
    /// The button of the tool in use, under its icon.
    lit: (egui::TextureHandle, f32),
}

/// A toolbar button's side and corner radius.
pub const ITEM: f32 = 30.0;
pub const ITEM_RADIUS: f32 = 6.0;
/// The icon of the tool in use, top to bottom.
pub const ICON_LIT: [Color32; 2] = [Color32::from_rgb(0xd7, 0xd7, 0xd7), Color32::from_rgb(0xc5, 0x98, 0xff)];

/// Figma's "SELECTED TOOL": a purple gradient with three inner shadows, `w` pixels wide.
fn lit_button(w: usize) -> egui::ColorImage {
    let k = w as f32 / ITEM;
    let r = ITEM_RADIUS * k;
    let half = w as f32 * 0.5;
    let mut shape = vec![0f32; w * w];
    for (i, c) in shape.iter_mut().enumerate() {
        let q = |v: usize| (v as f32 + 0.5 - half).abs() - (half - r);
        let (qx, qy) = (q(i % w), q(i / w));
        let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
        *c = (0.5 - d).clamp(0.0, 1.0);
    }
    // How much shadow falls in from outside the shape moved down by `dy`.
    let inner = |blur: f32, dy: f32| {
        let sigma = blur * 0.4 * k; // (measured on Figma's own picture)
        let bell = |d: f32| (-d * d / (2.0 * sigma * sigma)).exp() / (sigma * std::f32::consts::TAU.sqrt());
        let across: Vec<f32> = (0..w).map(|d| bell(d as f32)).collect();
        let mut rows = vec![0f32; w * w];
        for (i, out) in rows.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            *out = (0..w).map(|n| shape[y * w + n] * across[x.abs_diff(n)]).sum();
        }
        let mut shade = vec![0f32; w * w];
        for y in 0..w {
            let down: Vec<f32> = (0..w).map(|n| bell(y as f32 - dy * k - n as f32)).collect();
            for x in 0..w {
                let light: f32 = (0..w).map(|n| rows[n * w + x] * down[n]).sum();
                shade[y * w + x] = (1.0 - light).clamp(0.0, 1.0);
            }
        }
        shade
    };
    let shadows = [
        (inner(21.0, -13.0), [0x31, 0x0f, 0x5e]),
        (inner(15.8, 0.0), [0x82, 0x47, 0xe8]),
        (inner(4.0, 0.0), [0xb9, 0x91, 0xff]),
    ];
    let pixels = (0..w * w).map(|i| {
        let t = ((i / w) as f32 + 0.5) / w as f32;
        let a = 0.25 + 0.75 * t;
        let mut px = [125.0 * t * a, 57.0 * t * a, 215.0 * t * a, 255.0 * a];
        for (shade, rgb) in &shadows {
            let s = shade[i];
            for (c, v) in px.iter_mut().zip([rgb[0], rgb[1], rgb[2], 255]) {
                *c += (v as f32 - *c) * s;
            }
        }
        let [r, g, b, a] = px.map(|c| (c * shape[i]).round() as u8);
        Color32::from_rgba_premultiplied(r, g, b, a)
    });
    egui::ColorImage::new([w, w], pixels.collect())
}

impl ToolIcons {
    /// The button of the tool in use. `t`: how much of it shows (0..1).
    pub fn paint_lit(&self, p: &Painter, rect: Rect, t: f32) {
        let ppp = p.ctx().pixels_per_point();
        let min = Pos2::new((rect.left() * ppp).round() / ppp, (rect.top() * ppp).round() / ppp);
        paint_icon(p, &self.lit.0, Rect::from_min_size(min, egui::Vec2::splat(self.lit.1)), Color32::WHITE.gamma_multiply(t));
    }

    /// `tint`: its colour at the top and at the bottom. `ink`: the pen's colour, a dot on its icon.
    pub fn paint(&self, p: &Painter, glyph: Glyph, center: Pos2, big: bool, tint: [Color32; 2], ink: Color32) {
        let (tex, size) = &self.icons[glyph as usize][if big { 0 } else { 1 }];
        let ppp = p.ctx().pixels_per_point();
        let min = center - *size * 0.5;
        let min = Pos2::new((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let mut mesh = Mesh::with_texture(tex.id());
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        mesh.add_rect_with_uv(Rect::from_min_size(min, *size), uv, tint[0]);
        // (Its corners: the two upper ones first.)
        for v in &mut mesh.vertices[2..] {
            v.color = tint[1];
        }
        p.add(mesh);
        if glyph == Glyph::Pen {
            let k = TOOL_SCALES[if big { 0 } else { 1 }];
            p.circle_filled(min + egui::vec2(20.07, 20.11) * k, 3.93 * k, ink);
        }
    }
}

/// Icons rasterized for the current display scale. Drawn white; tint when painting.
pub struct Icons {
    pub ppp: f32,
    pub logo: egui::TextureHandle,
    pub x: egui::TextureHandle,
    pub tools: Arc<ToolIcons>,
}

pub const LOGO_SIZE: egui::Vec2 = egui::vec2(153.0, 23.0);
pub const X_SIZE: egui::Vec2 = egui::vec2(6.912, 7.488);

impl Icons {
    pub fn get<'a>(slot: &'a mut Option<Icons>, ctx: &egui::Context) -> &'a Icons {
        let ppp = ctx.pixels_per_point();
        if slot.as_ref().is_none_or(|i| i.ppp != ppp) {
            let tex = |name: &str, svg: &str, size: egui::Vec2| {
                let w = (size.x * ppp).round().max(1.0) as usize;
                let h = (size.y * ppp).round().max(1.0) as usize;
                ctx.load_texture(name, svg_mask(svg, w, h), egui::TextureOptions::LINEAR)
            };
            let tools = TOOL_SVGS.map(|svg| {
                let (w, h) = view_box(svg).unwrap_or((24.0, 24.0));
                TOOL_SCALES.map(|k| {
                    // (Whole pixels, so it stays sharp.)
                    let size = (egui::vec2(w, h) * k * ppp).round() / ppp;
                    (tex("tool", svg, size), size)
                })
            });
            let side = (ITEM * ppp).round().max(1.0);
            let lit = ctx.load_texture("tool-lit", lit_button(side as usize), egui::TextureOptions::LINEAR);
            let tools = Arc::new(ToolIcons { icons: tools.into(), lit: (lit, side / ppp) });
            *slot = Some(Icons { ppp, logo: tex("logo", LOGO_SVG, LOGO_SIZE), x: tex("tab-x", X_SVG, X_SIZE), tools });
        }
        slot.as_ref().expect("just set")
    }
}

/// Paint a white mask texture into `rect`, tinted.
pub fn paint_icon(painter: &Painter, tex: &egui::TextureHandle, rect: Rect, tint: Color32) {
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(tex.id(), rect, uv, tint);
}

/// Fill the `<path d="...">` shapes of a simple SVG (absolute M/L/H/V/C/Z commands, which is
/// what Figma exports for these icons) into a white alpha mask of `w` x `h` pixels,
/// stretched to the viewBox like `preserveAspectRatio="none"`.
pub fn svg_mask(svg: &str, w: usize, h: usize) -> egui::ColorImage {
    let (vbw, vbh) = view_box(svg).unwrap_or((w as f32, h as f32));
    let (left, top) = view_origin(svg);
    let (sx, sy) = (w as f32 / vbw, h as f32 / vbh);
    let mut edges: Vec<(f32, f32, f32, f32)> = Vec::new(); // x0 y0 x1 y1 in pixels
    for d in path_data(svg) {
        for poly in parse_path(d) {
            for i in 0..poly.len() {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                edges.push(((a.0 - left) * sx, (a.1 - top) * sy, (b.0 - left) * sx, (b.1 - top) * sy));
            }
        }
    }

    // Scanline fill, non-zero winding, 4 sub-rows per pixel with exact horizontal coverage.
    const SUB: usize = 4;
    let mut cover = vec![0f32; w * h];
    let mut xs: Vec<(f32, i32)> = Vec::new();
    for py in 0..h {
        for s in 0..SUB {
            let y = py as f32 + (s as f32 + 0.5) / SUB as f32;
            xs.clear();
            for &(x0, y0, x1, y1) in &edges {
                if (y0 <= y) != (y1 <= y) {
                    let t = (y - y0) / (y1 - y0);
                    xs.push((x0 + (x1 - x0) * t, if y1 > y0 { 1 } else { -1 }));
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut wind = 0;
            for i in 0..xs.len() {
                let before = wind;
                wind += xs[i].1;
                if before == 0 && wind != 0 {
                    // span starts; find where winding returns to 0
                    let start = xs[i].0;
                    let mut wnd = wind;
                    let mut end = start;
                    for x in xs.iter().skip(i + 1) {
                        wnd += x.1;
                        if wnd == 0 {
                            end = x.0;
                            break;
                        }
                    }
                    add_span(&mut cover[py * w..(py + 1) * w], start, end, 1.0 / SUB as f32);
                }
            }
        }
    }
    let rgba: Vec<u8> = cover.iter().flat_map(|c| [255, 255, 255, (c.clamp(0.0, 1.0) * 255.0).round() as u8]).collect();
    egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba)
}

fn add_span(row: &mut [f32], x0: f32, x1: f32, weight: f32) {
    let x0 = x0.max(0.0);
    let x1 = x1.min(row.len() as f32);
    if x1 <= x0 {
        return;
    }
    let (i0, i1) = (x0.floor() as usize, x1.floor() as usize);
    if i0 == i1 {
        row[i0.min(row.len() - 1)] += (x1 - x0) * weight;
        return;
    }
    row[i0] += (i0 as f32 + 1.0 - x0) * weight;
    for c in row.iter_mut().take(i1).skip(i0 + 1) {
        *c += weight;
    }
    if i1 < row.len() {
        row[i1] += (x1 - i1 as f32) * weight;
    }
}

fn view_box(svg: &str) -> Option<(f32, f32)> {
    view_numbers(svg).map(|n| (n[2], n[3]))
}

/// Its left and top: not 0 moves the drawing in its box (the mouse icon looked off centre).
fn view_origin(svg: &str) -> (f32, f32) {
    view_numbers(svg).map_or((0.0, 0.0), |n| (n[0], n[1]))
}

fn view_numbers(svg: &str) -> Option<[f32; 4]> {
    let v = attr(svg, "viewBox")?;
    let n: Vec<f32> = v.split([' ', ',']).filter_map(|s| s.parse().ok()).collect();
    n.try_into().ok()
}

fn attr<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=\"");
    let start = s.find(&key)? + key.len();
    let end = s[start..].find('"')?;
    Some(&s[start..start + end])
}

/// `d` attributes of all `<path>` elements.
fn path_data(svg: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = svg;
    while let Some(i) = rest.find("<path") {
        rest = &rest[i + 5..];
        let tag_end = rest.find('>').unwrap_or(rest.len());
        if let Some(d) = attr(&rest[..tag_end], " d") {
            out.push(d);
        }
        rest = &rest[tag_end..];
    }
    out
}

/// Polygons of an absolute M/L/H/V/C/Z path (curves become short lines). Other commands end the current polygon.
fn parse_path(d: &str) -> Vec<Vec<(f32, f32)>> {
    let mut polys = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut pos = (0f32, 0f32);
    let mut cmd = 'M';
    let mut nums: Vec<f32> = Vec::new();
    let flush = |cmd: char, nums: &mut Vec<f32>, cur: &mut Vec<(f32, f32)>, polys: &mut Vec<Vec<(f32, f32)>>, pos: &mut (f32, f32)| {
        let mut i = 0;
        match cmd {
            'M' | 'L' => {
                while i + 1 < nums.len() {
                    if cmd == 'M' && i == 0 && cur.len() > 2 {
                        polys.push(std::mem::take(cur));
                    } else if cmd == 'M' && i == 0 {
                        cur.clear();
                    }
                    *pos = (nums[i], nums[i + 1]);
                    cur.push(*pos);
                    i += 2;
                }
            }
            'H' => {
                for &x in nums.iter() {
                    pos.0 = x;
                    cur.push(*pos);
                }
            }
            'V' => {
                for &y in nums.iter() {
                    pos.1 = y;
                    cur.push(*pos);
                }
            }
            'C' => {
                for c in nums.chunks_exact(6) {
                    let (p0, p1, p2, p3) = (*pos, (c[0], c[1]), (c[2], c[3]), (c[4], c[5]));
                    const STEPS: usize = 12;
                    for k in 1..=STEPS {
                        let t = k as f32 / STEPS as f32;
                        let s = 1.0 - t;
                        let (a, b, c, d) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
                        cur.push((a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1));
                    }
                    *pos = p3;
                }
            }
            'Z' => {
                if cur.len() > 2 {
                    if let Some(&first) = cur.first() {
                        *pos = first;
                    }
                    polys.push(std::mem::take(cur));
                }
            }
            _ => cur.clear(),
        }
        nums.clear();
    };
    let chars: Vec<char> = d.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_ascii_alphabetic() && ch != 'e' && ch != 'E' {
            flush(cmd, &mut nums, &mut cur, &mut polys, &mut pos);
            cmd = ch;
            if cmd == 'Z' || cmd == 'z' {
                flush('Z', &mut nums, &mut cur, &mut polys, &mut pos);
            }
            i += 1;
        } else if ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+' {
            let start = i;
            i += 1;
            let mut seen_dot = ch == '.';
            while i < chars.len() {
                let c = chars[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else if (c == 'e' || c == 'E') && i + 1 < chars.len() {
                    i += 1;
                    if chars[i] == '-' || chars[i] == '+' {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            let s: String = chars[start..i].iter().collect();
            if let Ok(n) = s.parse() {
                nums.push(n);
            }
        } else {
            i += 1;
        }
    }
    flush(cmd, &mut nums, &mut cur, &mut polys, &mut pos);
    if cur.len() > 2 {
        polys.push(cur);
    }
    polys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_and_x_rasterize() {
        for (svg, w, h) in [(LOGO_SVG, 306, 46), (X_SVG, 16, 16)] {
            let img = svg_mask(svg, w, h);
            let alpha: Vec<u8> = img.pixels().iter().map(|p| p.a()).collect();
            let filled = alpha.iter().filter(|&&a| a > 128).count();
            assert!(filled > w * h / 5 && filled < w * h * 4 / 5, "{filled} of {}", w * h);
        }
        // Logo: the first letter (E) fills the top-left corner.
        let img = svg_mask(LOGO_SVG, 306, 46);
        assert!(img.pixels()[2 * 306 + 2].a() > 200);
        // Gap between letters is empty.
        assert_eq!(img.pixels()[20 * 306 + 43].a(), 0);
    }

    /// Against Figma's own export of "SELECTED TOOL" (30 x 30, colour and alpha).
    #[test]
    fn lit_button_is_the_design() {
        let img = lit_button(30);
        for (x, y, want) in [(15, 2, [98, 58, 165, 167]), (4, 15, [77, 35, 139, 229]), (15, 25, [77, 34, 141, 252]), (15, 29, [126, 82, 199, 254])] {
            let got = img.pixels()[y * 30 + x].to_srgba_unmultiplied();
            for i in 0..4 {
                assert!(got[i].abs_diff(want[i]) <= 8, "{x},{y}: {got:?}, not {want:?}");
            }
        }
        assert!(img.pixels()[0].a() < 30, "round corners");
    }

    #[test]
    fn tools_rasterize() {
        for (i, svg) in TOOL_SVGS.iter().enumerate() {
            let img = svg_mask(svg, 72, 72);
            let filled = img.pixels().iter().filter(|p| p.a() > 128).count();
            assert!(filled > 72 * 72 / 12 && filled < 72 * 72 / 2, "{i}: {filled}");
        }
        // The circle: a ring with nothing in it.
        let img = svg_mask(TOOL_SVGS[Glyph::Circle as usize], 72, 72);
        let at = |x: usize, y: usize| img.pixels()[y * 72 + x].a();
        assert!(at(36, 3) > 200 && at(3, 36) > 200 && at(36, 68) > 200 && at(68, 36) > 200);
        assert_eq!((at(36, 36), at(2, 2)), (0, 0));
    }

    #[test]
    fn path_parser_handles_exponents() {
        let p = parse_path("M1 26H0L1.1365e-06 0L1 4.37115e-08L1 26Z");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].len(), 5);
        assert!(p[0][2].0 < 0.001 && p[0][2].1 == 0.0);
    }
}
