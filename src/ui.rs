//! egui HUD (toolbar, stats, status, help) and canvas overlays (selection, badges, drop target).

use std::time::{Duration, Instant};

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use glam::DVec2;

use crate::app::App;
use crate::board::{Item, MediaId};
use crate::notes;
use crate::theme;
use crate::ffmpeg;
use crate::hud;
use crate::draw::Pen;
use crate::tools::{Drag, HANDLE_SIZE};

/// Selection, handles, note editor frame: the lilac of the active tab.
pub const ACCENT: Color32 = theme::LILAC;

pub enum PlayAction {
    /// Playback speed of a clip.
    Speed(MediaId, f64),
    Toggle(MediaId),
    /// (clip, seconds, pause there)
    Seek(MediaId, f64, bool),
    ScrubStart(MediaId),
    Step(MediaId, i64),
}

#[derive(Default)]
pub struct UiActions {
    /// The clip menu (right-click): "Always play when out of view" for these clips, on or off;
    /// the menu goes.
    pub always_play: Option<(Vec<MediaId>, bool)>,
    pub always_play_done: bool,
    pub new_board: bool,
    pub open: bool,
    pub save: bool,
    pub save_as: bool,
    pub fit: bool,
    /// Ctrl+click on the zoom number: `App::normalize_board`.
    pub normalize: bool,
    pub commit_note: bool,
    pub open_recent: Option<std::path::PathBuf>,
    pub clear_recent: bool,
    /// A tab's "x" (or middle-click) was clicked.
    pub close_tab: Option<usize>,
    pub switch_tab: Option<usize>,
    /// Some(true) = pause all videos, Some(false) = play all.
    pub pause_all: Option<bool>,
    pub playback: Vec<PlayAction>,
    /// "Crop" on a clip: open the crop editor.
    pub open_crop: Option<(crate::board::ItemId, MediaId)>,
    /// "Refresh" on a clip made from an image sequence.
    pub refresh: Option<MediaId>,
    /// "Export" on it: the mp4 as a file of its own.
    pub export: Option<MediaId>,
    /// ... and another frame rate picked for it.
    pub seq_fps: Option<(MediaId, u32)>,
    /// Dropped frames: one clip (true) or pictures.
    pub sequences: Option<bool>,
    pub crop_commit: bool,
    pub crop_close: bool,
    /// Online: share this board / open the join dialog / join a studio (link, name) / open
    /// one of its boards (id) / the live version of an opened file / forget a studio / start
    /// this PC's server / open a team copy / push offline changes / save as
    /// .elmb / copy the studio link.
    pub share_online: bool,
    pub join_dialog: bool,
    /// Get the ELMNTL Grab extension.
    pub get_extension: bool,
    pub join: Option<(String, String)>,
    pub open_live: Option<String>,
    pub open_live_version: bool,
    pub forget_studio: Option<usize>,
    /// The Invite button (Some(true): a new link, the old one stops working).
    pub invite: Option<bool>,
    pub start_server: bool,
    pub open_team_copy: Option<std::path::PathBuf>,
    pub push_online: bool,
    pub save_local_copy: bool,
    pub copy_link: Option<String>,
    /// A teammate's picture in the online bar was clicked (follow them, or stop) / "Stop following".
    pub go_to_peer: Option<u32>,
    /// Right Alt + click on a teammate's picture: timeout (`app/timeout.rs`).
    pub timeout_peer: Option<u32>,
    pub stop_following: bool,
    /// A tab was dragged over another one: from this slot to that one.
    pub move_tab: Option<(usize, usize)>,
    /// "Update to Vx" clicked.
    pub update: bool,
    pub check_updates: bool,
    /// Open the preferences.
    pub prefs: bool,
}

impl UiActions {
    pub fn any(&self) -> bool {
        self.always_play.is_some()
            || self.always_play_done
            || self.new_board
            || self.open
            || self.save
            || self.save_as
            || self.fit
            || self.commit_note
            || self.open_recent.is_some()
            || self.clear_recent
            || self.close_tab.is_some()
            || self.switch_tab.is_some()
            || self.pause_all.is_some()
            || !self.playback.is_empty()
            || self.open_crop.is_some()
            || self.refresh.is_some()
            || self.export.is_some()
            || self.seq_fps.is_some()
            || self.sequences.is_some()
            || self.crop_commit
            || self.crop_close
            || self.share_online
            || self.open_live.is_some()
            || self.open_live_version
            || self.forget_studio.is_some()
            || self.invite.is_some()
            || self.start_server
            || self.join_dialog
            || self.get_extension
            || self.join.is_some()
            || self.open_team_copy.is_some()
            || self.push_online
            || self.save_local_copy
            || self.copy_link.is_some()
            || self.go_to_peer.is_some()
            || self.timeout_peer.is_some()
            || self.stop_following
            || self.move_tab.is_some()
            || self.update
            || self.check_updates
            || self.prefs
    }
}

pub(crate) fn cmd_label() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" }
}

/// Right-click on a clip: "Always play when out of view" (25 Dec). Several selected clips: all of
/// them. Off at first: a clip out of view stops decoding and keeps its picture.
fn draw_clip_menu(app: &App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some((at, clips)) = &app.clip_menu else { return };
    let video = |m: &MediaId| app.media.get(*m).and_then(|m| m.video.as_ref());
    let on = clips.iter().all(|m| video(m).is_some_and(|v| v.always_play));
    let area = egui::Area::new(egui::Id::unique("clip-menu")).fixed_pos(*at).order(egui::Order::Foreground).constrain(true).show(ctx, |ui| {
        egui::Frame::menu(ui.style()).show(ui, |ui| {
            let mut v = on;
            let label = if clips.len() > 1 { format!("Always play when out of view ({} clips)", clips.len()) } else { "Always play when out of view".into() };
            if ui.checkbox(&mut v, label).on_hover_text("Off: it stops when you look away and goes on where it would be").clicked() {
                actions.always_play = Some((clips.clone(), v));
                actions.always_play_done = true;
            }
        });
    });
    let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer();
    if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.always_play_done = true;
    }
}

/// F3: what the app draws and why, what video costs (`stats.rs`), top left under the bar.
fn draw_stats(app: &App, ctx: &egui::Context) {
    if !app.stats.overlay {
        return;
    }
    let s = &app.stats.shown;
    let why: Vec<String> =
        s.why.iter().zip(crate::stats::why::NAMES).filter(|(n, _)| **n > 0).map(|(n, w)| format!("{w} {n}")).collect();
    let text = format!(
        "redraws  {}/s   {}\n\
         cpu      {:.1} ms a frame (slowest {:.1})\n\
         gpu      {:.1} ms a frame (slowest {:.1})\n\
         decoders {} small, {} normal, {} on the card ({} really on the card)\n\
         decoded  {} frames/s\n\
         uploads  {:.1} MB/s\n\
         memory   textures {:.0} MB, video memory {}\n\
         clips    {} playing, {} out of view, {} paused\n\
         window   {}{}",
        s.frames,
        if why.is_empty() { "-".to_string() } else { why.join(", ") },
        s.cpu_ms,
        s.cpu_max,
        s.gpu_ms,
        s.gpu_max,
        s.decoders[0],
        s.decoders[1],
        s.decoders[2],
        s.hw_ok,
        s.decoded,
        s.upload_mb,
        s.tex_mb,
        s.vram_mb.map_or("?".to_string(), |v| format!("{v:.0} MB")),
        s.clips[0],
        s.clips[1],
        s.clips[2],
        if s.focused { "focused" } else { "not focused" },
        if s.minimized { ", minimized" } else { "" },
    );
    let at = Pos2::new(12.0, crate::topbar::BOTTOM + 8.0);
    egui::Area::new(egui::Id::unique("stats-overlay")).fixed_pos(at).interactable(false).order(egui::Order::Foreground).show(ctx, |ui| {
        egui::Frame::new().fill(Color32::from_black_alpha(200)).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
            ui.label(egui::RichText::new(text).monospace().size(12.0).color(Color32::from_rgb(0xd7, 0xd7, 0xd7)));
        });
    });
}

pub fn build(app: &mut App, ui: &mut egui::Ui, visible: &[Item]) -> UiActions {
    let ctx = ui.ctx().clone();
    let mut actions = UiActions::default();
    let ppp = ctx.pixels_per_point() as f64;
    let cmd = cmd_label();

    // Switching tabs: the board darkens a bit, switches, and comes back.
    let dim = app.tab_fade_alpha();
    if dim > 0.0 {
        ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.content_rect(), 0.0, Color32::from_black_alpha((dim * 255.0) as u8));
    }
    hud::draw_glow(app, &ctx); // (goes under the overlays)
    draw_frames(app, &ctx, ppp);
    crate::comments::draw(app, &ctx, ppp);
    draw_selection_overlay(app, &ctx, ppp);
    draw_guides(app, &ctx, ppp);
    draw_size_badges(app, &ctx, ppp);
    draw_slide_links(app, &ctx, ppp);
    draw_video_badges(app, &ctx, ppp, visible);

    crate::topbar::draw(app, &ctx, &mut actions);
    hud::draw_menu(app, &ctx, &mut actions);
    draw_pen_cursor(app, &ctx, ppp);
    hud::draw_dock(app, &ctx, &mut actions);
    hud::draw_corners(app, &ctx, &mut actions);
    draw_notification(app, &ctx, &mut actions);
    if app.crop.is_none() {
        draw_playback_bar(app, &ctx, ppp, &mut actions);
        draw_gif_export(app, &ctx, ppp, &mut actions);
    }
    draw_crop(app, &ctx, &mut actions);
    draw_cursors(app, &ctx);
    draw_follow_frame(app, &ctx);
    draw_timeout(app, &ctx);
    draw_join(app, &ctx, &mut actions);
    crate::prefs::draw(app, &ctx);
    draw_save_prompt(app, &ctx, &mut actions);
    draw_live_prompt(app, &ctx, &mut actions);
    draw_sequence_prompt(app, &ctx, &mut actions);
    draw_update_popup(app, &ctx, &mut actions);
    draw_note_colors(app, &ctx, ppp);
    draw_note_editor(app, &ctx, ppp, &mut actions);
    draw_stats(app, &ctx);
    draw_clip_menu(app, &ctx, &mut actions);

    if app.show_help {
        let mut open = true;
        egui::Window::new("Shortcuts")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::RIGHT_TOP, [-35.0, 15.0])
            .show(&ctx, |ui| help_grid(ui, cmd, &app.prefs.hotkeys));
        app.show_help = open;
    }

    if app.hovering_files {
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
        let r = ctx.content_rect().shrink(10.0);
        painter.rect_filled(r, 0.0, ACCENT.gamma_multiply(0.08));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
        painter.text(r.center(), Align2::CENTER_CENTER, "Drop to add to board", theme::rubik(22.0), theme::WHITE);
    }

    ctx.set_cursor_icon(if app.splash.is_some() { egui::CursorIcon::Default } else { cursor_icon(app, ctx.is_pointer_over_egui()) });
    crate::picker::draw(app, &ctx);
    draw_splash(app, &ctx);
    actions
}

/// The welcome screen, over everything (splash.rs).
fn draw_splash(app: &App, ctx: &egui::Context) {
    let Some(s) = &app.splash else { return };
    let look = s.look();
    let r = ctx.content_rect();
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Debug, egui::Id::unique("splash")));
    if app.glass_tex.is_some() {
        p.add(egui_wgpu::Callback::new_paint_callback(r, crate::splash::Paint));
    } else {
        p.rect_filled(r, 0.0, theme::BG32.gamma_multiply(look.dark)); // (this graphics card can't blur)
    }
    if look.text > 0.0 {
        let size = (r.width() * 0.0213).clamp(22.0, 48.0);
        let g = galley(ctx, s.text, theme::rubik(size), theme::WHITE);
        p.add(egui::epaint::TextShape::new(r.center() - g.size() * 0.5, g, theme::WHITE).with_opacity_factor(look.text));
    }
}

/// Text laid out on one line.
pub(crate) fn galley(ctx: &egui::Context, text: impl Into<String>, font: FontId, color: Color32) -> std::sync::Arc<egui::Galley> {
    ctx.fonts_mut(|f| f.layout_no_wrap(text.into(), font, color))
}

/// What a glass panel shows through: the blurred canvas (light or heavy blur) and the
/// bottom darkening strip, which the blur doesn't contain (it's taken before the HUD).
#[derive(Clone)]
pub struct Backdrop {
    tex: Option<egui::TextureId>,
    strip: Rect,
    layers: Vec<Vec<(f32, Color32)>>,
}

pub(crate) fn backdrop(app: &App, heavy: bool) -> Backdrop {
    let tex = if heavy { app.glass_heavy.or(app.glass_tex) } else { app.glass_tex };
    Backdrop { tex, strip: app.strip.0, layers: app.strip.1.clone() }
}

/// Frosted glass: the blurred canvas behind `rect` (darkened like the canvas around it if
/// it's in the bottom strip), with `tint` on top (the design's translucent fill +
/// `backdrop-blur`). Without blur support: a darker plain fill.
pub fn glass(ctx: &egui::Context, b: &Backdrop, rect: Rect, radius: f32, tint: Color32) -> egui::Shape {
    let screen = ctx.content_rect();
    let mut shapes = Vec::with_capacity(4);
    match b.tex {
        Some(id) => {
            let uv = |p: Pos2| Pos2::new((p.x - screen.left()) / screen.width(), (p.y - screen.top()) / screen.height());
            let uv = Rect::from_min_max(uv(rect.min), uv(rect.max));
            shapes.push(egui::Shape::Rect(egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(id, uv)));
            if b.strip.is_positive() && rect.bottom() > b.strip.top() {
                let strip = b.strip;
                for layer in &b.layers {
                    shapes.push(egui::Shape::mesh(theme::rounded_mesh(rect, radius, 1.0 / ctx.pixels_per_point(), |y| {
                        if y < strip.top() {
                            Color32::TRANSPARENT
                        } else {
                            theme::gradient_at(layer, (y - strip.top()) / strip.height())
                        }
                    })));
                }
            }
        }
        None => shapes.push(egui::Shape::rect_filled(rect, radius, theme::BG32.gamma_multiply(0.9))),
    }
    shapes.push(egui::Shape::rect_filled(rect, radius, tint));
    egui::Shape::Vec(shapes)
}

/// Hover fades in/out over this long (all HUD buttons, rows, tabs).
const HOVER_SECS: f32 = 0.15;

/// 0..1: how "hovered" a widget looks (eases in and out over HOVER_SECS).
pub(crate) fn hover_t(ctx: &egui::Context, resp: &egui::Response) -> f32 {
    ctx.animate_bool_with_time(resp.id.with("hover-fade"), resp.hovered(), HOVER_SECS)
}

/// A Button that stands on its own over the board: frosted glass with the button fill
/// (hover: a bit lighter). `width` = fixed width (so it doesn't jump when the label changes).
fn glass_button(ui: &mut egui::Ui, b: &Backdrop, label: &str, width: f32) -> egui::Response {
    let ctx = ui.ctx().clone();
    let g = galley(&ctx, label, theme::rubik(16.0), theme::WHITE);
    let w = width.max(g.size().x + 30.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, theme::BTN_H), egui::Sense::click());
    let p = ui.painter();
    p.add(glass(&ctx, b, rect, 10.0, theme::BUTTON_GLASS));
    let t = hover_t(&ctx, &resp);
    if t > 0.0 {
        p.rect_filled(rect, 10.0, theme::BUTTON_FILL.gamma_multiply(t));
    }
    p.galley(rect.center() - g.size() * 0.5, g, theme::WHITE);
    resp
}

/// Shorten `text` with "…" so it fits in `max` points.
pub(crate) fn elide(ctx: &egui::Context, text: &str, font: FontId, max: f32) -> String {
    if galley(ctx, text, font.clone(), theme::WHITE).size().x <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut n = chars.len();
    while n > 1 {
        n -= 1;
        let s: String = chars[..n].iter().collect::<String>() + "…";
        if galley(ctx, s.as_str(), font.clone(), theme::WHITE).size().x <= max {
            return s;
        }
    }
    "…".into()
}

/// The keyboard rows name the shortcuts in use (Preferences > Hotkeys); "-" for none.
fn help_grid(ui: &mut egui::Ui, cmd: &str, keys: &crate::hotkeys::Hotkeys) {
    use crate::hotkeys::Action as A;
    let k = |a: A| {
        let l = keys.label(a);
        if l.is_empty() { "-".to_string() } else { l }
    };
    let two = |a: A, b: A| format!("{} | {}", k(a), k(b));
    let rows: Vec<(String, &str)> = vec![
        ("Scroll / pinch".into(), "Zoom to cursor"),
        ("Middle / right drag, Space+drag".into(), "Pan"),
        ("Click, Shift+click, drag box".into(), "Select"),
        ("Drag a side or corner".into(), "Scale (keeps the ratio)"),
        ("Drag from just outside a corner of a drawing".into(), "Turn it (Shift = in steps of 15 degrees)"),
        ("Double-click an arrow".into(), "Move its ends, change its thickness (Esc = done)"),
        (format!("{cmd}+drag a side or corner of a photo"), "Crop it (drag back out to undo the crop)"),
        ("Drop one frame of a render".into(), "Adds the whole image sequence as a clip (Refresh loads the frames again)"),
        ("Export on a clip".into(), "Saves it as an mp4 and shows it in its folder (with Ctrl you choose where)"),
        (k(A::Paste), "Paste image, files, text (as a note), or a post link (downloads it)"),
        (k(A::Copy), "Copy the selected image in original quality (keeps transparency) / a note's text"),
        (k(A::CopyItems), "Copy the selected things to paste on any board (photos, videos, frames, drawings)"),
        ("Alt+click".into(), "Copy the color under the mouse as hex (without #); with the pen: its colour"),
        (k(A::Open), "Open board or add media"),
        (k(A::Save), "Save"),
        (k(A::SaveCopy), "Save a copy (compact, for sending)"),
        (k(A::NewBoard), "New board (gets a tab once saved)"),
        (k(A::CloseTab), "Close tab (middle-click a tab works too)"),
        (two(A::NextTab, A::PrevTab), "Next | previous tab (drag tabs to reorder them)"),
        (two(A::Undo, A::Redo), "Undo | redo"),
        (two(A::SelectAll, A::Duplicate), "Select all | duplicate"),
        (k(A::Delete), "Delete selection"),
        (k(A::Note), "New note at the mouse (or edit the selected note)"),
        (k(A::Frame), "Frame: click to place it (Shift+click: several). Other formats: the small arrow in the toolbar"),
        (format!("{cmd}+drag a box"), "Select frames only"),
        (k(A::Pen), "Pen: Shift = straight line, Alt+click = pick its colour"),
        (format!("{} | {} | {}", k(A::Rect), k(A::Ellipse), k(A::Arrow)), "Rectangle | circle | arrow (Ctrl+scroll on the rectangle: rounder corners)"),
        (k(A::Eraser), "Eraser: takes away whole lines"),
        (format!("{cmd}+scroll (pen / eraser)"), "Its size"),
        (format!("{} | Esc", k(A::Select)), "Back to the normal mouse"),
        (k(A::Edit), "Edit selected note (Esc or click away to finish)"),
        (format!("{cmd}+click a link in a note"), "Open it in the browser"),
        (two(A::Play, A::PlayAll), "Pause/play selected videos | all videos"),
        (two(A::PrevFrame, A::NextFrame), "Previous | next frame (selected video)"),
        (format!("{} | {} | {}", k(A::Back1s), k(A::Fwd1s), k(A::Start)), "-1 s | +1 s | back to start"),
        (two(A::Front, A::Back), "Bring to front | send to back"),
        (two(A::Fit, A::RealSize), "Fit | actual size"),
        ("Preferences > Hotkeys".into(), "Change any of these"),
    ];
    egui::Grid::new("help").num_columns(2).spacing([18.0, 6.0]).show(ui, |ui| {
        for (k, v) in rows {
            ui.monospace(k);
            ui.label(v);
            ui.end_row();
        }
    });
}

fn cursor_icon(app: &App, over_hud: bool) -> CursorIcon {
    match &app.tool.drag {
        Drag::Pan { .. } => CursorIcon::Grabbing,
        Drag::Scale { crop: Some(c), .. } => side_icon(c.side, 0.0),
        Drag::Scale { anchor, corner, .. } => {
            let angle = app.selection_box().map_or(0.0, |b| b.angle);
            let d = DVec2::from_angle(-angle).rotate(*corner - *anchor);
            let sign = |v: f64| if v.abs() < d.length() * 1e-6 { 0 } else { v.signum() as i8 };
            side_icon((sign(d.x), sign(d.y)), angle)
        }
        Drag::Move { started: true, .. } => CursorIcon::Move,
        Drag::Turn(_) => CursorIcon::None, // (`draw_turn_cursor`)
        Drag::ArrowEnd(_) => CursorIcon::Grabbing,
        _ if app.space_down => CursorIcon::Grab,
        // The pen and eraser: only their circle (`draw_pen_cursor`).
        _ if app.tool.pen.is_some_and(|p| p.fill() != 0) && !over_hud => CursorIcon::Crosshair,
        _ if app.tool.pen.is_some() && !over_hud => CursorIcon::None,
        _ if app.tool.pen.is_some() => CursorIcon::Default,
        _ if app.tool.frame || app.tool.comment => CursorIcon::Crosshair,
        _ if app.tool.note && !over_hud => CursorIcon::Text,
        _ if app.link_at(app.cursor).is_some() || app.comment_link => CursorIcon::PointingHand,
        _ if let Some(typing) = app.comment_card_at(app.cursor) => if typing { CursorIcon::Text } else { CursorIcon::Default },
        _ if app.arrow_end_at(app.cursor).is_some() => CursorIcon::Grab,
        _ if !over_hud && app.turn_corner_at(app.cursor).is_some() => CursorIcon::None,
        _ => match app.handle_at(app.cursor) {
            Some(side) => side_icon(side, app.selection_box().map_or(0.0, |b| b.angle)),
            None => app.crop_side_at(app.cursor).map_or(CursorIcon::Default, |side| side_icon(side, 0.0)),
        },
    }
}

/// For dragging this side or corner (-1 = left / top, 1 = right / bottom) of a box turned by
/// `angle`: the nearest of the four directions.
fn side_icon(side: (i8, i8), angle: f64) -> CursorIcon {
    let dir = (side.1 as f64).atan2(side.0 as f64) + angle;
    match (dir / std::f64::consts::FRAC_PI_4).round().rem_euclid(4.0) as i32 {
        0 => CursorIcon::ResizeHorizontal,
        1 => CursorIcon::ResizeNwSe,
        2 => CursorIcon::ResizeVertical,
        _ => CursorIcon::ResizeNeSw,
    }
}

/// Outside the corner of a drawing, and while it's turned: a bent arrow with two heads instead of
/// the mouse (Windows has none for this).
fn draw_turn_cursor(app: &App, ctx: &egui::Context, ppp: f64) {
    let (corner, angle) = match &app.tool.drag {
        Drag::Turn(t) => (t.corner, t.now().angle),
        _ if !app.cursor_in_window || app.space_down || app.picking() || ctx.is_pointer_over_egui() => return,
        _ => match (app.turn_corner_at(app.cursor), app.selection_box()) {
            (Some(c), Some(b)) => (c, b.angle),
            _ => return,
        },
    };
    const R: f32 = 9.0;
    let dir = ((corner.1 as f64).atan2(corner.0 as f64) + angle) as f32;
    let mid = pt(app.cursor, ppp) - Vec2::angled(dir) * R * 0.8;
    let on = |a: f32, r: f32| mid + Vec2::angled(dir + a) * r;
    let arc: Vec<Pos2> = (-8..=8).map(|i| on(i as f32 * 0.1, R)).collect();
    let head = |s: f32| vec![on(s * 0.55, R - 4.2), on(s * 1.05, R), on(s * 0.55, R + 4.2)];
    let p = ctx.layer_painter(egui::LayerId::background());
    for stroke in [Stroke::new(4.5, Color32::from_black_alpha(190)), Stroke::new(1.8, Color32::WHITE)] {
        for line in [arc.clone(), head(1.0), head(-1.0)] {
            p.add(egui::Shape::line(line, stroke));
        }
    }
}

/// Screen (physical px) -> egui points.
fn pt(p: DVec2, ppp: f64) -> Pos2 {
    Pos2::new((p.x / ppp) as f32, (p.y / ppp) as f32)
}

/// Pause badge on paused videos, spinner on videos still being prepared.
fn draw_video_badges(app: &App, ctx: &egui::Context, ppp: f64, visible: &[Item]) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    for it in visible {
        let Some(m) = app.media.get(it.media) else { continue };
        let Some(v) = m.video.as_ref() else { continue };
        let tl = pt(app.camera.world_to_screen(it.pos), ppp);
        let size = (it.size * app.camera.zoom / ppp).as_vec2();
        if size.y < 40.0 {
            continue;
        }
        let c = tl + Vec2::new(22.0, 22.0);
        if v.paused {
            painter.circle_filled(c, 13.0, Color32::from_black_alpha(160));
            for dx in [-4.0, 4.0] {
                painter.rect_filled(Rect::from_center_size(c + Vec2::new(dx, 0.0), Vec2::new(3.5, 11.0)), 1.0, Color32::WHITE);
            }
        } else if v.info.is_none() && !matches!(m.state, crate::media::MediaState::Failed(_)) {
            let r = Rect::from_min_size(tl, Vec2::new(size.x, size.y));
            painter.text(r.center(), Align2::CENTER_CENTER, "loading video…", FontId::proportional(13.0), Color32::GRAY);
        }
    }
}

/// What's going on in the background (saving, loading, proxies, ffmpeg).
/// Second value: ffmpeg is missing (shown as an error).
fn work_notes(app: &App) -> (Vec<String>, Option<String>) {
    let mut notes: Vec<String> = Vec::new();
    for j in &app.grab.jobs {
        if app.grab.preparing() {
            notes.push("getting the download tools (only once, ~30 s)…".into());
            break;
        }
        notes.push(match j.percent {
            Some(p) => format!("downloading from {} {:.0}%", j.platform, p),
            None => format!("downloading from {}…", j.platform),
        });
    }
    notes.extend(app.sequences.note());
    if app.grab.busy() || app.sequences.busy() {
        notes.push("Esc = cancel".into());
    }
    if app.is_saving() {
        notes.push("saving…".into());
    }
    if let Some(o) = app.online_here()
        && o.downloading()
    {
        notes.push(format!(
            "getting media {}/{} ({:.0} MB)",
            o.dl_done,
            o.dl_total.max(o.dl_done),
            o.received_bytes() as f64 / 1e6
        ));
    }
    if let Some(o) = app.online_here()
        && o.sending() > 0
    {
        notes.push(format!("sending media {}/{}", o.sent, o.sent + o.sending()));
    }
    if let Some(s) = &app.share {
        notes.push(format!("putting \"{}\" online…", s.name));
    }
    let loading = app.loader.in_flight + app.video_jobs.preparing;
    if loading > 0 {
        notes.push(format!("loading {loading}"));
    }
    if app.video_jobs.proxies_pending > 0 {
        notes.push(format!("making proxies {}", app.video_jobs.proxies_pending));
    }
    let mut ff_missing = None;
    match ffmpeg::status() {
        ffmpeg::Status::Searching if app.video_stats.videos > 0 => notes.push("looking for ffmpeg…".into()),
        ffmpeg::Status::Downloading => notes.push("downloading ffmpeg (first run only)…".into()),
        ffmpeg::Status::Missing(e) => ff_missing = Some(format!("ffmpeg unavailable: {e}")),
        _ => {}
    }
    (notes, ff_missing)
}

const ERROR: Color32 = Color32::from_rgb(0xff, 0x80, 0x60);

/// Above the toolbar: status messages (5 s) and background work. With `Prefs::messages` off only
/// what's wrong with saving or ffmpeg.
fn draw_notification(app: &App, ctx: &egui::Context, actions: &mut UiActions) {
    let mut lines: Vec<(String, Color32)> = Vec::new();
    if let Some((msg, t)) = &app.status
        && t.elapsed() < Duration::from_secs(5)
        && (app.prefs.messages || app.status_alert)
    {
        lines.push((msg.clone(), if app.status_alert { ERROR } else { theme::LILAC }));
    }
    let (notes, ff_missing) = work_notes(app);
    if let Some(m) = ff_missing {
        lines.push((m, ERROR));
    }
    if !notes.is_empty() && app.prefs.messages {
        lines.push((notes.join(" · "), theme::LILAC.gamma_multiply(0.7)));
        ctx.request_repaint_after(Duration::from_millis(250)); // counts change as work finishes
    }
    hud::draw_messages(app, ctx, lines, actions);
}

/// The snapping guides of the drag going on (`snap.rs`): thin lines across what lines up.
fn draw_guides(app: &App, ctx: &egui::Context, ppp: f64) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    for g in &app.tool.guides {
        let (a, b) = match g.axis {
            0 => (DVec2::new(g.line.at, g.line.from), DVec2::new(g.line.at, g.line.to)),
            _ => (DVec2::new(g.line.from, g.line.at), DVec2::new(g.line.to, g.line.at)),
        };
        let (a, b) = (pt(app.camera.world_to_screen(a), ppp), pt(app.camera.world_to_screen(b), ppp));
        // Half see-through, on a soft dark edge so it shows on pictures too.
        painter.line_segment([a, b], Stroke::new(3.0, Color32::from_black_alpha(60)));
        painter.line_segment([a, b], Stroke::new(1.0, theme::LILAC.gamma_multiply(0.5)));
    }
}

/// While resizing: under each picture or video, how big it is next to its real pixels (100 % =
/// real size; Illia, 21 Dec: "so i keep noticing ... if u scale it too much"). Over 100 % the
/// number goes yellowish, orange, red (`size_color`): bigger than it is, so softer.
fn draw_size_badges(app: &mut App, ctx: &egui::Context, ppp: f64) {
    let crate::tools::Drag::Scale { start, .. } = &app.tool.drag else { return };
    let ids: Vec<crate::board::ItemId> = start.iter().take(50).map(|s| s.0).collect();
    if app.cropping().is_some() {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("size-badges")));
    let screen = ctx.content_rect();
    for id in ids {
        let Some(it) = app.board.get(id).cloned() else { continue };
        if it.note.is_some() || it.stroke.is_some() || it.comment.is_some() {
            continue;
        }
        let Some(px) = app.media.get(it.media).and_then(|m| m.pixels()) else { continue };
        let [u0, _, u1, _] = it.crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let pct = it.size.x / (px.x * (u1 - u0)).max(1e-9) * 100.0;
        if !pct.is_finite() {
            continue;
        }
        let corner = pt(app.camera.world_to_screen(it.max()), ppp);
        let text = if pct < 9.95 { format!("{pct:.1}%") } else { format!("{pct:.0}%") };
        let galley = ctx.fonts_mut(|f| f.layout_no_wrap(text, theme::rubik(12.5), size_color(pct)));
        let size = Vec2::new(galley.size().x + 24.0, BADGE_H);
        // (Its corner off the window, while the picture still shows: kept at the window's edge.)
        let shows = Rect::from_min_max(pt(app.camera.world_to_screen(it.pos), ppp), corner);
        if !screen.intersects(shows) {
            continue;
        }
        let x = (corner.x - size.x).clamp(screen.left() + 8.0, (screen.right() - size.x - 8.0).max(8.0));
        let y = (corner.y + 8.0).clamp(screen.top() + 8.0, (screen.bottom() - hud::DOCK_H - size.y - 8.0).max(8.0));
        let rect = Rect::from_min_size(Pos2::new(x, y), size);
        // (The look of the note colour picker: a dark glass pill.)
        let tex = backdrop(app, true);
        painter.add(glass(ctx, &tex, rect, BADGE_H * 0.5, theme::FILE_PANEL));
        painter.galley(rect.center() - galley.size() * 0.5, galley, theme::WHITE);
    }
}
const BADGE_H: f32 = 28.0;

/// Ctrl held over a PDF's slide: its links show (the one under the mouse brighter); Ctrl+click
/// opens it (`App::link_at`).
fn draw_slide_links(app: &App, ctx: &egui::Context, ppp: f64) {
    if !app.cmd() || ctx.is_pointer_over_egui() {
        return;
    }
    let p = app.camera.screen_to_world(app.cursor);
    let Some(it) = app.board.items().iter().rev().find(|it| p.cmpge(it.pos).all() && p.cmple(it.max()).all()) else { return };
    let Some(links) = &it.links else { return };
    let (at, size) = it.whole();
    let hot = crate::pdf::link_at(links, (p - at) / size.max(DVec2::splat(1e-9)));
    let painter = ctx.layer_painter(egui::LayerId::background());
    let clip = Rect::from_min_max(pt(app.camera.world_to_screen(it.pos), ppp), pt(app.camera.world_to_screen(it.max()), ppp));
    let painter = painter.with_clip_rect(clip);
    for l in links.iter() {
        let [x0, y0, x1, y1] = l.r.map(|v| v as f64);
        let a = pt(app.camera.world_to_screen(at + size * DVec2::new(x0, y0)), ppp);
        let b = pt(app.camera.world_to_screen(at + size * DVec2::new(x1, y1)), ppp);
        let r = Rect::from_min_max(a, b).expand(2.0);
        let on = hot.is_some_and(|h| std::ptr::eq(h, l));
        painter.rect_filled(r, 4.0, theme::LILAC.gamma_multiply(if on { 0.28 } else { 0.12 }));
        painter.rect_stroke(r, 4.0, Stroke::new(if on { 1.5 } else { 1.0 }, theme::LILAC.gamma_multiply(if on { 1.0 } else { 0.6 })), StrokeKind::Outside);
    }
}

/// The size badge's number: white up to real size, then yellowish, orange, red the bigger it gets
/// (150 %, 200 %, 300 % and over).
fn size_color(pct: f64) -> Color32 {
    const STOPS: [(f64, [u8; 3]); 4] = [(100.0, [0xd7, 0xd7, 0xd7]), (150.0, [0xff, 0xdc, 0x5a]), (200.0, [0xff, 0x9a, 0x3c]), (300.0, [0xff, 0x4a, 0x3c])];
    let (mut lo, mut hi) = (STOPS[0], STOPS[0]);
    for w in STOPS.windows(2) {
        (lo, hi) = (w[0], w[1]);
        if pct <= w[1].0 {
            break;
        }
    }
    let t = ((pct - lo.0) / (hi.0 - lo.0)).clamp(0.0, 1.0) as f32;
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(mix(lo.1[0], hi.1[0]), mix(lo.1[1], hi.1[1]), mix(lo.1[2], hi.1[2]))
}

/// The outline of a box on screen (corners from its top left on, clockwise).
fn box_outline(p: &egui::Painter, corners: [Pos2; 4], turned: bool, stroke: Stroke) {
    if turned {
        p.add(egui::Shape::closed_line(corners.to_vec(), stroke));
    } else {
        p.rect_stroke(Rect::from_two_pos(corners[0], corners[2]), 0.0, stroke, StrokeKind::Outside);
    }
}

fn round_handle(p: &egui::Painter, at: Pos2) {
    p.circle(at, HANDLE_SIZE as f32 * 0.55, Color32::WHITE, Stroke::new(1.5, ACCENT));
}

fn draw_selection_overlay(app: &mut App, ctx: &egui::Context, ppp: f64) {
    if app.editing.is_some() {
        return; // the note editor draws its own selection frame
    }
    let painter = ctx.layer_painter(egui::LayerId::background());

    // Outline each selected item that's on screen.
    let (vmin, vmax) = app.camera.visible_world();
    let selected_count = app.selection.len();
    if selected_count > 1 && selected_count < 2000 {
        for it in app.board.items().iter().filter(|it| app.selection.contains(&it.id)) {
            let max = it.max();
            if max.x < vmin.x || max.y < vmin.y || it.pos.x > vmax.x || it.pos.y > vmax.y {
                continue;
            }
            if let Some(b) = crate::draw::TurnBox::around(std::iter::once(it)) {
                let corners = b.corners().map(|p| pt(app.camera.world_to_screen(p), ppp));
                box_outline(&painter, corners, b.angle != 0.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.7)));
            }
        }
    }

    // An arrow being edited: a round handle on each end instead of the box.
    if let Some(a) = app.editing_arrow() {
        for end in [a.from, a.tip] {
            round_handle(&painter, pt(app.camera.world_to_screen(end), ppp));
        }
    } else if let Some(b) = if let Drag::Turn(t) = &app.tool.drag { Some(t.now()) } else { app.selection_box() } {
        let turned = b.angle != 0.0;
        let corners = b.corners().map(|p| pt(app.camera.world_to_screen(p), ppp));
        box_outline(&painter, corners, turned, Stroke::new(1.5, ACCENT));
        let hs = HANDLE_SIZE as f32;
        for c in corners {
            if turned {
                let at = |i: f32| c + Vec2::angled(b.angle as f32 + (i + 0.5) * std::f32::consts::FRAC_PI_2) * (hs - 1.5) * std::f32::consts::FRAC_1_SQRT_2;
                let quad = (0..4).map(|i| at(i as f32)).collect();
                painter.add(egui::Shape::convex_polygon(quad, Color32::WHITE, Stroke::new(1.5, ACCENT)));
                continue;
            }
            let hr = Rect::from_center_size(c, Vec2::splat(hs));
            painter.rect_filled(hr, 1.0, Color32::WHITE);
            painter.rect_stroke(hr, 1.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
        }
    }
    // Being turned: how far.
    if let Drag::Turn(t) = &app.tool.drag {
        let g = galley(ctx, format!("{:.0}°", t.now().angle.to_degrees() + 0.0), theme::rubik(13.0), theme::WHITE);
        let r = Rect::from_min_size(pt(app.cursor, ppp) + Vec2::new(16.0, 14.0), g.size() + Vec2::new(14.0, 8.0));
        painter.rect_filled(r, 6.0, theme::BG32);
        painter.galley(r.min + Vec2::new(7.0, 4.0), g, theme::WHITE);
    }
    draw_turn_cursor(app, ctx, ppp);

    // Marquee.
    if let Drag::Marquee { start, current, .. } = &app.tool.drag {
        let r = Rect::from_two_pos(pt(*start, ppp), pt(*current, ppp));
        painter.rect_filled(r, 0.0, ACCENT.gamma_multiply(0.12));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    }
}

// ---------------------------------------------------------------------------
// Storyboard: frames, note colours
// ---------------------------------------------------------------------------

/// The frames' numbers, and where the frame tool would put the next one.
fn draw_frames(app: &App, ctx: &egui::Context, ppp: f64) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let on_screen = |pos: DVec2, size: DVec2| {
        Rect::from_two_pos(pt(app.camera.world_to_screen(pos), ppp), pt(app.camera.world_to_screen(pos + size), ppp))
    };
    let screen = ctx.content_rect().expand(30.0);
    for (i, f) in crate::frames::in_order(app.board.items()).iter().enumerate() {
        let r = on_screen(f.pos, f.size);
        if (r.width() as f64) < crate::frames::NAME_FROM_PT || !screen.intersects(r) {
            continue;
        }
        painter.text(r.min - Vec2::new(0.0, 8.0), Align2::LEFT_BOTTOM, format!("{:02}", i + 1), theme::rubik(13.0), theme::WHITE);
    }
    if app.tool.frame && app.cursor_in_window && !app.space_down && !ctx.is_pointer_over_egui() {
        let r = on_screen(app.frame_spot(), app.frame_format().1);
        painter.rect_filled(r, 0.0, Color32::from_white_alpha(36));
        painter.rect_stroke(r, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
    }
}

pub(crate) fn rgb32([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// With the pen or eraser: a circle as big as it is, instead of the mouse pointer (under the panels).
fn draw_pen_cursor(app: &App, ctx: &egui::Context, ppp: f64) {
    let Some(pen) = app.tool.pen else { return };
    if !app.cursor_in_window || app.picking() || app.space_down || ctx.is_pointer_over_egui() || matches!(app.tool.drag, Drag::Pan { .. }) {
        return;
    }
    let size = match pen {
        Pen::Erase => app.prefs.eraser_size,
        Pen::Arrow => app.prefs.shape_size,
        _ if pen.shape() => return, // (a crosshair)
        _ => app.prefs.pen_size,
    };
    let r = (size * 0.5 / ppp as f32).max(2.5); // (a tiny pen still shows)
    let at = pt(app.cursor, ppp);
    let p = ctx.layer_painter(egui::LayerId::background());
    p.circle_stroke(at, r + 0.5, Stroke::new(1.0, Color32::from_black_alpha(140)));
    let col = if pen.draws() { rgb32(app.prefs.pen_color) } else { theme::WHITE };
    p.circle_stroke(at, r - 0.5, Stroke::new(1.0, col));
}

/// Circles above the selected note(s), or the one being typed: click = that colour.
fn draw_note_colors(app: &mut App, ctx: &egui::Context, ppp: f64) {
    const STEP: f32 = 22.0;
    const H: f32 = 28.0;
    app.note_colors = Rect::NOTHING;
    let Some(now) = app.note_color() else { return };
    let (a, b) = if let Some(ed) = &app.editing {
        let text = if ed.text.is_empty() { "Type a note…".to_string() } else { ed.text.clone() };
        (ed.pos, ed.pos + notes::Note { text, size: ed.size, color: ed.color }.natural_size() * ed.scale)
    } else {
        let Some(r) = app.board.bounds(Some(&app.selection)) else { return };
        r
    };
    let (a, b) = (pt(app.camera.world_to_screen(a), ppp), pt(app.camera.world_to_screen(b), ppp));
    let screen = ctx.content_rect();
    if !screen.intersects(Rect::from_min_max(a, b)) {
        return;
    }
    let size = Vec2::new(notes::COLORS.len() as f32 * STEP + 10.0, H);
    let above = a.y - 12.0 - H;
    let y = if above >= screen.top() + 8.0 { above } else { b.y + 12.0 };
    let at = Pos2::new(a.x.clamp(8.0, (screen.right() - size.x - 8.0).max(8.0)), y.clamp(8.0, (screen.bottom() - hud::DOCK_H - H - 8.0).max(8.0)));
    let rect = Rect::from_min_size(at, size);
    app.note_colors = rect;
    let tex = backdrop(app, true);
    egui::Area::new(egui::Id::unique("note-colors")).fixed_pos(at).constrain(false).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.allocate_exact_size(size, egui::Sense::click());
        ui.painter().add(glass(ctx, &tex, rect, H * 0.5, theme::FILE_PANEL));
        for (i, c) in notes::COLORS.into_iter().enumerate() {
            let center = Pos2::new(rect.left() + 5.0 + STEP * (i as f32 + 0.5), rect.center().y);
            let hit = Rect::from_center_size(center, Vec2::new(STEP, H));
            let resp = ui.interact(hit, egui::Id::unique(("note-color", i)), egui::Sense::click());
            let t = hover_t(ctx, &resp);
            let p = ui.painter();
            match notes::look(c).fill {
                Some([r, g, b]) => p.circle_filled(center, 6.5 + t, Color32::from_rgb(r, g, b)),
                None => p.circle(center, 6.0 + t, theme::BG32, Stroke::new(1.0, theme::GREY)),
            };
            if c == now {
                p.circle_stroke(center, 9.5, Stroke::new(1.5, theme::LILAC));
            }
            if resp.clicked() {
                app.set_note_color(c);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Video playback bar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Icon {
    Play,
    Pause,
    StepBack,
    StepFwd,
    Sound,
    Muted,
}

fn icon_button(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
    let t = hover_t(ui.ctx(), &resp);
    if t > 0.0 {
        ui.painter().rect_filled(rect, 5.0, ui.visuals().widgets.hovered.bg_fill.gamma_multiply(t));
    }
    let c = rect.center();
    let col = Color32::WHITE;
    let p = ui.painter();
    let tri = |center: Pos2, dir: f32, s: f32| {
        egui::Shape::convex_polygon(
            vec![center + Vec2::new(-s * 0.55 * dir, -s), center + Vec2::new(s * 0.75 * dir, 0.0), center + Vec2::new(-s * 0.55 * dir, s)],
            col,
            Stroke::NONE,
        )
    };
    match icon {
        Icon::Play => {
            p.add(tri(c + Vec2::new(1.0, 0.0), 1.0, 7.0));
        }
        Icon::Pause => {
            for dx in [-3.5, 3.5] {
                p.rect_filled(Rect::from_center_size(c + Vec2::new(dx, 0.0), Vec2::new(3.5, 13.0)), 1.0, col);
            }
        }
        Icon::StepBack => {
            p.rect_filled(Rect::from_center_size(c + Vec2::new(-5.0, 0.0), Vec2::new(2.5, 11.0)), 0.5, col);
            p.add(tri(c + Vec2::new(1.5, 0.0), -1.0, 5.5));
        }
        Icon::StepFwd => {
            p.add(tri(c + Vec2::new(-1.5, 0.0), 1.0, 5.5));
            p.rect_filled(Rect::from_center_size(c + Vec2::new(5.0, 0.0), Vec2::new(2.5, 11.0)), 0.5, col);
        }
        Icon::Sound | Icon::Muted => {
            // Speaker: small box + cone.
            let o = c + Vec2::new(-4.0, 0.0);
            p.rect_filled(Rect::from_center_size(o + Vec2::new(-2.5, 0.0), Vec2::new(4.0, 6.0)), 1.0, col);
            p.add(egui::Shape::convex_polygon(
                vec![o + Vec2::new(-1.0, -3.0), o + Vec2::new(4.0, -7.0), o + Vec2::new(4.0, 7.0), o + Vec2::new(-1.0, 3.0)],
                col,
                Stroke::NONE,
            ));
            let s = Stroke::new(1.6, col);
            if matches!(icon, Icon::Muted) {
                let x = c + Vec2::new(6.0, 0.0);
                p.line_segment([x + Vec2::new(-3.0, -3.0), x + Vec2::new(3.0, 3.0)], s);
                p.line_segment([x + Vec2::new(-3.0, 3.0), x + Vec2::new(3.0, -3.0)], s);
            } else {
                for r in [4.0, 7.5] {
                    let pts: Vec<Pos2> = (0..=8)
                        .map(|i| {
                            let a = (-0.8 + 1.6 * i as f32 / 8.0) as f32;
                            o + Vec2::new(4.5 + r * a.cos(), r * a.sin())
                        })
                        .collect();
                    p.add(egui::Shape::line(pts, s));
                }
            }
        }
    }
    resp.on_hover_text(tip)
}

fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    format!("{}:{:05.2}", (t / 60.0).floor() as u64, t % 60.0)
}

/// A clip smaller than this on screen (its longer side, points) has no playback bar and buttons.
const CLIP_UI_PT: f32 = 200.0;
/// Its buttons sit inside it if they fit in there at this size, otherwise always above it.
const CLIP_UI_INSIDE_PT: f32 = 360.0;
const CLIP_UI_FADE_SECS: f32 = 0.1;
/// Zoomed in until a clip fills the window (this many times its size both ways), it has none either:
/// they'd only lie on the picture.
const CLIP_UI_MAX: f32 = 1.05;

/// The clip (its size on screen) fills the whole window.
fn zoomed_into(clip: Vec2, window: Vec2) -> bool {
    (clip.x / window.x).min(clip.y / window.y) > CLIP_UI_MAX
}

/// Where the buttons of a clip go and from which size on they show: (inside it, its longer side
/// on screen). Doesn't depend on the zoom, so they never jump while zooming.
fn clip_ui(size: Vec2, buttons_w: f32) -> (bool, f32) {
    let fits = ((buttons_w + 30.0) / size.x).max((theme::BTN_H + 30.0) / size.y) * size.max_elem();
    if fits <= CLIP_UI_INSIDE_PT { (true, fits.max(CLIP_UI_PT)) } else { (false, CLIP_UI_PT) }
}

/// Controls under the selected clip: play/pause, frame step, timeline scrubbing.
fn draw_playback_bar(app: &App, ctx: &egui::Context, ppp: f64, actions: &mut UiActions) {
    if !matches!(app.tool.drag, Drag::None) {
        return; // stay out of the way while moving/scaling
    }
    let Some((item_id, mid)) = app.selected_video() else { return };
    let Some(it) = app.board.items().iter().find(|i| i.id == item_id) else { return };
    let Some(v) = app.media.get(mid).and_then(|m| m.video.as_ref()) else { return };

    // Zoomed far out (the clip is small), or far into it: all of it fades away.
    let width = |s: &str| galley(ctx, s, theme::rubik(16.0), theme::WHITE).size().x + 30.0;
    let (crop_w, export_w, refresh_w) = (width("Crop"), width("Export"), width("Refresh"));
    let sequence = app.sequence_of(mid);
    let label_w = export_w + 8.0 + crop_w + if sequence.is_some() { refresh_w + 8.0 } else { 0.0 };
    let (inside, show_from) = clip_ui(Vec2::new(it.size.x as f32, it.size.y as f32), label_w);
    let on_screen = it.size * app.camera.zoom / ppp;
    let on_screen = Vec2::new(on_screen.x as f32, on_screen.y as f32);
    let fits = on_screen.max_elem() >= show_from && !zoomed_into(on_screen, ctx.content_rect().size());
    let shown = ctx.animate_bool_with_time(egui::Id::unique(("clip-controls", item_id)), fits, CLIP_UI_FADE_SECS);
    if shown <= 0.0 {
        return;
    }

    let now = Instant::now();
    let t = v.media_time(now);
    let dur = v.duration();
    let tl = pt(app.camera.world_to_screen(it.pos), ppp);
    let br = pt(app.camera.world_to_screen(it.max()), ppp);
    let screen = ctx.content_rect();
    let bar_w = (br.x - tl.x).clamp(420.0, 780.0).min(screen.width() - 24.0);
    let x = ((tl.x + br.x) * 0.5 - bar_w * 0.5).clamp(screen.left() + 12.0, (screen.right() - bar_w - 12.0).max(12.0));
    let bar_h = 44.0;
    if !screen.intersects(Rect::from_min_max(tl, br)) {
        return; // (it would stick to the window's edge, far from its clip)
    }
    // No room below: it stays in the window, over the clip and above the toolbar.
    let y = (br.y + 8.0).min(screen.bottom() - hud::DOCK_H - bar_h - 8.0).max(crate::topbar::BOTTOM + 8.0);

    egui::Area::new(egui::Id::unique("playback-bar")).fixed_pos(Pos2::new(x, y)).constrain(false).order(egui::Order::Foreground).show(
        ctx,
        |ui| {
            ui.multiply_opacity(shown);
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(bar_w - 16.0);
                ui.horizontal(|ui| {
                    let playing = !v.paused;
                    use crate::hotkeys::Action as A;
                    let keys = &app.prefs.hotkeys;
                    let (icon, tip) = if playing { (Icon::Pause, keys.tip("Pause", A::Play)) } else { (Icon::Play, keys.tip("Play", A::Play)) };
                    if icon_button(ui, icon, &tip).clicked() {
                        actions.playback.push(PlayAction::Toggle(mid));
                    }
                    if icon_button(ui, Icon::StepBack, &keys.tip("Previous frame", A::PrevFrame)).clicked() {
                        actions.playback.push(PlayAction::Step(mid, -1));
                    }
                    if icon_button(ui, Icon::StepFwd, &keys.tip("Next frame", A::NextFrame)).clicked() {
                        actions.playback.push(PlayAction::Step(mid, 1));
                    }
                    // Fixed-width labels (sized for the longest value this clip can show),
                    // so the timeline doesn't change length as the numbers change.
                    let mono = egui::TextStyle::Monospace.resolve(ui.style());
                    let text_w = |s: String| galley(ctx, s, mono.clone(), theme::GREY).size().x;
                    let time_w = text_w(fmt_time(dur).chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect());
                    let digits = (v.frame_count().max(1) - 1).to_string().len();
                    let frame_w = text_w(format!("f{}", "0".repeat(digits)));
                    let fixed = |ui: &mut egui::Ui, w: f32, text: String, color: Color32| {
                        ui.add_sized([w, 20.0], egui::Label::new(egui::RichText::new(text).font(mono.clone()).color(color)))
                    };
                    fixed(ui, time_w, fmt_time(t), ui.visuals().text_color());
                    let gap = ui.spacing().item_spacing.x;
                    let after = time_w + frame_w + MENU_W + 24.0 + gap * 4.0; // dur, frame, speed menu
                    ui.spacing_mut().slider_width = (ui.available_width() - after).max(60.0);
                    let mut value = t;
                    let resp = ui.add(egui::Slider::new(&mut value, 0.0..=dur.max(0.001)).show_value(false));
                    if resp.drag_started() {
                        actions.playback.push(PlayAction::ScrubStart(mid));
                    }
                    // Clicking or dragging the timeline pauses at that frame, and it stays
                    // paused when you let go (you pick a moment and want it held).
                    if resp.changed() {
                        actions.playback.push(PlayAction::Seek(mid, value, true));
                    }
                    fixed(ui, time_w, fmt_time(dur), ui.visuals().text_color());
                    fixed(ui, frame_w, format!("f{}", v.frame_playing(now)), ui.visuals().weak_text_color())
                        .on_hover_text("Frame number");
                    // Made from frames on this PC: its frame rate, instead of the speed.
                    if let Some(link) = sequence {
                        fps_menu(ui, egui::Id::unique(("clip-fps", mid)), link.fps, |r| actions.seq_fps = Some((mid, r)));
                    } else {
                        speed_menu(ui, egui::Id::unique(("clip-speed", mid)), v.speed, |s| {
                            actions.playback.push(PlayAction::Speed(mid, s));
                        });
                    }
                });
            });
        },
    );

    // "Crop" on top of the clip (top-right corner; above it when it's too narrow), and left of
    // it "Export", and "Refresh" when the clip was made from frames on this PC.
    let tex = backdrop(app, false);
    // (The same width whatever they say: they don't move while something is being done.)
    let refreshing = app.sequences.refreshing(mid);
    let pos = if inside {
        Pos2::new(br.x - label_w - 10.0, tl.y + 10.0)
    } else {
        Pos2::new(br.x - label_w, tl.y - theme::BTN_H - 8.0)
    };
    let x = pos.x.min(screen.right() - label_w - 8.0).max(screen.left() + 8.0);
    // (Below the top bar, not on it.)
    let pos = Pos2::new(x, pos.y.min(screen.bottom() - hud::DOCK_H - theme::BTN_H - 8.0).max(crate::topbar::BOTTOM + 8.0));
    egui::Area::new(egui::Id::unique("crop-button")).fixed_pos(pos).constrain(false).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.multiply_opacity(shown);
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.horizontal(|ui| {
            let folder = sequence.map_or("your Downloads folder".into(), |l| l.seq.folder.display().to_string());
            let tip = format!("Save it as an mp4 in {folder} and show it there\n{}+click: choose where", cmd_label());
            let exporting = app.is_exporting(mid);
            let label = if exporting { "Wait..." } else { "Export" };
            if glass_button(ui, &tex, label, export_w).on_hover_text(tip).clicked() && !exporting {
                actions.export = Some(mid);
            }
            if let Some(link) = sequence {
                let tip = format!("Load the frames again: {} in {}", link.seq.label(), link.seq.folder.display());
                let label = if refreshing { "Wait..." } else { "Refresh" };
                if glass_button(ui, &tex, label, refresh_w).on_hover_text(tip).clicked() && !refreshing {
                    actions.refresh = Some(mid);
                }
            }
            if glass_button(ui, &tex, "Crop", crop_w).on_hover_text("Cut a part of this clip into a new clip").clicked() {
                actions.open_crop = Some((item_id, mid));
            }
        });
    });
}

/// "Export" on a selected GIF, where a clip has it: an mp4 of it (much smaller than the GIF, and it
/// plays everywhere). Same fading as the clip's buttons.
fn draw_gif_export(app: &App, ctx: &egui::Context, ppp: f64, actions: &mut UiActions) {
    if !matches!(app.tool.drag, Drag::None) {
        return;
    }
    let Some((item_id, mid)) = app.selected_gif() else { return };
    let Some(it) = app.board.items().iter().find(|i| i.id == item_id) else { return };
    let export_w = galley(ctx, "Export", theme::rubik(16.0), theme::WHITE).size().x + 30.0;
    let (inside, show_from) = clip_ui(Vec2::new(it.size.x as f32, it.size.y as f32), export_w);
    let on_screen = it.size * app.camera.zoom / ppp;
    let on_screen = Vec2::new(on_screen.x as f32, on_screen.y as f32);
    let fits = on_screen.max_elem() >= show_from && !zoomed_into(on_screen, ctx.content_rect().size());
    let shown = ctx.animate_bool_with_time(egui::Id::unique(("clip-controls", item_id)), fits, CLIP_UI_FADE_SECS);
    if shown <= 0.0 {
        return;
    }
    let tl = pt(app.camera.world_to_screen(it.pos), ppp);
    let br = pt(app.camera.world_to_screen(it.max()), ppp);
    let screen = ctx.content_rect();
    if !screen.intersects(Rect::from_min_max(tl, br)) {
        return;
    }
    let tex = backdrop(app, false);
    let pos = if inside {
        Pos2::new(br.x - export_w - 10.0, tl.y + 10.0)
    } else {
        Pos2::new(br.x - export_w, tl.y - theme::BTN_H - 8.0)
    };
    let x = pos.x.min(screen.right() - export_w - 8.0).max(screen.left() + 8.0);
    let pos = Pos2::new(x, pos.y.min(screen.bottom() - hud::DOCK_H - theme::BTN_H - 8.0).max(crate::topbar::BOTTOM + 8.0));
    egui::Area::new(egui::Id::unique("gif-export")).fixed_pos(pos).constrain(false).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.multiply_opacity(shown);
        let tip = format!("Save it as an mp4 in your Downloads folder and show it there\n{}+click: choose where", cmd_label());
        let exporting = app.is_exporting(mid);
        let label = if exporting { "Wait..." } else { "Export" };
        if glass_button(ui, &tex, label, export_w).on_hover_text(tip).clicked() && !exporting {
            actions.export = Some(mid);
        }
    });
}

const MENU_W: f32 = 72.0;

/// "24 fps" dropdown of a clip made from an image sequence.
fn fps_menu(ui: &mut egui::Ui, id: egui::Id, current: u32, mut pick: impl FnMut(u32)) {
    let label = |r: u32| format!("{r} fps");
    egui::ComboBox::from_id_salt(id).width(MENU_W).selected_text(label(current)).show_ui(ui, |ui| {
        for r in crate::sequence::RATES {
            if ui.selectable_label(r == current, label(r)).clicked() {
                pick(r);
            }
        }
    });
}

/// "1x" dropdown with the slow-motion speeds.
fn speed_menu(ui: &mut egui::Ui, id: egui::Id, current: f64, mut pick: impl FnMut(f64)) {
    let label = |s: f64| if s >= 1.0 { format!("{s}x") } else { format!("{s}x") };
    egui::ComboBox::from_id_salt(id).width(MENU_W).selected_text(label(current)).show_ui(ui, |ui| {
        for s in crate::crop::SPEEDS.iter().rev() {
            if ui.selectable_label((current - s).abs() < 1e-9, label(*s)).clicked() {
                pick(*s);
            }
        }
    })
    .response
    .on_hover_text("Playback speed");
}

// ---------------------------------------------------------------------------
// Crop editor
// ---------------------------------------------------------------------------

/// How far (px) from a range edge a press still grabs it.
const EDGE_GRAB: f32 = 18.0;

/// Which part of the range strip is being dragged.
#[derive(Clone, Copy, PartialEq)]
enum StripDrag {
    In,
    Out,
    /// Whole range; grab offset from its start (seconds).
    Move(f64),
    Seek,
}

/// The crop popup: preview, play/pause + sound + speed, playhead bar, and a strip of
/// frames with the kept range (drag its edges or move it). Commit = cut it into a new
/// clip next to the original.
fn draw_crop(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some(ed) = app.crop.as_mut() else { return };

    // Upload what the editor decoded since last frame.
    if let Some((w, h, data)) = ed.new_frame.take() {
        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data);
        match ed.frame_tex.as_mut() {
            Some(t) if t.resolution() == [w as usize, h as usize] => t.set(img, egui::TextureOptions::LINEAR),
            _ => ed.frame_tex = Some(ctx.load_texture("crop-frame", img, egui::TextureOptions::LINEAR)),
        }
    }
    for (i, th) in std::mem::take(&mut ed.new_thumbs) {
        let img = egui::ColorImage::from_rgba_unmultiplied([th.w as usize, th.h as usize], &th.data);
        if let Some(slot) = ed.thumb_tex.get_mut(i) {
            *slot = Some(ctx.load_texture(format!("crop-thumb-{i}"), img, egui::TextureOptions::LINEAR));
        }
    }

    let screen = ctx.content_rect();
    let size = Vec2::new((screen.width() - 80.0).min(1280.0), (screen.height() - 80.0).min(840.0));
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(20));
    let modal = egui::Modal::new(egui::Id::unique("crop-editor")).backdrop_color(Color32::from_black_alpha(170)).frame(frame);
    let resp = modal.show(ctx, |ui| {
        let inner = size - Vec2::splat(40.0);
        ui.set_min_size(inner);
        ui.set_max_size(inner);
        let full = Rect::from_min_size(ui.cursor().min, inner);
        let p = ui.painter().clone();
        let dur = ed.duration().max(0.001);

        // --- Top row: title left, Commit + close right.
        let top = Rect::from_min_size(full.min, Vec2::new(inner.x, theme::BTN_H));
        let title = galley(ctx, "Crop clip", theme::rubik(18.0), theme::WHITE);
        p.galley(Pos2::new(top.left() + 4.0, top.center().y - title.size().y * 0.5), title.clone(), theme::WHITE);
        let name = galley(ctx, ed.name.clone(), theme::rubik(14.0), theme::GREY);
        p.galley(Pos2::new(top.left() + 4.0 + title.size().x + 14.0, top.center().y - name.size().y * 0.5), name, theme::GREY);

        let close = Rect::from_min_size(Pos2::new(top.right() - theme::BTN_H, top.top()), Vec2::splat(theme::BTN_H));
        let close_resp = ui.interact(close, egui::Id::unique("crop-close"), egui::Sense::click()).on_hover_text("Close (Esc)");
        let ct = hover_t(ctx, &close_resp);
        if ct > 0.0 {
            p.rect_filled(close, 10.0, theme::BUTTON_FILL.gamma_multiply(ct));
        }
        let s = Stroke::new(1.8, theme::WHITE);
        let c = close.center();
        p.line_segment([c + Vec2::new(-6.0, -6.0), c + Vec2::new(6.0, 6.0)], s);
        p.line_segment([c + Vec2::new(-6.0, 6.0), c + Vec2::new(6.0, -6.0)], s);
        if close_resp.clicked() {
            actions.crop_close = true;
        }

        let commit_g = galley(ctx, "Commit", theme::rubik(16.0), Color32::from_rgb(0x14, 0x12, 0x22));
        let commit = Rect::from_min_size(
            Pos2::new(close.left() - 10.0 - (commit_g.size().x + 40.0), top.top()),
            Vec2::new(commit_g.size().x + 40.0, theme::BTN_H),
        );
        let commit_resp = ui
            .interact(commit, egui::Id::unique("crop-commit"), egui::Sense::click())
            .on_hover_text("Cut the kept range into a new clip next to this one");
        p.rect_filled(commit, 10.0, theme::lerp_color(theme::LILAC, Color32::WHITE, hover_t(ctx, &commit_resp)));
        p.galley(commit.center() - commit_g.size() * 0.5, commit_g, Color32::from_rgb(0x14, 0x12, 0x22));
        if commit_resp.clicked() {
            actions.crop_commit = true;
        }

        // --- Bottom block (from the bottom up): strip, playhead bar, times, controls.
        let strip_h = 86.0;
        let strip = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - strip_h), full.max);
        let bar = Rect::from_min_max(Pos2::new(full.left(), strip.top() - 22.0), Pos2::new(full.right(), strip.top() - 8.0));
        let times_y = bar.top() - 14.0;
        let controls = Rect::from_min_max(Pos2::new(full.left(), times_y - 14.0 - 40.0), Pos2::new(full.right(), times_y - 14.0));
        let view = Rect::from_min_max(Pos2::new(full.left(), top.bottom() + 16.0), Pos2::new(full.right(), controls.top() - 12.0));

        // --- Viewport.
        p.rect_filled(view, 12.0, Color32::BLACK);
        let aspect = ed.info.width as f32 / ed.info.height.max(1) as f32;
        let fit = if view.width() / view.height() > aspect {
            Vec2::new(view.height() * aspect, view.height())
        } else {
            Vec2::new(view.width(), view.width() / aspect)
        };
        let pic = Rect::from_center_size(view.center(), fit);
        if let Some(tex) = &ed.frame_tex {
            p.image(tex.id(), pic, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            let g = galley(ctx, "loading…", theme::rubik(14.0), theme::GREY);
            p.galley(view.center() - g.size() * 0.5, g, theme::GREY);
        }
        // Click on the picture = play/pause.
        if ui.interact(pic, egui::Id::unique("crop-view"), egui::Sense::click()).clicked() {
            ed.toggle_play();
        }

        // --- Controls: play/pause, sound, speed (centred).
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(controls).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let total_w = 26.0 + 8.0 + 26.0 + 14.0 + 80.0;
        cui.add_space(((controls.width() - total_w) * 0.5).max(0.0));
        cui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
        let (icon, tip) = if ed.playing { (Icon::Pause, "Pause (Space)") } else { (Icon::Play, "Play the kept range (Space)") };
        if icon_button(&mut cui, icon, tip).clicked() {
            ed.toggle_play();
        }
        let (icon, tip) = if ed.audio {
            (Icon::Sound, "Sound is kept in the new clip (click to drop it).\nThe board itself doesn't play sound.")
        } else {
            (Icon::Muted, "The new clip will have no sound (click to keep it)")
        };
        if icon_button(&mut cui, icon, tip).clicked() {
            ed.audio = !ed.audio;
        }
        cui.add_space(6.0);
        let mut picked = None;
        speed_menu(&mut cui, egui::Id::unique("crop-speed"), ed.speed, |s| picked = Some(s));
        if let Some(s) = picked {
            ed.set_speed(s);
        }

        // --- Times: playhead / length left, kept range right.
        let mono = FontId::monospace(12.0);
        let left = galley(ctx, format!("{} / {}", crate::crop::fmt_time(ed.t), crate::crop::fmt_time(dur)), mono.clone(), theme::GREY);
        p.galley(Pos2::new(full.left(), times_y - left.size().y * 0.5), left, theme::GREY);
        let (a, b) = ed.range;
        let right = galley(
            ctx,
            format!("Keep {} → {}  ({:.2} s)", crate::crop::fmt_time(a), crate::crop::fmt_time(b), b - a),
            mono,
            theme::GREY,
        );
        p.galley(Pos2::new(full.right() - right.size().x, times_y - right.size().y * 0.5), right, theme::GREY);

        // --- Playhead bar (click / drag = seek).
        let x_of = |t: f64, r: Rect| r.left() + (t / dur) as f32 * r.width();
        let t_of = |x: f32, r: Rect| (((x - r.left()) / r.width()).clamp(0.0, 1.0) as f64) * dur;
        let track = Rect::from_center_size(bar.center(), Vec2::new(bar.width(), 4.0));
        p.rect_filled(track, 2.0, theme::DARK_GREY);
        p.rect_filled(Rect::from_min_max(track.min, Pos2::new(x_of(ed.t, track), track.bottom())), 2.0, theme::LILAC);
        let bar_resp = ui.interact(bar, egui::Id::unique("crop-bar"), egui::Sense::click_and_drag());
        if (bar_resp.clicked() || bar_resp.dragged())
            && let Some(pos) = bar_resp.interact_pointer_pos()
        {
            ed.seek(t_of(pos.x, track));
        }
        if bar_resp.hovered() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }

        // --- Strip of frames with the kept range.
        let cell_w = strip.width() / crate::crop::THUMBS as f32;
        let sp = p.with_clip_rect(strip);
        sp.rect_filled(strip, 8.0, Color32::from_rgb(0x1b, 0x1c, 0x1e));
        for (i, tex) in ed.thumb_tex.iter().enumerate() {
            let cell = Rect::from_min_size(Pos2::new(strip.left() + i as f32 * cell_w, strip.top()), Vec2::new(cell_w, strip_h));
            if let Some(tex) = tex {
                // Fill the cell (crop the thumbnail's middle).
                let [tw, th] = tex.resolution();
                let (ta, ca) = (tw as f32 / th as f32, cell.width() / cell.height());
                let uv = if ta > ca {
                    let u = ca / ta;
                    Rect::from_min_max(Pos2::new(0.5 - u * 0.5, 0.0), Pos2::new(0.5 + u * 0.5, 1.0))
                } else {
                    let v = ta / ca;
                    Rect::from_min_max(Pos2::new(0.0, 0.5 - v * 0.5), Pos2::new(1.0, 0.5 + v * 0.5))
                };
                sp.image(tex.id(), cell.shrink2(Vec2::new(0.5, 0.0)), uv, Color32::WHITE);
            }
        }
        let (xa, xb) = (x_of(a, strip), x_of(b, strip));
        // Dim what's cut away.
        sp.rect_filled(Rect::from_min_max(strip.min, Pos2::new(xa, strip.bottom())), 0.0, Color32::from_black_alpha(170));
        sp.rect_filled(Rect::from_min_max(Pos2::new(xb, strip.top()), strip.max), 0.0, Color32::from_black_alpha(170));
        // Range box + grips.
        let keep = Rect::from_min_max(Pos2::new(xa, strip.top()), Pos2::new(xb, strip.bottom()));
        p.rect_stroke(keep.shrink(1.5), 6.0, Stroke::new(3.0, theme::LILAC), StrokeKind::Inside);
        for x in [xa + 5.0, xb - 5.0] {
            p.rect_filled(Rect::from_center_size(Pos2::new(x, strip.center().y), Vec2::new(3.0, 22.0)), 1.5, theme::LILAC);
        }
        // Playhead: a line with a grip on top (drag it to scrub).
        let xp = x_of(ed.t, strip);
        let knob = Rect::from_center_size(Pos2::new(xp, strip.top() - 3.0), Vec2::new(14.0, 18.0));
        // Invisible extra room around the strip, so edges sitting at the very ends (full
        // range) are as easy to grab as ones in the middle.
        let area = strip.expand2(Vec2::new(EDGE_GRAB, 6.0)).union(knob.expand(2.0));
        let strip_resp = ui.interact(area, egui::Id::unique("crop-strip"), egui::Sense::click_and_drag());
        let drag_id = egui::Id::unique("crop-strip-drag");
        let near = |x: f32, edge: f32| (x - edge).abs() <= EDGE_GRAB;
        // What a press at `pos` grabs: the playhead grip first, then the range edges, the
        // playhead line, inside the range (move it), or outside (stretch the range there).
        let grab_at = |pos: Pos2| -> StripDrag {
            if knob.expand(3.0).contains(pos) {
                StripDrag::Seek
            } else if near(pos.x, xa) && (!near(pos.x, xb) || pos.x < (xa + xb) * 0.5) {
                StripDrag::In
            } else if near(pos.x, xb) {
                StripDrag::Out
            } else if (pos.x - xp).abs() <= 6.0 {
                StripDrag::Seek
            } else if pos.x > xa && pos.x < xb {
                StripDrag::Move(t_of(pos.x, strip) - a)
            } else if pos.x <= xa {
                StripDrag::In // before the range: it stretches back to here
            } else {
                StripDrag::Out // after it: stretches forward
            }
        };
        let grabbed_knob = strip_resp.dragged() && ctx.data(|d| d.get_temp::<StripDrag>(drag_id)) == Some(StripDrag::Seek);
        let knob_hot = grabbed_knob || strip_resp.hover_pos().is_some_and(|p| knob.expand(3.0).contains(p));
        p.line_segment([Pos2::new(xp, strip.top()), Pos2::new(xp, strip.bottom() + 4.0)], Stroke::new(2.0, Color32::WHITE));
        let knob_fill = if knob_hot { theme::LILAC } else { Color32::WHITE };
        p.rect_filled(knob, 4.0, knob_fill);
        for dx in [-2.5, 2.5] {
            let x = knob.center().x + dx;
            p.line_segment(
                [Pos2::new(x, knob.top() + 5.0), Pos2::new(x, knob.bottom() - 5.0)],
                Stroke::new(1.2, Color32::from_rgb(0x14, 0x12, 0x22)),
            );
        }

        if let Some(pos) = strip_resp.hover_pos() {
            let icon = match grab_at(pos) {
                StripDrag::In | StripDrag::Out if pos.x > xa - EDGE_GRAB && pos.x < xb + EDGE_GRAB => {
                    CursorIcon::ResizeHorizontal
                }
                StripDrag::Move(_) => CursorIcon::Grab,
                StripDrag::Seek => CursorIcon::ResizeHorizontal,
                _ => CursorIcon::PointingHand,
            };
            ctx.set_cursor_icon(icon);
        }
        if strip_resp.drag_started()
            && let Some(pos) = strip_resp.interact_pointer_pos()
        {
            let mode = grab_at(pos);
            ctx.data_mut(|d| d.insert_temp(drag_id, mode));
            if mode != StripDrag::Seek {
                ed.set_playing(false); // show the edge frame while trimming
            }
        }
        // A plain click = the same as the start of a drag there (no Move: just seek).
        let click = strip_resp.clicked().then(|| strip_resp.interact_pointer_pos()).flatten();
        let drag_mode = if strip_resp.dragged() { ctx.data(|d| d.get_temp::<StripDrag>(drag_id)) } else { None };
        let action = match (click, strip_resp.interact_pointer_pos()) {
            (Some(pos), _) => Some((pos, match grab_at(pos) {
                StripDrag::Move(_) => StripDrag::Seek,
                m => m,
            })),
            (None, Some(pos)) => drag_mode.map(|m| (pos, m)),
            _ => None,
        };
        if let Some((pos, mode)) = action {
            let t = t_of(pos.x, strip);
            match mode {
                StripDrag::In => {
                    ed.set_playing(false);
                    ed.set_range(t.min(b - crate::crop::MIN_LEN), b);
                    ed.seek(ed.range.0);
                }
                StripDrag::Out => {
                    ed.set_playing(false);
                    ed.set_range(a, t.max(a + crate::crop::MIN_LEN));
                    ed.seek(ed.range.1);
                }
                StripDrag::Move(off) => {
                    let len = b - a;
                    let start = (t - off).clamp(0.0, dur - len);
                    ed.set_range(start, start + len);
                    ed.seek(start);
                }
                StripDrag::Seek => ed.seek(t),
            }
        }

        // Space = play/pause.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            ed.toggle_play();
        }
    });
    // Esc closes; a click outside doesn't (it would throw away the trim).
    if resp.is_top_modal && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        actions.crop_close = true;
    }
}

// ---------------------------------------------------------------------------
// Note editor
// ---------------------------------------------------------------------------

/// A note's text, never wrapped, with its links as the finished note shows them.
pub(crate) fn note_job(text: &str, font: egui::FontId, color: Color32, link: Color32, ppp: f32) -> egui::text::LayoutJob {
    let line = Stroke::new(notes::link_line(font.size * ppp) / ppp, link);
    let plain = egui::TextFormat::simple(font.clone(), color);
    let linked = egui::TextFormat { underline: line, ..egui::TextFormat::simple(font, link) };
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut at = 0;
    for r in notes::links(text) {
        job.append(&text[at..r.start], 0.0, plain.clone());
        job.append(&text[r.clone()], 0.0, linked.clone());
        at = r.end;
    }
    if at < text.len() || text.is_empty() {
        job.append(&text[at..], 0.0, plain);
    }
    job
}

/// The text as the finished note has it: egui makes every line a whole number of pixels high,
/// which adds up over many lines; here each one is just moved to the nearest pixel.
pub fn note_galley(ctx: &egui::Context, text: &str, font: egui::FontId, color: Color32, link: Color32) -> std::sync::Arc<egui::Galley> {
    let ppp = ctx.pixels_per_point();
    let line_h = notes::line_height(font.size * ppp);
    let mut galley = ctx.fonts_mut(|f| f.layout_job(note_job(text, font, color, link, ppp)));
    if galley.rows.len() > 1 {
        let g = std::sync::Arc::make_mut(&mut galley);
        for (i, row) in g.rows.iter_mut().enumerate() {
            row.pos.y = (i as f32 * line_h).round() / ppp;
        }
        g.rect.max.y = g.rows.last().map_or(0.0, |r| r.rect().max.y);
    }
    galley
}

/// In-place text editor drawn exactly where the note sits, with the same font/size and
/// backdrop, so the note doesn't jump when you finish typing. Its frame is the
/// selection box while editing, and it grows with the text (never wraps).
fn draw_note_editor(app: &mut App, ctx: &egui::Context, ppp: f64, actions: &mut UiActions) {
    let zoom = app.camera.zoom;
    let Some(tl) = app.editing.as_ref().map(|ed| pt(app.camera.world_to_screen(ed.pos), ppp)) else { return };
    let Some(ed) = app.editing.as_mut() else { return };
    let font_pt = ((ed.size as f64 * ed.scale * zoom / ppp) as f32).max(4.0);
    // (On whole pixels, like the finished note.)
    let px = |v: f32| (v * ppp as f32).round() / ppp as f32;
    let tl = Pos2::new(px(tl.x), px(tl.y));
    let pad = px(font_pt * notes::PAD_EM);
    let look = notes::look(ed.color);
    let [r, g, b, a] = look.ink;
    let color = Color32::from_rgba_unmultiplied(r, g, b, a);
    let rgb = |[r, g, b]: [u8; 3]| Color32::from_rgb(r, g, b);
    let link = rgb(look.link);
    let back = look.fill.map_or(Color32::from_black_alpha(notes::BACKDROP_ALPHA), rgb);
    let colors = app.note_colors;
    let font_id = theme::note_font(font_pt);

    // The box is the finished note's.
    let shown = if ed.text.is_empty() { "Type a note…".to_string() } else { ed.text.clone() };
    let natural = notes::Note { text: shown, size: ed.size, color: ed.color }.natural_size() * (font_pt / ed.size) as f64;
    let rect = Rect::from_min_size(tl, Vec2::new(natural.x as f32, natural.y as f32));
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| note_galley(ui.ctx(), buf.as_str(), font_id.clone(), color, link);

    let area = egui::Area::new(egui::Id::unique("note-editor")).fixed_pos(tl).constrain(false).order(egui::Order::Foreground);
    area.show(ctx, |ui| {
        ui.painter().rect_filled(rect, 0.0, back);
        if look.fill.is_some() {
            // On a coloured note the lilac selection can't be read: a darker or lighter shade
            // of the note, the letters stay as they are.
            let v = ui.visuals_mut();
            v.text_cursor.stroke.color = color;
            v.selection.bg_fill = if look.ink[0] > 128 { Color32::from_white_alpha(80) } else { Color32::from_black_alpha(50) };
            v.selection.stroke.color = color;
        }
        ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
        // (The text goes on to the right edge: room for the text cursor.)
        let text = Rect::from_min_max(rect.min + Vec2::splat(pad), rect.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut ed.text)
                    .font(font_id.clone())
                    .text_color(color)
                    .frame(egui::Frame::NONE)
                    .desired_width(text.width())
                    .desired_rows(1)
                    .layouter(&mut layouter)
                    .hint_text(egui::RichText::new("Type a note…").color(color.gamma_multiply(0.45))),
            );
            if ed.focus_frames > 0 {
                resp.request_focus();
                ed.focus_frames -= 1;
                ctx.request_repaint(); // run the guard frames even if nothing else changes
            } else if resp.lost_focus() && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| colors.contains(p)) {
                ed.focus_frames = 3; // a colour was clicked: go on typing
                ctx.request_repaint();
            } else if resp.lost_focus() {
                actions.commit_note = true;
            }
        });
    });

    // Selection handles on the editor frame.
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("note-editor-handles")));
    for c in [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()] {
        let hr = Rect::from_center_size(c, Vec2::splat(HANDLE_SIZE as f32));
        painter.rect_filled(hr, 1.0, Color32::WHITE);
        painter.rect_stroke(hr, 1.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    }
}

// ---------------------------------------------------------------------------
// Online
// ---------------------------------------------------------------------------

/// Text on someone's colour: dark, or white on a dark one.
pub(crate) fn ink_on(c: Color32) -> Color32 {
    let light = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if light > 110.0 { Color32::from_rgb(0x14, 0x12, 0x22) } else { Color32::WHITE }
}

/// Who we're following (or just were): name, colour, and how visible that is (it fades).
pub(crate) fn follow_look(app: &App, ctx: &egui::Context) -> Option<(String, Color32, f32)> {
    let id = egui::Id::unique("follow-look");
    let now = app.follow.as_ref().map(|f| (f.name.clone(), f.color));
    let shown = ctx.animate_bool_with_time(id.with("fade"), now.is_some(), 0.18);
    if let Some(look) = now {
        ctx.data_mut(|d| d.insert_temp(id, look));
    }
    if shown <= 0.0 {
        return None;
    }
    let (name, color) = ctx.data(|d| d.get_temp::<(String, Color32)>(id))?;
    Some((name, color, shown))
}

/// A frame around the window in the colour of the one we're following.
fn draw_follow_frame(app: &App, ctx: &egui::Context) {
    let Some((_, color, shown)) = follow_look(app, ctx) else { return };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("follow-frame")));
    // Windows 11 rounds the bottom corners of a window that isn't maximized.
    let round = if cfg!(windows) && !app.window.is_maximized() && app.window.fullscreen().is_none() { 8 } else { 0 };
    let radius = egui::CornerRadius { nw: 0, ne: 0, sw: round, se: round };
    painter.rect_stroke(ctx.content_rect(), radius, Stroke::new(3.0, color.gamma_multiply(shown)), StrokeKind::Inside);
}

/// How much of a timeout shows (it fades in and out); keeps the frames coming meanwhile.
pub(crate) fn timeout_shown(app: &App, ctx: &egui::Context) -> f32 {
    let on = app.timed_out().is_some();
    let shown = ctx.animate_bool_with_time(egui::Id::unique("timeout-look"), on, 0.25);
    if shown > 0.0 {
        ctx.request_repaint();
    }
    shown
}

/// In timeout (`app/timeout.rs`): a red frame around the window and "TIMEOUT" with the
/// seconds left in the middle (the strip at the bottom breathes red, `hud::draw_glow`).
fn draw_timeout(app: &App, ctx: &egui::Context) {
    let shown = timeout_shown(app, ctx);
    if shown <= 0.0 {
        return;
    }
    let id = egui::Id::unique("timeout-left");
    if let Some(left) = app.timed_out() {
        ctx.data_mut(|d| d.insert_temp(id, left));
    }
    let left: f32 = ctx.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("timeout")));
    let screen = ctx.content_rect();
    let round = if cfg!(windows) && !app.window.is_maximized() && app.window.fullscreen().is_none() { 8 } else { 0 };
    let radius = egui::CornerRadius { nw: 0, ne: 0, sw: round, se: round };
    painter.rect_stroke(screen, radius, Stroke::new(4.0, theme::TIMEOUT_RED.gamma_multiply(shown)), StrokeKind::Inside);

    let size = (screen.width() * 0.14).clamp(64.0, 180.0);
    let center = screen.center() - Vec2::new(0.0, size * 0.25);
    let shadow = Color32::from_black_alpha((140.0 * shown) as u8);
    for (text, font, at) in [
        ("TIMEOUT".to_string(), theme::rubik(size), center),
        (format!("0:{:02}", left.ceil() as u32), theme::rubik(size * 0.3), center + Vec2::new(0.0, size * 0.72)),
    ] {
        painter.text(at + Vec2::new(0.0, 3.0), Align2::CENTER_CENTER, &text, font.clone(), shadow);
        painter.text(at, Align2::CENTER_CENTER, &text, font, theme::TIMEOUT_RED.gamma_multiply(shown));
    }
}

/// Teammates' cursors on the board, with their names or their pets (the name then shows when
/// you point at them), and my own pet.
fn draw_cursors(app: &App, ctx: &egui::Context) {
    let ppp = ctx.pixels_per_point() as f64;
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("peer-cursors")));
    let screen = ctx.content_rect();
    let now = crate::pets::now();
    let pointer = ctx.pointer_hover_pos();
    for p in app.online_here().map(|on| on.peers.values()).into_iter().flatten() {
        if p.cursor.is_none() {
            continue;
        }
        let at = pt(app.camera.world_to_screen(p.shown), ppp);
        if !screen.expand(80.0).contains(at) {
            continue;
        }
        let skin = crate::prefs::skin(p.skin.as_deref());
        match crate::pets::kind(p.pet.as_deref()) {
            Some(kind) => {
                crate::pets::paint(&painter, at, kind, &p.buddy, p.color, now);
                crate::prefs::paint_pointer(&painter, at, p.color, skin);
                let near = Rect::from_min_size(at - Vec2::splat(6.0), Vec2::splat(12.0)).union(p.buddy.rect(at));
                if pointer.is_some_and(|m| near.contains(m)) {
                    crate::prefs::paint_name(&painter, at, &p.name, p.color, skin);
                }
            }
            None => crate::prefs::paint_cursor(&painter, at, &p.name, p.color, skin),
        }
    }
    if let (Some(kind), Some(_)) = (crate::pets::kind(app.profile.pet.as_deref()), app.my_pet_at) {
        let [r, g, b] = app.profile.color.unwrap_or(crate::prefs::MY_DEFAULT_COLOR);
        crate::pets::paint(&painter, pt(app.cursor, ppp), kind, &app.my_pet, Color32::from_rgb(r, g, b), now);
    }
}

/// A small text button inside the online bar. `accent` = lilac (the main action).
pub(crate) fn bar_button(ui: &mut egui::Ui, label: &str, accent: bool) -> egui::Response {
    let ctx = ui.ctx().clone();
    let dark = Color32::from_rgb(0x14, 0x12, 0x22);
    let g = galley(&ctx, label, theme::rubik(14.0), if accent { dark } else { theme::WHITE });
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 22.0, 28.0), egui::Sense::click());
    let t = hover_t(&ctx, &resp);
    let p = ui.painter();
    if accent {
        p.rect_filled(rect, 8.0, theme::lerp_color(theme::LILAC, Color32::WHITE, t));
    } else {
        p.rect_filled(rect, 8.0, theme::BUTTON_FILL.gamma_multiply(0.6 + 0.8 * t));
    }
    p.galley(rect.center() - g.size() * 0.5, g, if accent { dark } else { theme::WHITE });
    resp
}

/// Like `bar_button`, for deleting: turns red under the mouse (half see-through red, red text).
pub(crate) fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    const RED: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
    let ctx = ui.ctx().clone();
    let size = galley(&ctx, label, theme::rubik(14.0), theme::WHITE).size();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(size.x + 22.0, 28.0), egui::Sense::click());
    let t = hover_t(&ctx, &resp);
    let color = theme::lerp_color(theme::WHITE, RED, t);
    let p = ui.painter();
    p.rect_filled(rect, 8.0, theme::BUTTON_FILL.gamma_multiply(0.6 * (1.0 - t)));
    p.rect_filled(rect, 8.0, Color32::from_rgba_unmultiplied(0xc8, 0x1e, 0x2d, (127.0 * t) as u8));
    p.galley(rect.center() - size * 0.5, galley(&ctx, label, theme::rubik(14.0), color), color);
    resp
}

/// A trash can instead of "Delete"; red under the mouse like `danger_button`.
pub(crate) fn trash_button(ui: &mut egui::Ui) -> egui::Response {
    const RED: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
    let t = hover_t(ui.ctx(), &resp);
    let p = ui.painter();
    p.rect_filled(rect, 8.0, theme::BUTTON_FILL.gamma_multiply(0.6 * (1.0 - t)));
    p.rect_filled(rect, 8.0, Color32::from_rgba_unmultiplied(0xc8, 0x1e, 0x2d, (127.0 * t) as u8));
    let stroke = Stroke::new(1.3, theme::lerp_color(theme::WHITE, RED, t));
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x, y);
    // The lid opens a little.
    let lid = -1.2 * t;
    p.line_segment([at(-6.0, -4.0 + lid), at(6.0, -4.0 + lid)], stroke);
    p.add(egui::Shape::line(vec![at(-2.4, -4.0 + lid), at(-2.4, -6.3 + lid), at(2.4, -6.3 + lid), at(2.4, -4.0 + lid)], stroke));
    p.add(egui::Shape::line(vec![at(-4.7, -4.0), at(-4.0, 6.3), at(4.0, 6.3), at(4.7, -4.0)], stroke));
    for x in [-1.5, 1.5] {
        p.line_segment([at(x, -1.2), at(x, 3.6)], stroke);
    }
    resp
}

pub(crate) fn size_text(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mb if mb >= 1000.0 => format!("{:.1} GB", mb / 1000.0),
        mb if mb >= 1.0 => format!("{mb:.0} MB"),
        mb if mb > 0.0 => format!("{:.0} KB", (mb * 1000.0).max(1.0)),
        _ => "empty".to_string(),
    }
}

/// An .elmb that was shared was opened: the live board is the current version.
fn draw_live_prompt(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some(p) = &app.live_prompt else { return };
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    let name = p.name.clone();
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("live-version")).backdrop_color(Color32::from_black_alpha(150)).frame(frame);
    let resp = modal.show(ctx, |ui| {
        ui.set_width(420.0);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.label(egui::RichText::new(format!("\"{name}\" is online")).font(theme::rubik(18.0)).color(theme::WHITE));
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new("This file is how the board was when you shared it. Changes made since then are only in the live version.")
                .font(theme::rubik(14.0))
                .color(theme::GREY),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if bar_button(ui, "Open live version", true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                actions.open_live_version = true;
            }
            if bar_button(ui, "Keep this file", false).clicked() {
                close = true;
            }
        });
    });
    if (close || resp.should_close()) && !actions.open_live_version {
        app.live_prompt = None;
    }
}

/// A new version is out: one button updates and reopens the app (Save questions first).
fn draw_update_popup(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    use crate::update::State;
    if !app.updater.popup {
        return;
    }
    app.file_menu_open = false;
    let version = match &app.updater.state {
        State::Available { version, .. } => Some(version.clone()),
        State::Downloading { .. } | State::Installed => None,
        State::Idle => {
            app.updater.popup = false; // failed and nothing to offer
            return;
        }
    };
    let progress = app.updater.progress();
    let installed = matches!(app.updater.state, State::Installed);
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    let mut later = false;
    let modal = egui::Modal::new(egui::Id::unique("update-popup")).backdrop_color(Color32::from_black_alpha(150)).frame(frame);
    modal.show(ctx, |ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        let title = match &version {
            Some(v) => format!("Update to V{v}"),
            None if installed => "Restarting…".to_string(),
            None => "Updating…".to_string(),
        };
        ui.label(egui::RichText::new(title).font(theme::rubik(18.0)).color(theme::WHITE));
        ui.add_space(2.0);
        if version.is_some() {
            ui.label(
                egui::RichText::new("A new version of ELMNTL Board Online is ready. It updates in a few seconds and reopens with your boards (you'll be asked to save unsaved ones first).")
                    .font(theme::rubik(14.0))
                    .color(theme::GREY),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if bar_button(ui, "Update now", true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    actions.update = true;
                }
                if bar_button(ui, "Later", false).on_hover_text("Asks again in an hour (or click the pill bottom right)").clicked() {
                    later = true;
                }
            });
        } else {
            ctx.request_repaint_after(Duration::from_millis(100));
            let p = if installed { 1.0 } else { progress.unwrap_or(0.0) };
            let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 3.0, theme::DARK_GREY);
            ui.painter().rect_filled(egui::Rect::from_min_size(r.min, Vec2::new(r.width() * p, r.height())), 3.0, theme::LILAC);
            let text = if installed { "Reopening the app…".to_string() } else { format!("Downloading {:.0}%", p * 100.0) };
            ui.label(egui::RichText::new(text).font(theme::rubik(13.0)).color(theme::GREY));
        }
    });
    if later {
        app.updater.later();
    }
}

/// Frames of an image sequence were dropped: one clip (at which frame rate), or the pictures?
fn draw_sequence_prompt(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    const SHOWN: usize = 5;
    let Some(p) = app.seq_prompts.first() else { return };
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    let text = |t: String, size: f32, c: Color32| egui::RichText::new(t).font(theme::rubik(size)).color(c);
    let (n, single) = (p.seqs.len(), p.seqs.iter().all(|s| s.single()));
    let one = n == 1 && p.seqs[0].length() > 1;
    let mut fps = app.prefs.seq_fps;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("image-sequence")).backdrop_color(Color32::from_black_alpha(150)).frame(frame);
    let resp = modal.show(ctx, |ui| {
        ui.set_width(420.0);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        let title = if n == 1 { "Image sequence".to_string() } else { format!("{n} image sequences") };
        ui.label(text(title, 18.0, theme::WHITE));
        ui.add_space(2.0);
        for s in p.seqs.iter().take(SHOWN) {
            ui.label(text(s.label(), 14.0, theme::WHITE));
            let secs = s.length() as f32 / fps.max(1) as f32;
            let mut about = format!("{} frames, {secs:.1} s", s.length());
            match s.missing() {
                0 => {}
                1 => about.push_str(". 1 is missing: the frame before it stays on"),
                m => about.push_str(&format!(". {m} are missing: the frame before stays on")),
            }
            ui.label(text(about, 13.0, theme::GREY));
        }
        if n > SHOWN {
            ui.label(text(format!("and {} more", n - SHOWN), 13.0, theme::GREY));
        }
        ui.add_space(6.0);
        ui.label(text("Frames per second".into(), 13.0, theme::GREY));
        ui.horizontal(|ui| {
            for r in crate::sequence::RATES {
                if bar_button(ui, &r.to_string(), r == fps).clicked() {
                    fps = r;
                }
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let yes = if one { "Add as one clip" } else { "Add as clips" };
            if bar_button(ui, yes, true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                actions.sequences = Some(true);
            }
            let no = if p.dropped_one() { "Just this image" } else { "Separate images" };
            if single && bar_button(ui, no, false).clicked() {
                actions.sequences = Some(false);
            }
            if bar_button(ui, "Cancel", false).clicked() {
                close = true;
            }
        });
    });
    let close = close || resp.should_close();
    app.prefs.seq_fps = fps;
    if close && actions.sequences.is_none() {
        app.seq_prompts.remove(0);
    }
}

/// Right after joining a board: save a copy on this PC now, or later (File > Save a copy).
fn draw_save_prompt(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some(board) = app.save_prompt.clone() else { return };
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("save-joined")).backdrop_color(Color32::from_black_alpha(150)).frame(frame);
    let resp = modal.show(ctx, |ui| {
        ui.set_width(420.0);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.label(egui::RichText::new(format!("Opened \"{board}\"")).font(theme::rubik(18.0)).color(theme::WHITE));
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new("Save it as a board file on this PC now? You can also do it later with File > Save a copy. Live changes keep coming in either way.")
                .font(theme::rubik(14.0))
                .color(theme::GREY),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if bar_button(ui, "Save now", true).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                actions.save_local_copy = true;
                close = true;
            }
            if bar_button(ui, "Later", false).clicked() {
                close = true;
            }
        });
    });
    if close || resp.should_close() {
        app.save_prompt = None;
    }
}

/// File > Join studio: paste the studio link, or open an offline copy saved on this PC.
fn draw_join(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some(d) = app.join.as_mut() else { return };
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("join-online")).backdrop_color(Color32::from_black_alpha(150)).frame(frame);
    let resp = modal.show(ctx, |ui| {
        ui.set_width(460.0);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        // An invite to one board (from a link in the browser, or pasted).
        let board = crate::online::proto::parse_invite(&d.link).is_some();
        let (title, what) = if board {
            ("Add a shared board", "Someone invited you to one of their boards. Only that board is added, not their studio.")
        } else {
            ("Join a studio", "Studio link (from the host, you need it once)")
        };
        ui.label(egui::RichText::new(title).font(theme::rubik(18.0)).color(theme::WHITE));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(what).font(theme::rubik(13.0)).color(theme::GREY));
        let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .font(theme::rubik(15.0))
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(10, 8)),
            )
        };
        let invite = field(ui, &mut d.link, "Paste the link");
        if d.link.is_empty() && !invite.has_focus() && ctx.memory(|m| m.focused().is_none()) {
            invite.request_focus();
        }
        ui.label(egui::RichText::new("Your name (others see it on your cursor)").font(theme::rubik(13.0)).color(theme::GREY));
        let name = field(ui, &mut d.name, "Name");
        let enter = (invite.lost_focus() || name.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(e) = &d.error {
            ui.label(egui::RichText::new(e.as_str()).font(theme::rubik(13.0)).color(Color32::from_rgb(0xff, 0x80, 0x60)));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if bar_button(ui, if board { "Add board" } else { "Join" }, true).clicked() || enter {
                actions.join = Some((d.link.clone(), d.name.clone()));
            }
            if bar_button(ui, "Cancel", false).clicked() {
                close = true;
            }
        });
        if !d.copies.is_empty() {
            ui.add_space(10.0);
            let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 0.0, theme::DARK_GREY);
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Your offline copies on this PC")
                    .font(theme::rubik(13.0))
                    .color(theme::GREY),
            );
            for sync_copy in &d.copies {
                let (board, path, changes) = (&sync_copy.board, &sync_copy.path, sync_copy.changes);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(board.as_str()).font(theme::rubik(15.0)).color(theme::WHITE));
                    if changes > 0 {
                        ui.label(egui::RichText::new(format!("{changes} not pushed")).font(theme::rubik(13.0)).color(theme::LILAC));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if bar_button(ui, "Open", false).on_hover_text(path.display().to_string()).clicked() {
                            actions.open_team_copy = Some(path.clone());
                        }
                    });
                });
            }
        }
    });
    if close || resp.should_close() {
        app.join = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_badge_colour_goes_warmer_past_real_size() {
        assert_eq!(size_color(40.0), size_color(100.0)); // white up to real size
        assert_eq!(size_color(150.0), Color32::from_rgb(0xff, 0xdc, 0x5a)); // yellowish
        assert_eq!(size_color(200.0), Color32::from_rgb(0xff, 0x9a, 0x3c)); // orange
        assert_eq!(size_color(900.0), Color32::from_rgb(0xff, 0x4a, 0x3c)); // red
    }
}
