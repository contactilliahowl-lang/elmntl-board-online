//! Preferences (File menu): how the app behaves on this PC (settings.json) and how teammates
//! see you on live boards (profile.json): name, colour and cursor.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::theme;
use crate::ui::{galley, hover_t, ink_on};

/// Colours to pick from; whoever hasn't picked one gets one of them by their number.
pub const COLORS: [[u8; 3]; 8] = [
    [0xff, 0x9f, 0x6e],
    [0x7e, 0xe0, 0xb5],
    [0x7c, 0xc4, 0xff],
    [0xff, 0x86, 0xc8],
    [0xf2, 0xd8, 0x6a],
    [0xb4, 0x9c, 0xff],
    [0x6e, 0xe7, 0xe7],
    [0xff, 0x6e, 0x6e],
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Prefs {
    /// The welcome screen at launch.
    pub splash: bool,
    /// Zooming eases, a thrown view glides on, flying to places. Off: the view is there at once.
    pub smooth: bool,
    /// Moving and resizing snap to the edges of other things (`snap.rs`).
    pub snap: bool,
    /// The purple text above the toolbar (saved, copied, downloading ...). The glow stays without it.
    pub messages: bool,
    /// The pen's colour (sRGB) and size, and the eraser's size (pixels on screen).
    pub pen_color: [u8; 3],
    pub pen_size: f32,
    pub eraser_size: f32,
    /// The rectangle tool's corner rounding (pixels on screen, Ctrl+scroll).
    pub shape_round: f32,
    /// The arrow's line size (pixels on screen, Ctrl+scroll), apart from the pen's.
    pub shape_size: f32,
    /// Frames per second for image sequences (the last one picked).
    pub seq_fps: u32,
    /// The frame tool's format (`frames::RATIOS`), the last one picked.
    pub frame: u8,
    /// Size of everything around the board (menu, toolbar, windows ...) in percent: `App::hud_zoom`.
    pub hud: u32,
    /// Frame rate cap: the most frames per second (`FPS_CAPS`; the screen's own refresh rate
    /// limits it too: vsync).
    pub fps: u32,
    /// Opening the app again opens another window (each joins live as another person). Off: the
    /// open window comes forward instead (`inbox::hand_to_open_window`).
    pub many_windows: bool,
    /// New pictures and videos come in sized to the view (at most 60 % of the window, never
    /// bigger than real). Off: at 100 %, their real size (Illia, 21 Dec).
    pub fit_new: bool,
    /// Another app in front: at most this many frames per second (0 = as when in front). Videos
    /// still play (25 Dec: the PC stuttered with the app open).
    pub background_fps: u32,
    /// Videos decoding at once, at most (the biggest on screen first; the rest keep their picture).
    pub max_videos: u32,
    /// Shortcuts that differ from the defaults (Preferences > Hotkeys, `hotkeys.rs`).
    pub hotkeys: crate::hotkeys::Hotkeys,
}

/// The frame rate caps to pick from (Illia, 21 Dec).
pub const FPS_CAPS: [u32; 6] = [60, 90, 120, 180, 240, 360];
/// In the background: 30, 60 or no cap of its own (0).
pub const BACKGROUND_FPS: [u32; 3] = [30, 60, 0];
pub const MAX_VIDEOS: [u32; 4] = [12, 24, 36, 60];

/// The sizes there are.
pub const HUD_SIZES: std::ops::RangeInclusive<u32> = 50..=200;
/// A new size is used once it hasn't changed for this long: "+" stays under the mouse until then.
const HUD_WAIT: f64 = 0.6;

impl Default for Prefs {
    fn default() -> Self {
        Prefs { splash: true, smooth: true, snap: true, messages: true, pen_color: [0xff; 3], pen_size: 4.0, eraser_size: 20.0, shape_round: 0.0, shape_size: 4.0, seq_fps: 30, frame: crate::frames::WIDE, hud: 100, fps: 120, many_windows: false, fit_new: true, background_fps: 30, max_videos: 24, hotkeys: Default::default() }
    }
}

fn path() -> std::path::PathBuf {
    crate::ffmpeg::app_dir().join("settings.json")
}

impl Prefs {
    pub fn load() -> Prefs {
        std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// The time between two frames at the cap (a broken settings file: 120 fps).
    pub fn min_frame(&self) -> std::time::Duration {
        let fps = if FPS_CAPS.contains(&self.fps) { self.fps } else { 120 };
        std::time::Duration::from_nanos(1_000_000_000 / fps as u64)
    }

    /// Another app in front: the time between two frames at least (None: no cap of its own).
    pub fn background_frame(&self) -> Option<std::time::Duration> {
        let fps = if BACKGROUND_FPS.contains(&self.background_fps) { self.background_fps } else { 30 };
        (fps > 0).then(|| std::time::Duration::from_nanos(1_000_000_000 / fps as u64))
    }

    /// Videos decoding at once, at most.
    pub fn decoders(&self) -> usize {
        if MAX_VIDEOS.contains(&self.max_videos) { self.max_videos as usize } else { 24 }
    }

    pub fn save(&self) {
        let r = serde_json::to_vec_pretty(self).map_err(std::io::Error::other).and_then(|b| std::fs::write(path(), b));
        if let Err(e) = r {
            log::warn!("can't write settings.json: {e}");
        }
    }
}

/// A cursor teammates can have. To add one: a square PNG (128 x 128, transparent) in
/// assets/cursors and a line in `SKINS`.
pub struct Skin {
    /// Saved and sent (never change it): lowercase letters, digits, '-'.
    pub id: &'static str,
    pub name: &'static str,
    png: &'static [u8],
    /// The point that points, in the picture's own pixels if it were 32 x 32.
    tip: [f32; 2],
    /// White parts take the person's colour. False: drawn in its own colours.
    tinted: bool,
}

/// Size on screen.
pub const SKIN_SIZE: f32 = 32.0;

/// My colour until I pick one (the preferences show it so).
pub const MY_DEFAULT_COLOR: [u8; 3] = [0xc2, 0xbc, 0xff];

macro_rules! png {
    ($id:literal) => {
        include_bytes!(concat!("../assets/cursors/", $id, ".png"))
    };
}

/// The first one is everybody's until they pick another (and for ones this version doesn't know).
pub static SKINS: [Skin; 7] = [
    Skin { id: "arrow", name: "Arrow", png: png!("arrow"), tip: [2.0, 2.0], tinted: true },
    // (Made for this app.)
    Skin { id: "block", name: "Block", png: png!("block"), tip: [0.5, 0.5], tinted: true },
    Skin { id: "cat", name: "Cat", png: png!("cat"), tip: [4.1, 0.6], tinted: true },
    Skin { id: "paw", name: "Paw", png: png!("paw"), tip: [10.0, 0.3], tinted: false },
    Skin { id: "palochka", name: "Palochka", png: png!("palochka"), tip: [3.5, 0.4], tinted: false },
    Skin { id: "round", name: "Round", png: png!("round"), tip: [2.6, 2.6], tinted: true },
    // (Illia's, 23 Dec: the spiky E. Points with its top-left spike.)
    Skin { id: "eduard", name: "Eduard", png: png!("eduard"), tip: [5.3, 2.1], tinted: true },
];

pub fn skin(id: Option<&str>) -> &'static Skin {
    SKINS.iter().find(|s| Some(s.id) == id).unwrap_or(&SKINS[0])
}

impl Skin {
    /// Its picture at the exact size on this screen (kept in egui's memory), and where in it
    /// there's something to see (as if it were 32 x 32).
    fn texture(&self, ctx: &egui::Context) -> (egui::TextureHandle, Rect) {
        let px = (SKIN_SIZE * ctx.pixels_per_point()).round().max(1.0) as u32;
        let key = egui::Id::unique(("cursor-skin", self.id, px));
        if let Some(t) = ctx.data(|d| d.get_temp(key)) {
            return t;
        }
        let mut img = image::load_from_memory(self.png).map(|i| i.to_rgba32f()).unwrap_or_else(|_| image::Rgba32FImage::new(1, 1));
        let to = SKIN_SIZE / img.width() as f32;
        let mut seen = Rect::NOTHING;
        for (x, y, _) in img.enumerate_pixels().filter(|(_, _, p)| p[3] > 0.5) {
            seen.extend_with(Pos2::new(x as f32, y as f32) * to);
            seen.extend_with(Pos2::new(x as f32 + 1.0, y as f32 + 1.0) * to);
        }
        // Premultiplied, or the edges would get a light rim when it's made smaller.
        for p in img.pixels_mut() {
            let a = p[3];
            (p[0], p[1], p[2]) = (p[0] * a, p[1] * a, p[2] * a);
        }
        let img = image::imageops::resize(&img, px, px, image::imageops::FilterType::Triangle);
        let b = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        let pixels = img.pixels().map(|p| Color32::from_rgba_premultiplied(b(p[0]), b(p[1]), b(p[2]), b(p[3]))).collect();
        let img = egui::ColorImage::new([px as usize; 2], pixels);
        let t = ctx.load_texture(format!("cursor-{}", self.id), img, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(key, (t.clone(), seen)));
        (t, seen)
    }

    /// Its picture as a Windows pointer, `px` square (straight RGBA, tinted), and its tip.
    pub fn pointer_image(&self, px: u32, color: [u8; 3]) -> (Vec<u8>, [u16; 2]) {
        let mut img = image::load_from_memory(self.png).map(|i| i.to_rgba32f()).unwrap_or_else(|_| image::Rgba32FImage::new(1, 1));
        for p in img.pixels_mut() {
            let a = p[3];
            (p[0], p[1], p[2]) = (p[0] * a, p[1] * a, p[2] * a);
        }
        let img = image::imageops::resize(&img, px, px, image::imageops::FilterType::Triangle);
        let tint = if self.tinted { color.map(|c| c as f32 / 255.0) } else { [1.0; 3] };
        let mut out = Vec::with_capacity((px * px * 4) as usize);
        for p in img.pixels() {
            let a = p[3];
            for (i, t) in tint.iter().enumerate() {
                let v = if a > 0.0 { p[i] / a * t } else { 0.0 };
                out.push((v * 255.0).round().clamp(0.0, 255.0) as u8);
            }
            out.push((a * 255.0).round().clamp(0.0, 255.0) as u8);
        }
        let k = px as f32 / SKIN_SIZE;
        let tip = |v: f32| (v * k).round().clamp(0.0, px as f32 - 1.0) as u16;
        (out, [tip(self.tip[0]), tip(self.tip[1])])
    }

    fn paint(&self, p: &egui::Painter, rect: Rect, color: Color32) {
        theme::paint_icon(p, &self.texture(p.ctx()).0, rect, if self.tinted { color } else { Color32::WHITE });
    }
}

/// Someone's cursor with their name, its tip at `at`.
pub fn paint_cursor(p: &egui::Painter, at: Pos2, name: &str, color: Color32, skin: &Skin) {
    let corner = at - Vec2::from(skin.tip);
    skin.paint(p, Rect::from_min_size(corner, Vec2::splat(SKIN_SIZE)), color);
    let ink = ink_on(color);
    let g = galley(p.ctx(), name, theme::rubik(12.0), ink);
    // The name at the picture's lower right corner.
    let seen = skin.texture(p.ctx()).1;
    let r = Rect::from_min_size(corner + seen.max.to_vec2() - Vec2::new(1.5, 2.0), g.size() + Vec2::new(12.0, 6.0));
    p.rect_filled(r, 6.0, color);
    p.galley(r.min + Vec2::new(6.0, 3.0), g, ink);
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    General,
    Profile,
    Hotkeys,
}

/// The open window.
pub struct Dialog {
    pub tab: Tab,
    name: String,
    /// The size that was just set, and when (not in use yet).
    hud: Option<(u32, f64)>,
    keys: KeysTab,
    /// Switching tabs: the window's width and the tab highlight glide, the new tab fades in.
    shown: Tab,
    switch: Option<Switch>,
    /// What was drawn last frame: content width, tab highlight, the content's height.
    width_now: f32,
    pill_now: Option<Rect>,
    inner_h: f32,
}

/// A tab switch going on: from where, since when (egui time).
struct Switch {
    width: f32,
    pill: Option<Rect>,
    start: f64,
}

/// How long a tab switch glides (seconds).
const SWITCH_SECS: f64 = 0.22;

impl Dialog {
    pub fn new(name: &str) -> Dialog {
        let (shown, switch, width_now, pill_now, inner_h) = (Tab::General, None, WIDTH, None, HEIGHT);
        Dialog { tab: Tab::General, name: name.to_string(), hud: None, keys: KeysTab::default(), shown, switch, width_now, pill_now, inner_h }
    }

    /// Hotkeys: a shortcut waits for keys (`App::on_window_event` hands them to `record_key`).
    pub fn recording(&self) -> bool {
        self.tab == Tab::Hotkeys && self.keys.rec.is_some()
    }
}

const WIDTH: f32 = 492.0;
/// The Hotkeys tab: groups on the left, a group's shortcuts on the right (Figma, design B).
const KEYS_WIDTH: f32 = 780.0;
const HEIGHT: f32 = 700.0; // (the General tab, all its rows)

pub fn draw(app: &mut App, ctx: &egui::Context) {
    let Some(mut d) = app.prefs_dialog.take() else { return };
    let before = app.prefs.clone();
    let mut close = false;
    let now = ctx.input(|i| i.time);
    let width_of = |t: Tab| if t == Tab::Hotkeys { KEYS_WIDTH } else { WIDTH };
    // A new tab (a click, or a test step): glide from what's showing now.
    if d.tab != d.shown {
        d.switch = Some(Switch { width: d.width_now, pill: d.pill_now, start: now });
        d.shown = d.tab;
    }
    // Eased (fast, then settling): 0 -> 1.
    let e = d.switch.as_ref().map_or(1.0, |s| {
        let p = ((now - s.start) / SWITCH_SECS).clamp(0.0, 1.0) as f32;
        1.0 - (1.0 - p).powi(3)
    });
    if e >= 1.0 {
        d.switch = None;
    } else {
        ctx.request_repaint();
    }
    let target = width_of(d.tab);
    let width = d.switch.as_ref().map_or(target, |s| egui::lerp(s.width..=target, e));
    d.width_now = width;

    // Placed by us, from sizes we know this frame (egui's centring uses last frame's size: a jump).
    const PAD: f32 = 24.0;
    let outer = Vec2::new(width + PAD * 2.0, d.inner_h + PAD * 2.0);
    let screen = ctx.content_rect();
    let min = (screen.center() - outer * 0.5).max(screen.min + Vec2::splat(8.0)).round();
    let area = egui::Modal::default_area(egui::Id::unique("preferences")).anchor(Align2::LEFT_TOP, min - screen.min);
    let modal = egui::Modal::new(egui::Id::unique("preferences")).area(area).backdrop_color(Color32::from_black_alpha(150)).frame(egui::Frame::NONE);
    let resp = modal.show(ctx, |ui| {
        let (rect, _) = ui.allocate_exact_size(outer, Sense::hover());
        ui.painter().rect_filled(rect, 20.0, Color32::from_rgb(0x12, 0x13, 0x16));
        ui.painter().rect_stroke(rect, 20.0, Stroke::new(1.0, theme::ZOOM_BORDER), StrokeKind::Inside);
        let inner = rect.shrink(PAD);
        // The content at its own final width, cut off at the window's edge while it grows.
        let clip = rect.shrink(1.0).intersect(ui.clip_rect());
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(inner.min, Vec2::new(target, f32::INFINITY))));
        body.set_clip_rect(clip);
        body.set_width(target);
        body.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        // Title and close at the window's width (the X rides on its edge).
        let (head, _) = body.allocate_exact_size(Vec2::new(target, 24.0), Sense::hover());
        let mut top = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(head.min, Vec2::new(width, head.height()))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        top.set_clip_rect(clip);
        top.label(text("Preferences", 18.0, theme::WHITE));
        top.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (r, x) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
            let c = theme::lerp_color(theme::GREY, Color32::WHITE, hover_t(ui.ctx(), &x));
            for s in [-1.0, 1.0] {
                let v = Vec2::new(4.5, 4.5 * s);
                ui.painter().line_segment([r.center() - v, r.center() + v], Stroke::new(1.5, c));
            }
            close = x.clicked();
        });
        let ui = &mut body;
        ui.add_space(4.0);
        // The highlight goes under the labels, sliding from the old tab to the new one.
        let pill_at = ui.painter().add(egui::Shape::Noop);
        let mut pill = None;
        ui.horizontal(|ui| {
            for (tab, label) in [(Tab::General, "General"), (Tab::Profile, "Profile"), (Tab::Hotkeys, "Hotkeys")] {
                let (resp, r) = tab_button(ui, label, d.tab == tab, e);
                if d.tab == tab {
                    pill = Some(r);
                }
                if resp.clicked() && d.tab != tab {
                    d.tab = tab;
                    d.keys.rec = None;
                }
            }
        });
        if let Some(to) = pill {
            let from = d.switch.as_ref().and_then(|s| s.pill).unwrap_or(to);
            let r = Rect::from_min_max(from.min.lerp(to.min, e), from.max.lerp(to.max, e));
            ui.painter().set(pill_at, egui::Shape::rect_filled(r, 9.0, theme::BUTTON_FILL));
            d.pill_now = Some(r);
        }
        ui.add_space(10.0);
        // The new tab fades in.
        ui.multiply_opacity(0.25 + 0.75 * e);
        match d.tab {
            Tab::General => general(app, ui, &mut d),
            Tab::Profile => profile(app, ui, &mut d),
            Tab::Hotkeys => hotkeys_tab(app, ui, &mut d),
        }
        // (At least HEIGHT; it never shrinks while the window is open, so switching tabs can't
        // move it up or down.)
        d.inner_h = d.inner_h.max((ui.min_rect().bottom() - inner.top()).ceil());
    });
    if let Some((size, at)) = d.hud {
        let (busy, time) = ctx.input(|i| (i.pointer.any_down(), i.time));
        if close || resp.should_close() || (!busy && time - at > HUD_WAIT) {
            app.prefs.hud = size;
            d.hud = None;
        } else {
            ctx.request_repaint();
        }
    }
    if app.prefs != before {
        app.prefs.save();
        app.motion.smooth = app.prefs.smooth;
    }
    if close || resp.should_close() {
        app.set_profile_name(&d.name);
    } else {
        app.prefs_dialog = Some(d);
    }
    // (Not for every step of a drag in the colour picker.)
    if !ctx.input(|i| i.pointer.any_down()) {
        app.profile.save_if_changed();
    }
}

fn text(s: &str, size: f32, color: Color32) -> egui::RichText {
    egui::RichText::new(s).font(theme::rubik(size)).color(color)
}

/// A tab's label (the highlight under the active one is drawn by `draw`, sliding). `e`: how far
/// a switch has come (0 -> 1), the active label turns white with it.
fn tab_button(ui: &mut egui::Ui, label: &str, active: bool, e: f32) -> (egui::Response, Rect) {
    let g = galley(ui.ctx(), label, theme::rubik(14.0), Color32::PLACEHOLDER);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 26.0, 30.0), Sense::click());
    let t = hover_t(ui.ctx(), &resp);
    if !active {
        ui.painter().rect_filled(r, 9.0, theme::BUTTON_FILL.gamma_multiply(0.5 * t));
    }
    let color = theme::lerp_color(theme::GREY, theme::WHITE, if active { e.max(t) } else { t });
    ui.painter().galley(r.center() - g.size() * 0.5, g, color);
    (resp, r)
}

fn general(app: &mut App, ui: &mut egui::Ui, d: &mut Dialog) {
    let p = &mut app.prefs;
    toggle(ui, "Show splash screen", "The greeting when the app starts", &mut p.splash);
    toggle(ui, "Smooth movement", "Zoom and panning glide to a stop. Off = reduced motion", &mut p.smooth);
    toggle(ui, "Snap to edges", "Moving and resizing pull onto the edges and centres of other things", &mut p.snap);
    toggle(ui, "Text messages", "Purple notes above the toolbar. Off = only the purple glow", &mut p.messages);
    toggle(ui, "Several windows at once", "Each one joins live as another person. Off = shows the open one", &mut p.many_windows);
    toggle(ui, "New pictures fit the view", "Their size follows your zoom. Off = they come in at 100%", &mut p.fit_new);
    hud_size(ui, p.hud, &mut d.hud);
    choices(ui, "Frame rate cap", "Frames per second, at most", &FPS_CAPS.map(|c| (c, c.to_string())), 40.0, &mut p.fps);
    let bg = BACKGROUND_FPS.map(|c| (c, if c == 0 { "No cap".to_string() } else { c.to_string() }));
    choices(ui, "In the background", "Frames per second while another app is in front", &bg, 58.0, &mut p.background_fps);
    let videos = MAX_VIDEOS.map(|c| (c, c.to_string()));
    choices(ui, "Videos at once", "The biggest on screen play, the rest keep their picture", &videos, 40.0, &mut p.max_videos);
}

/// A setting with a few choices: one small button each, the one in use filled.
fn choices(ui: &mut egui::Ui, title: &str, about: &str, options: &[(u32, String)], w: f32, value: &mut u32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::hover());
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    p.galley(r.min + Vec2::new(0.0, 8.0), galley(&ctx, title, theme::rubik(15.0), theme::WHITE), theme::WHITE);
    p.galley(r.min + Vec2::new(0.0, 30.0), galley(&ctx, about, theme::rubik(12.5), theme::GREY), theme::GREY);
    let gap = 4.0;
    let mut x = r.right() - (w + gap) * options.len() as f32 + gap;
    for (cap, label) in options {
        let cap = *cap;
        let cell = Rect::from_min_size(Pos2::new(x, r.center().y - 14.0), Vec2::new(w, 28.0));
        x += w + gap;
        let resp = ui.interact(cell, egui::Id::unique((title, cap)), Sense::click());
        let on = *value == cap;
        let t = hover_t(&ctx, &resp);
        let p = ui.painter();
        p.rect_filled(cell, 8.0, if on { theme::LILAC } else { theme::BUTTON_FILL.gamma_multiply(0.6 + 0.4 * t) });
        let ink = if on { Color32::from_rgb(0x14, 0x12, 0x22) } else { theme::lerp_color(theme::GREY, Color32::WHITE, t) };
        let g = galley(&ctx, label, theme::rubik(13.0), ink);
        p.galley(cell.center() - g.size() * 0.5, g, ink);
        if resp.clicked() {
            *value = cap;
        }
    }
}

/// Interface size: "-", the number (click it to type, or drag it), "+".
fn hud_size(ui: &mut egui::Ui, used: u32, new: &mut Option<(u32, f64)>) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::hover());
    let ctx = ui.ctx().clone();
    let p = ui.painter();
    p.galley(r.min + Vec2::new(0.0, 8.0), galley(&ctx, "Interface size", theme::rubik(15.0), theme::WHITE), theme::WHITE);
    let about = "Menu, toolbar, tabs, text and windows, all together";
    p.galley(r.min + Vec2::new(0.0, 30.0), galley(&ctx, about, theme::rubik(12.5), theme::GREY), theme::GREY);
    let before = new.map_or(used, |n| n.0);
    let mut size = before;
    let cell = |x: f32, w: f32| Rect::from_min_size(Pos2::new(r.right() - x, r.center().y - 14.0), Vec2::new(w, 28.0));
    for (x, sign) in [(134.0, -1), (28.0, 1)] {
        let cell = cell(x, 28.0);
        let resp = ui.interact(cell, egui::Id::unique(("hud-size", sign)), Sense::click());
        let t = hover_t(&ctx, &resp);
        let p = ui.painter();
        p.rect_filled(cell, 8.0, theme::BUTTON_FILL.gamma_multiply(0.6 + 0.4 * t));
        let s = Stroke::new(1.5, theme::lerp_color(theme::GREY, Color32::WHITE, t));
        let c = cell.center();
        p.line_segment([c - Vec2::new(4.5, 0.0), c + Vec2::new(4.5, 0.0)], s);
        if sign > 0 {
            p.line_segment([c - Vec2::new(0.0, 4.5), c + Vec2::new(0.0, 4.5)], s);
        }
        if resp.clicked() {
            // (On to the next ten.)
            size = if sign > 0 { size / 10 * 10 + 10 } else { (size - 1) / 10 * 10 };
        }
    }
    ui.scope(|ui| {
        ui.style_mut().override_font_id = Some(theme::rubik(14.0));
        let number = egui::DragValue::new(&mut size).range(HUD_SIZES).suffix(" %").update_while_editing(false);
        ui.put(cell(101.0, 68.0), number).on_hover_text("Click to type a number, or drag it");
    });
    size = size.clamp(*HUD_SIZES.start(), *HUD_SIZES.end());
    if size != before {
        *new = Some((size, ctx.input(|i| i.time)));
    }
}

/// A setting with a switch; the whole row can be clicked.
fn toggle(ui: &mut egui::Ui, title: &str, about: &str, on: &mut bool) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let ctx = ui.ctx().clone();
    let hot = hover_t(&ctx, &resp);
    let t = ctx.animate_bool_with_time(resp.id.with("on"), *on, 0.15);
    let p = ui.painter();
    p.rect_filled(r.expand2(Vec2::new(10.0, 0.0)), 10.0, theme::BUTTON_FILL.gamma_multiply(0.45 * hot));
    p.galley(r.min + Vec2::new(0.0, 8.0), galley(&ctx, title, theme::rubik(15.0), theme::WHITE), theme::WHITE);
    p.galley(r.min + Vec2::new(0.0, 30.0), galley(&ctx, about, theme::rubik(12.5), theme::GREY), theme::GREY);
    let sw = Rect::from_center_size(Pos2::new(r.right() - 20.0, r.center().y), Vec2::new(40.0, 22.0));
    p.rect_filled(sw, 11.0, theme::lerp_color(theme::DARK_GREY, theme::LILAC, t));
    let knob = theme::lerp_color(theme::WHITE, Color32::from_rgb(0x14, 0x12, 0x22), t);
    p.circle_filled(Pos2::new(egui::lerp(sw.left() + 11.0..=sw.right() - 11.0, t), sw.center().y), 7.5, knob);
}

fn profile(app: &mut App, ui: &mut egui::Ui, d: &mut Dialog) {
    ui.label(text("Display name", 13.0, theme::GREY));
    let name = ui.add(
        egui::TextEdit::singleline(&mut d.name)
            .hint_text(app.profile.name.as_str())
            .font(theme::rubik(15.0))
            .char_limit(40)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(10, 8)),
    );
    if name.lost_focus() {
        app.set_profile_name(&d.name);
        d.name = app.profile.name.clone();
    }
    ui.add_space(6.0);
    ui.label(text("Your color", 13.0, theme::GREY));
    ui.horizontal(|ui| colors(ui, &mut app.profile.color));
    ui.add_space(6.0);
    ui.label(text("Your cursor", 13.0, theme::GREY));
    let [r, g, b] = app.profile.color.unwrap_or(MY_DEFAULT_COLOR);
    let color = Color32::from_rgb(r, g, b);
    let now = skin(app.profile.skin.as_deref()).id;
    ui.horizontal_wrapped(|ui| {
        // (All of them in one row: narrower tiles when there are more.)
        let gap = ui.spacing().item_spacing.x;
        let n = SKINS.len() as f32;
        let w = ((ui.available_width() - gap * (n - 1.0)) / n).floor().clamp(56.0, 75.0);
        for s in &SKINS {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 74.0), Sense::click());
            let on = s.id == now;
            let t = hover_t(ui.ctx(), &resp);
            let p = ui.painter();
            p.rect_filled(r, 10.0, theme::BUTTON_FILL.gamma_multiply(if on { 0.9 } else { 0.35 + 0.4 * t }));
            if on {
                p.rect_stroke(r, 10.0, Stroke::new(1.5, theme::LILAC), StrokeKind::Inside);
            }
            // (What there is to see goes in the middle.)
            let middle = s.texture(ui.ctx()).1.center().to_vec2();
            s.paint(p, Rect::from_min_size(r.center() - Vec2::new(0.0, 9.0) - middle, Vec2::splat(SKIN_SIZE)), color);
            let ink = if on { theme::WHITE } else { theme::GREY };
            p.text(r.center_bottom() - Vec2::new(0.0, 8.0), Align2::CENTER_BOTTOM, s.name, theme::rubik(12.0), ink);
            if resp.clicked() {
                app.profile.skin = Some(s.id.into());
            }
        }
    });
    toggle(ui, "My cursor for me too", "Your own pointer is this cursor too, not only for others", &mut app.profile.own_skin);
    ui.add_space(4.0);
    // How it looks to them.
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 76.0), Sense::hover());
    let p = ui.painter().with_clip_rect(r);
    p.rect_filled(r, 10.0, theme::BG32);
    p.text(r.left_center() + Vec2::new(16.0, 0.0), Align2::LEFT_CENTER, "Teammates see", theme::rubik(13.0), theme::GREY);
    let shown = if d.name.trim().is_empty() { &app.profile.name } else { d.name.trim() };
    paint_cursor(&p, r.center() - Vec2::new(40.0, 20.0), shown, color, skin(app.profile.skin.as_deref()));
    if app.old_server_here() {
        ui.label(text("The board server is an older version: others see this once it's updated", 12.5, theme::LILAC));
    }
}

fn colors(ui: &mut egui::Ui, picked: &mut Option<[u8; 3]>) {
    let dot = |ui: &mut egui::Ui, on: bool| {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let ring = if on { 1.0 } else { 0.35 * hover_t(ui.ctx(), &resp) };
        ui.painter().circle_stroke(r.center(), 14.5, Stroke::new(1.5, Color32::WHITE.gamma_multiply(ring)));
        (r.center(), resp)
    };
    for c in COLORS {
        let (at, resp) = dot(ui, *picked == Some(c));
        ui.painter().circle_filled(at, 11.0, Color32::from_rgb(c[0], c[1], c[2]));
        if resp.clicked() {
            *picked = Some(c);
        }
    }
    // Any colour.
    let own = picked.filter(|c| !COLORS.contains(c));
    let (at, resp) = dot(ui, own.is_some());
    let mut wheel = egui::Mesh::default();
    wheel.colored_vertex(at, Color32::WHITE);
    const N: u32 = 48;
    for i in 0..=N {
        let t = i as f32 / N as f32;
        wheel.colored_vertex(at + Vec2::angled(t * std::f32::consts::TAU) * 11.0, egui::epaint::Hsva::new(t, 0.75, 1.0, 1.0).into());
        if i > 0 {
            wheel.add_triangle(0, i, i + 1);
        }
    }
    ui.painter().add(wheel);
    if let Some([r, g, b]) = own {
        ui.painter().circle_filled(at, 7.5, Color32::from_rgb(r, g, b));
    }
    let resp = resp.on_hover_text("Any color");
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x1a, 0x1b, 0x1f))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(14.0)
        .inner_margin(egui::Margin::same(12));
    egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(6.0)
        .frame(frame)
        .show(|ui| any_color(ui, picked));
}

/// "#b49cff", "b49cff" or "fff".
fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    let s: String = if s.len() == 3 { s.chars().flat_map(|c| [c, c]).collect() } else { s.to_string() };
    let v = u32::from_str_radix(&s, 16).ok().filter(|_| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Saturation and brightness, hue, hex code.
fn any_color(ui: &mut egui::Ui, picked: &mut Option<[u8; 3]>) {
    use egui::epaint::Hsva;
    #[derive(Clone)]
    struct State {
        rgb: [u8; 3],
        /// Kept apart: grey and black have no hue.
        hsv: [f32; 3],
        hex: String,
    }
    let hex = |[r, g, b]: [u8; 3]| format!("#{r:02x}{g:02x}{b:02x}");
    let fresh = |rgb: [u8; 3]| {
        let c = Hsva::from_srgb(rgb);
        State { rgb, hsv: [c.h, c.s, c.v], hex: hex(rgb) }
    };
    let rgb = picked.unwrap_or(COLORS[5]);
    let key = egui::Id::unique("any-color");
    let mut st = ui.data(|d| d.get_temp::<State>(key)).filter(|s| s.rgb == rgb).unwrap_or_else(|| fresh(rgb));
    let color = |h: f32, s: f32, v: f32| Color32::from(Hsva::new(h, s, v, 1.0));
    let mut moved = false;
    ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);

    let (r, resp) = ui.allocate_exact_size(Vec2::new(216.0, 150.0), Sense::click_and_drag());
    if let Some(at) = resp.interact_pointer_pos() {
        st.hsv[1] = ((at.x - r.left()) / r.width()).clamp(0.0, 1.0);
        st.hsv[2] = 1.0 - ((at.y - r.top()) / r.height()).clamp(0.0, 1.0);
        moved = true;
    }
    const N: u32 = 24;
    let mut m = egui::Mesh::default();
    for y in 0..=N {
        for x in 0..=N {
            let (u, v) = (x as f32 / N as f32, y as f32 / N as f32);
            m.colored_vertex(r.lerp_inside(Vec2::new(u, v)), color(st.hsv[0], u, 1.0 - v));
            if x > 0 && y > 0 {
                let i = y * (N + 1) + x;
                m.add_triangle(i - N - 2, i - N - 1, i - 1);
                m.add_triangle(i - N - 1, i - 1, i);
            }
        }
    }
    ui.painter().add(m);
    let dot = r.lerp_inside(Vec2::new(st.hsv[1], 1.0 - st.hsv[2]));

    let (bar, resp) = ui.allocate_exact_size(Vec2::new(216.0, 12.0), Sense::click_and_drag());
    if let Some(at) = resp.interact_pointer_pos() {
        st.hsv[0] = ((at.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
        moved = true;
    }
    let mut m = egui::Mesh::default();
    for i in 0..=36u32 {
        let t = i as f32 / 36.0;
        m.colored_vertex(bar.lerp_inside(Vec2::new(t, 0.0)), color(t, 1.0, 1.0));
        m.colored_vertex(bar.lerp_inside(Vec2::new(t, 1.0)), color(t, 1.0, 1.0));
        if i > 0 {
            m.add_triangle(i * 2 - 2, i * 2 - 1, i * 2);
            m.add_triangle(i * 2 - 1, i * 2, i * 2 + 1);
        }
    }
    ui.painter().add(m);
    if moved {
        let c = color(st.hsv[0], st.hsv[1], st.hsv[2]);
        st.rgb = [c.r(), c.g(), c.b()];
        st.hex = hex(st.rgb);
    }
    let [cr, cg, cb] = st.rgb;
    let knob = |at: Pos2, size: f32, fill: Color32| {
        ui.painter().circle(at, size, fill, Stroke::new(2.0, Color32::WHITE));
        ui.painter().circle_stroke(at, size + 1.5, Stroke::new(1.0, Color32::from_black_alpha(120)));
    };
    knob(dot, 7.0, Color32::from_rgb(cr, cg, cb));
    knob(bar.lerp_inside(Vec2::new(st.hsv[0], 0.5)), 7.0, color(st.hsv[0], 1.0, 1.0));

    let field = ui.add(
        egui::TextEdit::singleline(&mut st.hex)
            .font(theme::rubik(14.0))
            .char_limit(7)
            .desired_width(216.0)
            .margin(egui::Margin::symmetric(10, 7)),
    );
    if field.changed()
        && let Some(rgb) = parse_hex(&st.hex)
    {
        st = State { hex: st.hex, ..fresh(rgb) };
        moved = true;
    } else if field.lost_focus() {
        st.hex = hex(st.rgb);
    }
    if moved {
        *picked = Some(st.rgb);
    }
    // (Not picked yet, only looked at: nothing to remember.)
    ui.data_mut(|d| d.insert_temp(key, st));
}

// ---------------------------------------------------------------------------
// Hotkeys (27 Dec, Figma "ELMNTL Board" Page 3, design B, his pick: "make sure it supports ctrl+x
// shift+x alt+x like binds"). Groups on the left, two places for a shortcut per action, a small
// window waits for the keys and settles a clash before anything changes.
// ---------------------------------------------------------------------------

use crate::hotkeys::{self, Action, Combo, Group, ACTIONS, FIXED};

const ORANGE: Color32 = Color32::from_rgb(0xff, 0x9a, 0x3c);
const NAV_W: f32 = 180.0;
const ROW_H: f32 = 40.0;
/// Where the two shortcut columns start in the list, and how wide they are.
const COL: [f32; 2] = [262.0, 410.0];
const COL_W: f32 = 140.0;

#[derive(Clone, Copy, PartialEq, Default)]
enum Show {
    #[default]
    All,
    Group(Group),
    Mouse,
    Changed,
}

#[derive(Default)]
struct KeysTab {
    show: Show,
    search: String,
    rec: Option<Rec>,
    /// "Reset all" was clicked once, then (it asks to click again within 3 s).
    reset_ask: Option<f64>,
}

/// A shortcut waiting for keys: which one, and what was pressed if it's taken (or refused).
struct Rec {
    action: Action,
    slot: usize,
    pressed: Option<Combo>,
    clash: Option<(Action, usize)>,
    note: Option<&'static str>,
}

/// Test copies (`rec:` step): this shortcut waits for keys.
pub fn test_record(d: &mut Dialog, id: &str, slot: usize) {
    if let Some(i) = ACTIONS.iter().find(|i| i.id == id) {
        d.tab = Tab::Hotkeys;
        d.keys.rec = Some(Rec { action: i.action, slot: slot.min(1), pressed: None, clash: None, note: None });
    }
}

/// A key pressed while a shortcut waits (`App::on_window_event`; egui doesn't get it).
pub fn record_key(app: &mut App, code: winit::keyboard::KeyCode) {
    if hotkeys::is_modifier(code) {
        return; // (Ctrl, Shift, Alt: they wait for a key)
    }
    let combo = app.combo(code);
    let Some(d) = app.prefs_dialog.as_mut() else { return };
    let Some(rec) = d.keys.rec.as_mut() else { return };
    if code == winit::keyboard::KeyCode::Escape {
        d.keys.rec = None;
        return;
    }
    let combo = if rec.action == Action::Pan { Combo::new(code, false, false, false) } else { combo };
    if let Some(why) = hotkeys::refused(combo) {
        (rec.note, rec.pressed, rec.clash) = (Some(why), None, None);
        return;
    }
    let keys = &mut app.prefs.hotkeys;
    match keys.owner(combo) {
        // Its own already.
        Some(o) if o == (rec.action, rec.slot) => d.keys.rec = None,
        // Its other place: the two trade.
        Some((b, _)) if b == rec.action => {
            keys.assign(rec.action, rec.slot, combo, true);
            d.keys.rec = None;
        }
        Some(o) => (rec.pressed, rec.clash, rec.note) = (Some(combo), Some(o), None),
        None => {
            keys.assign(rec.action, rec.slot, combo, false);
            d.keys.rec = None;
        }
    }
    app.prefs.save();
}

/// How a key cap looks.
#[derive(Clone, Copy)]
enum Look {
    Normal,
    Changed,
    Waiting,
    Clash,
}

/// Key caps side by side from `left`, centred on `cy`; their width.
fn caps(p: &egui::Painter, left: f32, cy: f32, parts: &[&str], look: Look, size: f32) -> f32 {
    let (fill, stroke, ink) = match look {
        Look::Normal => (theme::DARK_GREY.gamma_multiply(0.35), theme::ZOOM_BORDER, theme::WHITE),
        Look::Changed => (theme::LILAC.gamma_multiply(0.14), theme::LILAC.gamma_multiply(0.7), theme::LILAC),
        Look::Waiting => (theme::LILAC.gamma_multiply(0.06), theme::LILAC, theme::LILAC),
        Look::Clash => (ORANGE.gamma_multiply(0.14), ORANGE.gamma_multiply(0.8), ORANGE),
    };
    let h = size * 2.0;
    let mut x = left;
    for part in parts {
        let g = galley(p.ctx(), *part, theme::rubik(size), ink);
        let r = Rect::from_min_size(Pos2::new(x, cy - h * 0.5), Vec2::new((g.size().x + size * 1.3).max(h), h));
        p.rect_filled(r, size * 0.5, fill);
        p.rect_stroke(r, size * 0.5, Stroke::new(1.0, stroke), StrokeKind::Inside);
        p.galley(r.center() - g.size() * 0.5, g, ink);
        x = r.right() + 3.0;
    }
    (x - left - 3.0).max(0.0)
}

fn caps_width(ctx: &egui::Context, parts: &[&str], size: f32) -> f32 {
    let w: f32 = parts.iter().map(|s| (galley(ctx, *s, theme::rubik(size), Color32::WHITE).size().x + size * 1.3).max(size * 2.0) + 3.0).sum();
    (w - 3.0).max(0.0)
}

fn dashed_rect(p: &egui::Painter, r: Rect, color: Color32) {
    let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.0, color), 3.0, 2.0));
}

/// A small button drawn like the others in Preferences; lilac = the main choice.
fn small_button(ui: &mut egui::Ui, at: Pos2, label: &str, lilac: bool) -> (egui::Response, f32) {
    let ctx = ui.ctx().clone();
    let g = galley(&ctx, label, theme::rubik(13.0), Color32::PLACEHOLDER);
    let r = Rect::from_min_size(at, Vec2::new(g.size().x + 24.0, 28.0));
    let resp = ui.interact(r, egui::Id::unique(("hk-button", label)), Sense::click());
    let t = hover_t(&ctx, &resp);
    let p = ui.painter();
    let (fill, ink) = if lilac {
        (theme::lerp_color(theme::LILAC, Color32::WHITE, 0.25 * t), Color32::from_rgb(0x14, 0x12, 0x22))
    } else {
        (theme::DARK_GREY.gamma_multiply(0.35 + 0.3 * t), theme::lerp_color(theme::WHITE, Color32::WHITE, t))
    };
    p.rect_filled(r, 8.0, fill);
    p.galley(r.center() - g.size() * 0.5, g, ink);
    (resp, r.width())
}

fn lock_icon(p: &egui::Painter, c: Pos2, color: Color32) {
    let s = Stroke::new(1.3, color);
    let body = Rect::from_center_size(c + Vec2::new(0.0, 2.0), Vec2::new(9.0, 6.5));
    p.rect_stroke(body, 1.5, s, StrokeKind::Middle);
    let (l, r, top) = (c.x - 2.5, c.x + 2.5, c.y - 4.5);
    p.line_segment([Pos2::new(l, body.top()), Pos2::new(l, top + 1.5)], s);
    p.line_segment([Pos2::new(r, body.top()), Pos2::new(r, top + 1.5)], s);
    p.line_segment([Pos2::new(l, top + 1.5), Pos2::new(c.x, top)], s);
    p.line_segment([Pos2::new(c.x, top), Pos2::new(r, top + 1.5)], s);
}

fn search_icon(p: &egui::Painter, c: Pos2) {
    let s = Stroke::new(1.4, theme::GREY);
    p.circle_stroke(c - Vec2::splat(1.0), 4.5, s);
    p.line_segment([c + Vec2::splat(2.3), c + Vec2::splat(5.5)], s);
}

fn warn_icon(p: &egui::Painter, c: Pos2) {
    let s = Stroke::new(1.3, ORANGE);
    let (a, b, d) = (c + Vec2::new(0.0, -6.0), c + Vec2::new(6.5, 5.5), c + Vec2::new(-6.5, 5.5));
    p.extend([egui::Shape::line_segment([a, b], s), egui::Shape::line_segment([b, d], s), egui::Shape::line_segment([d, a], s)]);
    p.line_segment([c + Vec2::new(0.0, -2.0), c + Vec2::new(0.0, 1.5)], s);
    p.circle_filled(c + Vec2::new(0.0, 3.6), 0.8, ORANGE);
}

/// "ctrl s" finds Save: lower case, no spaces or '+'.
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '+').flat_map(char::to_lowercase).collect()
}

enum Line {
    Head(&'static str),
    Act(Action),
    Fixed(&'static str, &'static str),
    Empty(&'static str),
}

fn lines(keys: &hotkeys::Hotkeys, k: &KeysTab) -> Vec<Line> {
    let mut out = Vec::new();
    let q = squash(&k.search);
    let grouped = |out: &mut Vec<Line>, keep: &dyn Fn(&hotkeys::Info) -> bool| {
        for g in Group::ALL {
            let mut first = true;
            for i in ACTIONS.iter().filter(|i| i.group == g && keep(i)) {
                if std::mem::take(&mut first) {
                    out.push(Line::Head(g.name()));
                }
                out.push(Line::Act(i.action));
            }
        }
    };
    if !q.is_empty() {
        grouped(&mut out, &|i| squash(i.name).contains(&q) || squash(&keys.label(i.action)).contains(&q));
        let fixed: Vec<_> = FIXED.iter().filter(|(w, h)| squash(w).contains(&q) || squash(h).contains(&q)).collect();
        if !fixed.is_empty() {
            out.push(Line::Head("Mouse"));
            out.extend(fixed.into_iter().map(|(w, h)| Line::Fixed(w, h)));
        }
        if out.is_empty() {
            out.push(Line::Empty("Nothing found"));
        }
        return out;
    }
    match k.show {
        Show::All => grouped(&mut out, &|_| true),
        Show::Group(g) => out.extend(ACTIONS.iter().filter(|i| i.group == g).map(|i| Line::Act(i.action))),
        Show::Mouse => out.extend(FIXED.iter().map(|(w, h)| Line::Fixed(w, h))),
        Show::Changed => {
            grouped(&mut out, &|i| keys.is_changed(i.action));
            if out.is_empty() {
                out.push(Line::Empty("Nothing changed: every shortcut is as it came"));
            }
        }
    }
    out
}

fn hotkeys_tab(app: &mut App, ui: &mut egui::Ui, d: &mut Dialog) {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    // (What's left of the window's height. Not `min_rect`: `set_min_height` already made that HEIGHT.)
    let used = ui.cursor().top() - ui.max_rect().top();
    let h = (HEIGHT - used - 4.0).max(420.0);
    let (body, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
    let k = &mut d.keys;
    let keys = &mut app.prefs.hotkeys;

    // Groups, then Changed, then Reset all at the bottom.
    let mut nav: Vec<(Show, &str, usize)> = vec![(Show::All, "All", ACTIONS.len())];
    nav.extend(Group::ALL.map(|g| (Show::Group(g), g.name(), ACTIONS.iter().filter(|i| i.group == g).count())));
    nav.push((Show::Mouse, "Mouse", FIXED.len()));
    nav.push((Show::Changed, "Changed", keys.changed_count()));
    let mut y = body.top();
    for (show, label, n) in nav {
        if show == Show::Changed {
            ui.painter().line_segment([Pos2::new(body.left() + 12.0, y + 8.0), Pos2::new(body.left() + NAV_W - 12.0, y + 8.0)], Stroke::new(1.0, theme::ZOOM_BORDER));
            y += 17.0;
        }
        let r = Rect::from_min_size(Pos2::new(body.left(), y), Vec2::new(NAV_W, 34.0));
        y += 36.0;
        let resp = ui.interact(r, egui::Id::unique(("hk-group", label)), Sense::click());
        let on = k.show == show && k.search.is_empty();
        let t = hover_t(&ctx, &resp);
        let p = ui.painter();
        p.rect_filled(r, 9.0, theme::BUTTON_FILL.gamma_multiply(if on { 1.0 } else { 0.5 * t }));
        let lilac = show == Show::Changed && n > 0;
        let ink = if on { theme::WHITE } else if lilac { theme::LILAC } else { theme::lerp_color(theme::GREY, theme::WHITE, t) };
        let mut x = r.left() + 12.0;
        if show == Show::Mouse {
            lock_icon(p, Pos2::new(x + 4.5, r.center().y), ink);
            x += 16.0;
        }
        if lilac {
            p.circle_filled(Pos2::new(x + 3.0, r.center().y), 3.0, theme::LILAC);
            x += 12.0;
        }
        p.text(Pos2::new(x, r.center().y), Align2::LEFT_CENTER, label, theme::rubik(14.0), ink);
        let count = if lilac { theme::LILAC } else { theme::GREY };
        p.text(r.right_center() - Vec2::new(12.0, 0.0), Align2::RIGHT_CENTER, n.to_string(), theme::rubik(12.0), count);
        if resp.clicked() {
            k.show = show;
            k.search.clear();
        }
    }
    let asking = k.reset_ask.is_some_and(|t| now - t < 3.0);
    let changed = keys.changed_count();
    let label = if asking { "Click again: reset all" } else { "Reset all" };
    let (resp, _) = small_button(ui, Pos2::new(body.left(), body.bottom() - 28.0), label, asking);
    let resp = resp.on_hover_text(if changed == 0 { "Every shortcut is as it came" } else { "Every shortcut back to how it came" });
    if resp.clicked() && changed > 0 {
        if asking {
            keys.reset_all();
            k.reset_ask = None;
        } else {
            k.reset_ask = Some(now);
            ctx.request_repaint_after(std::time::Duration::from_secs(3));
        }
    }

    // The list.
    let pane = Rect::from_min_max(Pos2::new(body.left() + NAV_W + 20.0, body.top()), body.max);
    let title = if !k.search.is_empty() {
        "Search".to_string()
    } else {
        match k.show {
            Show::All => "All shortcuts".into(),
            Show::Group(g) => g.name().into(),
            Show::Mouse => "Mouse (these stay as they are)".into(),
            Show::Changed => "Changed".into(),
        }
    };
    ui.painter().text(Pos2::new(pane.left(), pane.top() + 16.0), Align2::LEFT_CENTER, title, theme::rubik(16.0), theme::WHITE);
    let field = Rect::from_min_size(Pos2::new(pane.right() - 220.0, pane.top()), Vec2::new(220.0, 32.0));
    ui.put(
        field,
        egui::TextEdit::singleline(&mut k.search)
            .hint_text("Search all")
            .font(theme::rubik(13.0))
            .char_limit(40)
            .margin(egui::Margin { left: 30, right: 8, top: 8, bottom: 8 }),
    );
    search_icon(ui.painter(), Pos2::new(field.left() + 15.0, field.center().y));
    if k.show != Show::Mouse || !k.search.is_empty() {
        let y = pane.top() + 50.0;
        let p = ui.painter();
        for (x, label) in [(10.0, "Action"), (COL[0], "Shortcut"), (COL[1], "Second")] {
            p.text(Pos2::new(pane.left() + x, y), Align2::LEFT_CENTER, label, theme::rubik(12.0), theme::GREY);
        }
    }
    let list = Rect::from_min_max(Pos2::new(pane.left(), pane.top() + 64.0), pane.max);
    let shown = lines(keys, k);
    let mut list_ui = ui.new_child(egui::UiBuilder::new().max_rect(list).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().max_height(list.height()).auto_shrink(false).show(&mut list_ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
        let w = ui.available_width();
        for line in shown {
            match line {
                Line::Head(g) => {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
                    ui.painter().text(Pos2::new(r.left() + 10.0, r.bottom() - 7.0), Align2::LEFT_BOTTOM, g, theme::rubik(12.0), theme::GREY);
                }
                Line::Empty(why) => {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::hover());
                    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, why, theme::rubik(14.0), theme::GREY);
                }
                Line::Fixed(what, how) => {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::hover());
                    let p = ui.painter();
                    lock_icon(p, Pos2::new(r.left() + 15.0, r.center().y), theme::GREY);
                    p.text(Pos2::new(r.left() + 30.0, r.center().y), Align2::LEFT_CENTER, what, theme::rubik(14.0), theme::GREY);
                    p.text(Pos2::new(r.left() + COL[0], r.center().y), Align2::LEFT_CENTER, how, theme::rubik(13.0), theme::GREY);
                }
                Line::Act(a) => action_row(ui, keys, k, a, w),
            }
        }
    });

    if k.rec.is_some() {
        record_popup(app, ui, d, body);
    }
}

fn action_row(ui: &mut egui::Ui, keys: &mut hotkeys::Hotkeys, k: &mut KeysTab, a: Action, w: f32) {
    let ctx = ui.ctx().clone();
    let info = hotkeys::info_of(a);
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::hover());
    let changed = keys.is_changed(a);
    let waiting = k.rec.as_ref().filter(|rec| rec.action == a).map(|rec| rec.slot);
    let p = ui.painter();
    if waiting.is_some() {
        p.rect_filled(r, 10.0, theme::LILAC.gamma_multiply(0.06));
    } else if changed {
        p.rect_filled(r, 10.0, theme::BUTTON_FILL.gamma_multiply(0.6));
    }
    if changed {
        p.circle_filled(Pos2::new(r.left() + 7.0, r.center().y), 3.0, theme::LILAC);
    }
    p.text(Pos2::new(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, info.name, theme::rubik(14.0), theme::WHITE);
    let slots = keys.get(a);
    let defaults = hotkeys::Hotkeys::defaults(a);
    for slot in 0..2 {
        let cell = Rect::from_min_size(Pos2::new(r.left() + COL[slot] - 6.0, r.center().y - 15.0), Vec2::new(COL_W, 30.0));
        let resp = ui.interact(cell, egui::Id::unique(("hk-slot", info.id, slot)), Sense::click());
        let t = hover_t(&ctx, &resp);
        let p = ui.painter();
        if t > 0.0 {
            p.rect_filled(cell, 8.0, theme::BUTTON_FILL.gamma_multiply(0.8 * t));
        }
        let left = cell.left() + 6.0;
        let cy = cell.center().y;
        if waiting == Some(slot) {
            caps(p, left, cy, &["Press keys…"], Look::Waiting, 12.0);
        } else if let Some(c) = slots[slot] {
            let look = if slots[slot] != defaults[slot] { Look::Changed } else { Look::Normal };
            caps(p, left, cy, &c.parts(), look, 12.0);
        } else {
            let label = if slot == 0 { "No key" } else { "+ Add" };
            let g = galley(&ctx, label, theme::rubik(12.0), theme::GREY);
            let b = Rect::from_min_size(Pos2::new(left, cy - 12.0), Vec2::new(g.size().x + 16.0, 24.0));
            dashed_rect(p, b, theme::GREY.gamma_multiply(0.5 + 0.5 * t));
            p.galley(b.center() - g.size() * 0.5, g, theme::GREY);
        }
        let tip = if slot == 0 { "Click, then press the new keys (Ctrl, Shift, Alt + a key)" } else { "A second shortcut for the same thing" };
        if resp.on_hover_text(tip).clicked() {
            k.rec = Some(Rec { action: a, slot, pressed: None, clash: None, note: None });
        }
    }
    if changed {
        let g = galley(&ctx, "Reset", theme::rubik(13.0), Color32::PLACEHOLDER);
        let at = Rect::from_min_size(Pos2::new(r.right() - g.size().x - 12.0, r.center().y - 10.0), g.size() + Vec2::new(0.0, 4.0));
        let resp = ui.interact(at.expand(4.0), egui::Id::unique(("hk-reset", info.id)), Sense::click());
        let ink = theme::lerp_color(theme::LILAC, Color32::WHITE, hover_t(&ctx, &resp));
        ui.painter().galley(at.min + Vec2::new(0.0, 2.0), g, ink);
        let default = hotkeys::Hotkeys::defaults(a).iter().flatten().map(Combo::label).collect::<Vec<_>>().join(" / ");
        let tip = if default.is_empty() { "Back to no key".to_string() } else { format!("Back to {default}") };
        if resp.on_hover_text(tip).clicked() {
            keys.reset(a);
        }
    }
}

/// The small window over the tab: waits for keys, shows them, and asks when they're taken.
fn record_popup(app: &mut App, ui: &mut egui::Ui, d: &mut Dialog, body: Rect) {
    let ctx = ui.ctx().clone();
    let held = (app.cmd(), app.mods.shift_key(), app.mods.alt_key());
    let Some(rec) = d.keys.rec.as_ref() else { return };
    let (a, slot, pressed, clash, note) = (rec.action, rec.slot, rec.pressed, rec.clash, rec.note);
    let keys = &mut app.prefs.hotkeys;
    // Everything else dims and doesn't take clicks (a click there = cancel).
    let all = ui.min_rect().expand(24.0);
    let p = ui.painter().with_clip_rect(ctx.content_rect());
    p.rect_filled(all, 20.0, Color32::from_black_alpha(130));
    let mut cancel = ui.interact(all, egui::Id::unique("hk-dim"), Sense::click()).clicked();

    let w = 400.0;
    let hgt = if clash.is_some() { 262.0 } else if note.is_some() { 232.0 } else { 208.0 };
    let r = Rect::from_center_size(body.center(), Vec2::new(w, hgt));
    p.add(egui::epaint::Shadow { offset: [0, 12], blur: 40, spread: 0, color: Color32::from_black_alpha(128) }.as_shape(r, 16.0));
    p.rect_filled(r, 16.0, Color32::from_rgb(0x16, 0x17, 0x1b));
    p.rect_stroke(r, 16.0, Stroke::new(1.0, theme::ZOOM_BORDER), StrokeKind::Inside);
    ui.interact(r, egui::Id::unique("hk-popup"), Sense::click()); // (a click on it isn't "outside")
    let x = r.left() + 22.0;
    let mut y = r.top() + 20.0;
    p.text(Pos2::new(x, y), Align2::LEFT_TOP, hotkeys::info_of(a).name, theme::rubik(16.0), theme::WHITE);
    y += 26.0;
    let sub = match (a, slot) {
        (Action::Pan, _) => "Press the new key (only the key counts: hold it and drag)",
        (_, 0) => "Press the new shortcut",
        _ => "Press a second shortcut for it",
    };
    p.text(Pos2::new(x, y), Align2::LEFT_TOP, sub, theme::rubik(13.0), theme::GREY);
    y += 28.0;
    // What's pressed (or held so far).
    let bx = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w - 44.0, 64.0));
    let (fill, line) = if clash.is_some() { (ORANGE, ORANGE) } else { (theme::LILAC, theme::LILAC) };
    p.rect_filled(bx, 12.0, fill.gamma_multiply(0.06));
    dashed_rect(&p, bx.shrink(0.5), line.gamma_multiply(0.6));
    match pressed {
        Some(c) => {
            let parts = c.parts();
            let cw = caps_width(&ctx, &parts, 15.0);
            caps(&p, bx.center().x - cw * 0.5, bx.center().y, &parts, Look::Clash, 15.0);
        }
        None => {
            let mut parts = Vec::new();
            for (on, m) in [(held.0, crate::ui::cmd_label()), (held.1, "Shift"), (held.2, "Alt")] {
                if on {
                    parts.push(m);
                }
            }
            if parts.is_empty() || a == Action::Pan {
                p.text(bx.center(), Align2::CENTER_CENTER, "Waiting for keys…", theme::rubik(14.0), theme::LILAC);
            } else {
                parts.push("…");
                let cw = caps_width(&ctx, &parts, 15.0);
                caps(&p, bx.center().x - cw * 0.5, bx.center().y, &parts, Look::Waiting, 15.0);
            }
        }
    }
    y = bx.bottom() + 14.0;
    if let Some(why) = note {
        p.text(Pos2::new(x, y), Align2::LEFT_TOP, why, theme::rubik(12.5), ORANGE);
        y += 26.0;
    }
    let mut done = false;
    if let (Some(c), Some((b, _))) = (pressed, clash) {
        warn_icon(&p, Pos2::new(x + 7.0, y + 8.0));
        let msg = format!("{} is already \"{}\"", c.label(), hotkeys::info_of(b).name);
        p.text(Pos2::new(x + 22.0, y), Align2::LEFT_TOP, msg, theme::rubik(13.0), theme::WHITE);
        y += 28.0;
        let mut bx = x;
        let (swap, w1) = small_button(ui, Pos2::new(bx, y), "Swap", true);
        bx += w1 + 8.0;
        let (replace, w2) = small_button(ui, Pos2::new(bx, y), "Replace", false);
        bx += w2 + 8.0;
        let (no, _) = small_button(ui, Pos2::new(bx, y), "Cancel", false);
        let old = keys.get(a)[slot].map_or("no key".to_string(), |o| o.label());
        let gets = if b == Action::Pan { old.rsplit('+').next().unwrap_or("").to_string() } else { old };
        if swap.on_hover_text(format!("\"{}\" gets {gets}", hotkeys::info_of(b).name)).clicked() {
            keys.assign(a, slot, c, true);
            done = true;
        }
        if replace.on_hover_text(format!("\"{}\" gets no key", hotkeys::info_of(b).name)).clicked() {
            keys.assign(a, slot, c, false);
            done = true;
        }
        cancel |= no.clicked();
        y += 40.0;
        p.text(Pos2::new(x, y), Align2::LEFT_TOP, "Or press other keys. Esc = cancel", theme::rubik(12.0), theme::GREY);
    } else {
        let (none, w1) = small_button(ui, Pos2::new(x, y), "No key", false);
        let (no, _) = small_button(ui, Pos2::new(x + w1 + 8.0, y), "Cancel", false);
        if none.on_hover_text("Leave it without a shortcut").clicked() {
            keys.clear(a, slot);
            done = true;
        }
        cancel |= no.clicked();
        y += 40.0;
        p.text(Pos2::new(x, y), Align2::LEFT_TOP, "Any key, with Ctrl, Shift or Alt if you like. Esc = cancel", theme::rubik(12.0), theme::GREY);
    }
    if done || cancel {
        d.keys.rec = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_pointer_picture() {
        // At 150 %: 48 px, the tip where the picture points, tinted parts in my colour.
        let (rgba, [x, y]) = skin(Some("round")).pointer_image(48, [255, 0, 0]);
        assert_eq!(rgba.len(), 48 * 48 * 4);
        assert_eq!((x, y), (4, 4));
        let seen: Vec<&[u8]> = rgba.chunks(4).filter(|p| p[3] == 255).collect();
        assert!(!seen.is_empty() && seen.iter().all(|p| p[1] == 0 && p[2] == 0));
        let (_, tip) = skin(Some("eduard")).pointer_image(32, [255, 255, 255]);
        assert_eq!(tip, [5, 2]);
    }

    #[test]
    fn cursors_are_fine() {
        let ctx = egui::Context::default();
        for s in &SKINS {
            let img = image::load_from_memory(s.png).expect(s.id);
            assert!(img.width() == img.height() && img.width() >= 128, "{}", s.id);
            let sent = crate::online::proto::Look { skin: Some(s.id.into()), ..Default::default() }.checked();
            assert_eq!(sent.skin.as_deref(), Some(s.id));
            let (t, seen) = s.texture(&ctx);
            assert!(t.resolution()[0] >= 32 && seen.is_positive() && seen.max.x <= 32.0, "{seen:?}");
        }
        assert_eq!(skin(None).id, "arrow");
        assert_eq!(skin(Some("from-the-future")).id, "arrow");
    }

    #[test]
    fn hex_codes() {
        assert_eq!(parse_hex("#B49cff"), Some([0xb4, 0x9c, 0xff]));
        assert_eq!(parse_hex(" fa0 "), Some([0xff, 0xaa, 0]));
        for bad in ["", "#b49cf", "xyzxyz", "#+12345", "українa"] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn settings_default_to_on() {
        assert_eq!(serde_json::from_str::<Prefs>("{}").unwrap(), Prefs::default());
        assert_eq!(serde_json::from_str::<Prefs>(r#"{"smooth":false,"later":1}"#).unwrap(), Prefs { smooth: false, ..Prefs::default() });
    }

    #[test]
    fn frame_rate_cap_from_settings() {
        let mut p = Prefs::default();
        assert_eq!(p.min_frame().as_nanos(), 1_000_000_000 / 120);
        p.fps = 360;
        assert_eq!(p.min_frame().as_nanos(), 1_000_000_000 / 360);
        p.fps = 7; // (not one of the choices: a hand-edited file)
        assert_eq!(p.min_frame().as_nanos(), 1_000_000_000 / 120);
    }
}
