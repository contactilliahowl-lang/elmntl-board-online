//! egui HUD (toolbar, stats, status, help) and canvas overlays (selection, badges, drop target).

use std::time::{Duration, Instant};

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use glam::DVec2;

use crate::app::{App, TabInfo};
use crate::board::{Item, MediaId};
use crate::notes;
use crate::theme;
use crate::ffmpeg;
use crate::draw::Pen;
use crate::tools::{Drag, HANDLE_SIZE};
use crate::video::Tier;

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
    pub new_board: bool,
    pub open: bool,
    pub save: bool,
    pub save_as: bool,
    pub fit: bool,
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
    /// this PC's server / open a team copy / go offline / push offline changes / save as
    /// .elmb / copy the studio link.
    pub share_online: bool,
    pub join_dialog: bool,
    /// Get the ELMNTL Grab extension.
    pub get_extension: bool,
    pub join: Option<(String, String)>,
    pub open_live: Option<String>,
    pub open_live_version: bool,
    pub forget_studio: Option<usize>,
    pub start_server: bool,
    pub open_team_copy: Option<std::path::PathBuf>,
    pub leave_online: bool,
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
        self.new_board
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
            || self.start_server
            || self.join_dialog
            || self.get_extension
            || self.join.is_some()
            || self.open_team_copy.is_some()
            || self.leave_online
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

fn cmd_label() -> &'static str {
    if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" }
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
    draw_bottom(app, &ctx, &mut actions); // its darkening strip goes under the overlays
    draw_frames(app, &ctx, ppp);
    crate::comments::draw(app, &ctx, ppp);
    draw_selection_overlay(app, &ctx, ppp);
    draw_guides(app, &ctx, ppp);
    draw_video_badges(app, &ctx, ppp, visible);

    draw_file_panel(app, &ctx, &mut actions);
    draw_activity(app, &ctx, &mut actions);
    draw_tools(app, &ctx);
    draw_pen_colors(app, &ctx);
    draw_pen_cursor(app, &ctx, ppp);
    draw_online_bar(app, &ctx, &mut actions); // (tabs get the room it leaves)
    draw_tabs(app, &ctx, &mut actions);
    draw_notification(app, &ctx);
    if app.crop.is_none() {
        draw_playback_bar(app, &ctx, ppp, &mut actions);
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

    if app.show_help {
        let mut open = true;
        egui::Window::new("Shortcuts")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::RIGHT_TOP, [-15.0, 100.0])
            .show(&ctx, |ui| help_grid(ui, cmd));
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

fn backdrop(app: &App, heavy: bool) -> Backdrop {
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
                    shapes.push(egui::Shape::mesh(theme::rounded_mesh(rect, radius, |y| {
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

/// Top left: the File button (on its own while closed). Open, a glass panel grows around
/// it into the menu:
/// New / Open / Save / Save a copy, a line, then recent boards (name left, folder right).
fn draw_file_panel(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    const ROW_H: f32 = 29.0;
    const GAP: f32 = 19.0;
    let open = app.file_menu_open;
    let cmd = cmd_label();
    let items: [(&str, String); 4] = [
        ("New project", format!("{cmd}+N")),
        ("Open file", format!("{cmd}+O")),
        ("Save file", format!("{cmd}+S")),
        ("Save a copy", format!("{cmd}+Shift+S")),
    ];
    // The menu fades in/out; the File button itself never changes (the closed button is
    // always drawn, and the open panel draws the very same button over it).
    let shown = ctx.animate_bool_with_time(egui::Id::unique("file-panel-fade"), open, 0.18);
    let recent: Vec<(String, String, std::path::PathBuf, bool)> = if shown > 0.0 {
        app.recent
            .iter()
            .map(|p| {
                let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let folder = p.parent().map(|f| short_folder(&f.display().to_string())).unwrap_or_default();
                (name, folder, p.clone(), p.is_file())
            })
            .collect()
    } else {
        Vec::new()
    };

    // Width: at least the design's 333 px, wider for long names.
    let font = theme::rubik(14.0);
    let mut width: f32 = 333.0;
    for (name, folder, _, _) in &recent {
        let w = galley(ctx, name.as_str(), font.clone(), theme::WHITE).size().x
            + GAP
            + galley(ctx, folder.as_str(), font.clone(), theme::GREY).size().x;
        width = width.max(w);
    }
    width = width.min(ctx.content_rect().width() - 70.0);

    let tex = backdrop(app, true);
    // The button at (29, 30). The open panel starts 15 px further out, so its copy of
    // the button sits exactly on top of this one.
    egui::Area::new(egui::Id::unique("file-button")).fixed_pos(Pos2::new(29.0, 30.0)).show(ctx, |ui| {
        let mut resp = glass_button(ui, &tex, "File", 75.0);
        if !open {
            resp = resp.on_hover_text("New, open, save, recent boards");
        }
        if resp.clicked() {
            app.file_menu_open = !open;
        }
        app.file_button_rect = resp.rect;
    });
    app.file_panel_right = app.file_button_rect.right();
    if shown <= 0.0 {
        return;
    }
    let area = egui::Area::new(egui::Id::unique("file-panel"))
        .fixed_pos(Pos2::new(14.0, 15.0))
        .order(egui::Order::Foreground)
        .interactable(open) // fading out: just a picture
        .show(ctx, |ui| {
            ui.multiply_opacity(shown);
            ui.set_max_width(width + 30.0);
            let bg = ui.painter().add(egui::Shape::Noop);
            let margin = egui::Margin { left: 15, right: 15, top: 15, bottom: 6 };
            let frame = egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                if glass_button(ui, &tex, "File", 75.0).clicked() {
                    app.file_menu_open = false;
                }
                ui.add_space(9.5);
                let row = |ui: &mut egui::Ui, left: &str, right: &str, dim: bool| -> egui::Response {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), egui::Sense::click());
                    let hot = hover_t(ui.ctx(), &resp);
                    let p = ui.painter();
                    if hot > 0.0 {
                        p.rect_filled(rect.expand2(Vec2::new(8.0, -1.0)), 6.0, theme::BUTTON_FILL.gamma_multiply(hot));
                    }
                    let rest = if dim { theme::GREY } else { theme::WHITE };
                    let main = theme::lerp_color(rest, Color32::WHITE, hot);
                    let g = galley(ui.ctx(), left, font.clone(), main);
                    let lw = g.size().x;
                    p.galley(Pos2::new(rect.left(), rect.center().y - g.size().y * 0.5), g, main);
                    if !right.is_empty() {
                        let g2 = galley(ui.ctx(), right, font.clone(), theme::GREY);
                        // Folder right-aligned; never closer than GAP to the name.
                        let x = (rect.right() - g2.size().x).max(rect.left() + lw + GAP);
                        p.galley(Pos2::new(x, rect.center().y - g2.size().y * 0.5), g2, theme::GREY);
                    }
                    resp
                };
                for (i, (label, keys)) in items.iter().enumerate() {
                    if row(ui, label, "", false).on_hover_text(keys.as_str()).clicked() {
                        match i {
                            0 => actions.new_board = true,
                            1 => actions.open = true,
                            2 => actions.save = true,
                            _ => actions.save_as = true,
                        }
                        app.file_menu_open = false;
                    }
                }
                // Online: share this board, the studios' boards, join.
                if app.online_here().is_none()
                    && row(ui, "Share online", "", false)
                        .on_hover_text("Teammates with your studio link can open this board and work on it live")
                        .clicked()
                {
                    actions.share_online = true;
                    app.file_menu_open = false;
                }
                if row(ui, "Join studio", "", false)
                    .on_hover_text("Paste a studio link once: its boards show up in this menu")
                    .clicked()
                {
                    actions.join_dialog = true;
                    app.file_menu_open = false;
                }
                if !crate::grab::installed()
                    && row(ui, "Download Chrome extension", "", false)
                        .on_hover_text("Optional: buttons to save media while you browse, and to send Behance media to the board.\nPasting post links onto a board works without it")
                        .clicked()
                {
                    actions.get_extension = true;
                    app.file_menu_open = false;
                }
                if row(ui, "Preferences", "", false).on_hover_text("Splash screen, smooth movement, your name, color and cursor").clicked() {
                    actions.prefs = true;
                    app.file_menu_open = false;
                }
                if row(ui, app.updater.ask_label(), concat!("V", env!("CARGO_PKG_VERSION")), false).clicked() {
                    actions.check_updates = true; // (the menu stays: the answer shows right here)
                }
                let line = |ui: &mut egui::Ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 19.0), egui::Sense::hover());
                    ui.painter().rect_filled(
                        Rect::from_min_size(Pos2::new(r.left(), r.top() + 9.0), Vec2::new(width, 1.0)),
                        0.0,
                        theme::DARK_GREY,
                    );
                };
                let mut close = false;
                for (i, st) in app.studios.iter().enumerate() {
                    line(ui);
                    let title = if st.local { "Studio boards (this PC)" } else { "Studio boards" };
                    let state = match &st.link {
                        crate::app::Link::Live => "",
                        _ if st.refused => "not connected",
                        _ if st.local => "server is off",
                        _ => "connecting…",
                    };
                    let resp = row(ui, title, state, true);
                    match &st.link {
                        _ if st.local => {
                            let tip = if st.live() { "Click to open the board server's window" } else { "Click to start the board server" };
                            if resp.on_hover_text(tip).clicked() {
                                actions.start_server = true;
                                close = true;
                            }
                        }
                        link => {
                            let why = match link {
                                crate::app::Link::Offline(r) => format!("{r}\n"),
                                _ => String::new(),
                            };
                            resp.on_hover_text(format!("{why}Right-click: remove this studio from the menu")).context_menu(|ui| {
                                if ui.button("Remove studio").clicked() {
                                    actions.forget_studio = Some(i);
                                    ui.close();
                                }
                            });
                        }
                    }
                    if st.live() && st.boards.is_empty() {
                        row(ui, "No shared boards yet", "", true);
                    }
                    for b in &st.boards {
                        let people = match b.people.len() {
                            0 => String::new(),
                            1..=2 => b.people.join(", "),
                            n => format!("{}, {} +{}", b.people[0], b.people[1], n - 2),
                        };
                        let tip = match b.people.len() {
                            0 => format!("{} files", b.files),
                            _ => format!("{} files. Here now: {}", b.files, b.people.join(", ")),
                        };
                        if row(ui, &b.name, &people, false).on_hover_text(tip).clicked() {
                            actions.open_live = Some(b.id.clone());
                            close = true;
                        }
                    }
                }
                if close {
                    app.file_menu_open = false;
                }
                // Divider.
                let (r, _) = ui.allocate_exact_size(Vec2::new(width, 19.0), egui::Sense::hover());
                ui.painter().rect_filled(
                    Rect::from_min_size(Pos2::new(r.left(), r.top() + 9.0), Vec2::new(width, 1.0)),
                    0.0,
                    theme::DARK_GREY,
                );
                if recent.is_empty() {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(width, ROW_H), egui::Sense::hover());
                    ui.painter().text(r.left_center(), Align2::LEFT_CENTER, "No recent boards yet", font.clone(), theme::GREY);
                }
                for (name, folder, path, exists) in &recent {
                    let tip = if *exists { format!("{}\nRight-click: show in its folder", path.display()) } else { format!("{} - not found", path.display()) };
                    let resp = row(ui, name, folder, !exists).on_hover_text(tip);
                    if resp.clicked() {
                        actions.open_recent = Some(path.clone());
                        app.file_menu_open = false;
                    } else if resp.secondary_clicked() && *exists {
                        crate::install::show_in_folder(path);
                        app.file_menu_open = false;
                    }
                }
                if !recent.is_empty() && row(ui, "Clear recents", "", true).on_hover_text("Only the list: no board is deleted").clicked() {
                    actions.clear_recent = true;
                }
            });
            ui.painter().set(bg, glass(ctx, &tex, frame.response.rect, 10.0, theme::FILE_PANEL));
        });

    if !open {
        return;
    }
    // Close on Esc or a click anywhere outside the panel.
    let menu_rect = area.response.rect;
    let (pressed, pos, esc) =
        ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos(), i.key_pressed(egui::Key::Escape)));
    let outside = pos.is_some_and(|p| !menu_rect.contains(p));
    if esc || (pressed && outside) {
        app.file_menu_open = false;
    }
    // Tabs make room for the closed button only (the open menu floats over them).
    app.file_panel_right = app.file_button_rect.right();
}

/// Bottom left: Pause all / Play all (when the board has clips), then the align buttons
/// (while 2 or more things are selected, `align.rs`).
fn draw_activity(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let s = app.video_stats;
    app.top_right_width = 0.0; // nothing left of the tabs any more
    let can_align = app.editing.is_none() && app.align_units().len() >= 2;
    let align_shown = ctx.animate_bool_with_time(egui::Id::unique("align-shown"), can_align, HOVER_SECS);
    if s.videos == 0 && align_shown == 0.0 {
        return;
    }
    // Bottom left, centred on the bottom row with the zoom pill and the logo.
    let tex = backdrop(app, true);
    egui::Area::new(egui::Id::unique("activity")).anchor(Align2::LEFT_BOTTOM, [29.0, -(BOTTOM_ROW - theme::BTN_H * 0.5)]).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(theme::BTN_H);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if s.videos > 0 {
                let playing: usize = s.playing.iter().sum();
                let mut detail = format!("{playing} of {} clips playing", s.videos);
                for t in [Tier::P180, Tier::P360, Tier::Full, Tier::Max] {
                    let n = s.playing[t as usize];
                    if n > 0 {
                        detail.push_str(&format!("\n{}: {n}", t.label()));
                    }
                }
                let any_playing = app.any_video_playing();
                let label = if any_playing { "Pause all" } else { "Play all" };
                // Same width for both labels, so the button doesn't jump.
                let font16 = theme::rubik(16.0);
                let w = ["Pause all", "Play all"]
                    .iter()
                    .map(|l| galley(ctx, *l, font16.clone(), theme::WHITE).size().x + 30.0)
                    .fold(0.0, f32::max);
                if glass_button(ui, &tex, label, w).on_hover_text(format!("Shift+P\n{detail}")).clicked() {
                    actions.pause_all = Some(any_playing);
                }
                if align_shown > 0.0 {
                    ui.add_space(10.0);
                }
            }
            if align_shown > 0.0 {
                let picked = ui.scope(|ui| {
                    ui.multiply_opacity(align_shown);
                    align_row(ui, &tex)
                });
                if let Some(kind) = picked.inner.filter(|_| can_align) {
                    app.align(kind);
                }
            }
        });
    });
}

/// The align buttons in one glass row: left, centre, right | top, middle, bottom | space
/// across, down | tidy up.
fn align_row(ui: &mut egui::Ui, b: &Backdrop) -> Option<crate::align::Align> {
    use crate::align::Align;
    const CELL: f32 = 34.0;
    const SEP: f32 = 9.0;
    let ctx = ui.ctx().clone();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(CELL * 9.0 + SEP * 3.0 + 6.0, theme::BTN_H), egui::Sense::hover());
    ui.painter().add(glass(&ctx, b, rect, 10.0, theme::BUTTON_GLASS));
    let mut x = rect.left() + 3.0;
    let mut picked = None;
    for (i, kind) in Align::ALL.into_iter().enumerate() {
        if matches!(i, 3 | 6 | 8) {
            let sx = x + SEP * 0.5;
            ui.painter().line_segment([Pos2::new(sx, rect.top() + 12.0), Pos2::new(sx, rect.bottom() - 12.0)], Stroke::new(1.0, theme::DARK_GREY));
            x += SEP;
        }
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(CELL, theme::BTN_H));
        x += CELL;
        let icon = move |p: &egui::Painter, c: Pos2, col: Color32| align_icon(p, c, col, kind);
        if tool_button(ui, cell, &format!("align-{}", kind.name()), false, kind.tip(), &icon) {
            picked = Some(kind);
        }
    }
    picked
}

/// A line for the edge (or the centre) and two bars against it; space = two lines with a
/// box between; tidy = a 2 x 2 grid. Top / middle / bottom / down are the same turned.
fn align_icon(p: &egui::Painter, c: Pos2, col: Color32, kind: crate::align::Align) {
    use crate::align::Align::*;
    let s = Stroke::new(1.3, col);
    let turned = matches!(kind, Top | Middle | Bottom | SpaceY);
    let at = |x: f32, y: f32| if turned { c + Vec2::new(y, x) } else { c + Vec2::new(x, y) };
    let line = |x: f32| p.line_segment([at(x, -8.0), at(x, 8.0)], s);
    let bar = |x0: f32, x1: f32, y0: f32, y1: f32| p.rect_stroke(Rect::from_two_pos(at(x0, y0), at(x1, y1)), 1.0, s, StrokeKind::Middle);
    match kind {
        Left | Top => {
            line(-7.0);
            bar(-4.0, 7.0, -5.5, -1.5);
            bar(-4.0, 2.0, 1.5, 5.5);
        }
        Center | Middle => {
            line(0.0);
            bar(-6.5, 6.5, -5.5, -1.5);
            bar(-3.5, 3.5, 1.5, 5.5);
        }
        Right | Bottom => {
            line(7.0);
            bar(-7.0, 4.0, -5.5, -1.5);
            bar(-2.0, 4.0, 1.5, 5.5);
        }
        SpaceX | SpaceY => {
            line(-8.0);
            line(8.0);
            bar(-2.5, 2.5, -5.0, 5.0);
        }
        Tidy => {
            for (x, y) in [(-4.0, -4.0), (4.0, -4.0), (-4.0, 4.0), (4.0, 4.0)] {
                p.rect_filled(Rect::from_center_size(c + Vec2::new(x, y), Vec2::splat(5.0)), 1.0, col);
            }
        }
    }
}

/// Longest tab label before it's shortened with "…".
const TAB_NAME_MAX: f32 = 220.0;
const TAB_GAP: f32 = 10.0;
/// The tabs get at least this much of the top row beside the live bar.
const TABS_LEAST: f32 = 260.0;

/// Top right: the board tabs in a glass container. Tabs that don't fit are scrolled
/// (mouse wheel over the tabs, or switching tabs brings the active one into view); the
/// last two visible tabs fade out when more are hidden to the right.
fn draw_tabs(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    // Only boards with a file get a tab; the untitled board has none.
    let tabs: Vec<_> = app.tab_infos().into_iter().filter(|t| t.path.is_some() || t.team).collect();
    let n = tabs.len();
    if n == 0 {
        app.tabs_panel_width = 0.0;
        app.tab_drag = None;
        return;
    }
    let x_tex = theme::Icons::get(&mut app.icons, ctx).x.clone();
    // The one that has to be in view: the dragged one, else the showing board's.
    let dragged = app.tab_drag.as_ref().and_then(|d| tabs.iter().position(|t| t.id == d.id));
    let active_vis = dragged.or(tabs.iter().position(|t| t.active));
    let font = theme::rubik(16.0);
    let names: Vec<String> = tabs.iter().map(|t| elide(ctx, &t.name, font.clone(), TAB_NAME_MAX)).collect();
    let widths: Vec<f32> = names.iter().map(|nm| tab_width(ctx, nm)).collect();
    // Room: from the File button (or the live bar beside it) to the right edge, minus paddings.
    let left = app.file_panel_right + if app.online_bar.1 { app.online_bar.0 } else { 0.0 };
    let avail = (ctx.content_rect().width() - left - 20.0 - app.top_right_width - 15.0 - 30.0).max(150.0);

    // Scroll so the active tab is visible.
    let fits_from = |first: usize, upto: usize| -> bool {
        widths[first..=upto].iter().sum::<f32>() + TAB_GAP * (upto - first) as f32 <= avail
    };
    let mut first = app.tab_scroll.min(n - 1);
    if let Some(a) = active_vis {
        if a < first {
            first = a;
        }
        while first < a && !fits_from(first, a) {
            first += 1;
        }
    }
    // Mouse wheel over the tabs scrolls them.
    if app.tabs_rect.is_positive() && ctx.pointer_hover_pos().is_some_and(|p| app.tabs_rect.contains(p)) {
        let wheel = ctx.input(|i| i.smooth_scroll_delta.y + i.smooth_scroll_delta.x);
        if wheel < -20.0 && first + 1 < n {
            first += 1;
        } else if wheel > 20.0 && first > 0 {
            first -= 1;
        }
    }
    // Don't leave empty space when scrolled.
    while first > 0 && fits_from(first - 1, n - 1) {
        first -= 1;
    }
    app.tab_scroll = first;

    let mut shown = Vec::new();
    let mut used = 0.0;
    for i in first..n {
        let w = widths[i] + if shown.is_empty() { 0.0 } else { TAB_GAP };
        if used + w > avail && !shown.is_empty() {
            break;
        }
        used += w;
        shown.push(i);
    }
    let tex = backdrop(app, false);
    let mut drag = app.tab_drag.take();
    let area = egui::Area::new(egui::Id::unique("tabs")).anchor(Align2::RIGHT_TOP, [-15.0, 15.0]).show(ctx, |ui| {
        ui.set_max_width(used + 30.0);
        let bg = ui.painter().add(egui::Shape::Noop);
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::same(15)).show(ui, |ui| {
            let strip = Strip { tabs: &tabs, names: &names, widths: &widths, shown: &shown, x_tex: &x_tex };
            tab_strip(ui, strip, &mut drag, actions);
        });
        ui.painter().set(bg, glass(ctx, &tex, frame.response.rect, 25.0, theme::TABS_PANEL));
    });
    app.tab_drag = drag;
    app.tabs_rect = area.response.rect;
    app.tabs_panel_width = area.response.rect.width();
}

/// A tab is being dragged.
pub struct TabDrag {
    /// `TabInfo::id`
    id: u64,
    /// Where on the tab it's held (from its left edge).
    grab: f32,
    /// It last went on to a tab that wasn't in view.
    moved: f64,
}

struct Strip<'a> {
    tabs: &'a [TabInfo],
    /// Shortened, and how wide those tabs are.
    names: &'a [String],
    widths: &'a [f32],
    /// Which of them are in view.
    shown: &'a [usize],
    x_tex: &'a egui::TextureHandle,
}

/// The tabs in a row. One that's dragged follows the mouse and the others glide out of its way.
fn tab_strip(ui: &mut egui::Ui, s: Strip, drag: &mut Option<TabDrag>, actions: &mut UiActions) {
    let ctx = ui.ctx().clone();
    let count = s.shown.len();
    let hidden_right = s.shown.last().is_some_and(|&l| l + 1 < s.tabs.len());
    let hidden_left = s.shown.first().is_some_and(|&f| f > 0);
    // Where each one belongs (from the left edge of the row).
    let mut place = Vec::with_capacity(count);
    let mut used = 0.0;
    for (k, &i) in s.shown.iter().enumerate() {
        used += if k > 0 { TAB_GAP } else { 0.0 };
        place.push(used);
        used += s.widths[i];
    }
    let (row, _) = ui.allocate_exact_size(Vec2::new(used, theme::BTN_H), egui::Sense::hover());
    let (pointer, down, time) = ctx.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.time));
    if !down {
        *drag = None;
    }
    // The dragged one last: it's above the others.
    let held = drag.as_ref().and_then(|d| s.shown.iter().position(|&i| s.tabs[i].id == d.id));
    for k in (0..count).filter(|k| Some(*k) != held).chain(held) {
        let i = s.shown[k];
        let (t, w) = (&s.tabs[i], s.widths[i]);
        let id = egui::Id::unique("board-tab").with(t.id);
        let x = match (drag.as_mut().filter(|_| Some(k) == held), pointer) {
            (Some(d), Some(p)) => {
                let x = (p.x - d.grab - row.left()).clamp(0.0, (used - w).max(0.0));
                let middle = |k: usize| place[k] + s.widths[s.shown[k]] * 0.5;
                // Held at the end of the row: on to those that aren't in view, one by one.
                let on = time - d.moved > 0.25;
                let to = if k + 1 < count && x + w > middle(k + 1) {
                    Some(i + 1)
                } else if k > 0 && x < middle(k - 1) {
                    Some(i - 1)
                } else if k + 1 == count && hidden_right && on && p.x > row.right() - 10.0 {
                    d.moved = time;
                    Some(i + 1)
                } else if k == 0 && hidden_left && on && p.x < row.left() + 10.0 {
                    d.moved = time;
                    Some(i - 1)
                } else {
                    None
                };
                actions.move_tab = to.map(|to| (t.slot, s.tabs[to].slot));
                ctx.request_repaint();
                ctx.animate_value_with_time(id.with("x"), x, 0.0) // it glides to its place from here
            }
            _ => ctx.animate_value_with_time(id.with("x"), place[k], 0.15),
        };
        let rect = Rect::from_min_size(row.min + Vec2::new(x, 0.0), Vec2::new(w, theme::BTN_H));
        let body = ui.interact(rect, id, egui::Sense::click_and_drag());
        // Second-to-last visible tab at 56 %, last at 20 % when more are hidden.
        let fade = if !hidden_right || count < 3 || Some(k) == held {
            1.0
        } else if k == count - 1 {
            0.2
        } else if k == count - 2 {
            0.56
        } else {
            1.0
        };
        let tab = board_tab(ui, body, &s.names[i], t.active, t.dirty, s.x_tex, fade);
        if tab.body.drag_started_by(egui::PointerButton::Primary) && s.tabs.len() > 1 {
            let from = ctx.input(|i| i.pointer.press_origin()).map_or(0.0, |p| p.x - rect.left());
            *drag = Some(TabDrag { id: t.id, grab: from, moved: time });
        }
        if tab.close.clicked() || tab.body.middle_clicked() {
            actions.close_tab = Some(t.slot);
        } else if tab.body.clicked() && !t.active {
            actions.switch_tab = Some(t.slot);
        }
        if drag.is_some() {
            continue; // no tips in the way
        }
        let mut tip = match &t.path {
            Some(p) => p.display().to_string(),
            None => format!("Not saved yet ({}+S)", cmd_label()),
        };
        if t.saving {
            tip.push_str("\nsaving…");
        }
        if t.dirty {
            tip.push_str("\nunsaved changes");
        }
        tab.body.on_hover_text(tip);
        tab.close.on_hover_text(format!("Close ({}+W)", cmd_label()));
    }
}

/// Width of a tab with this (already shortened) name: 15 + name + 25 + x + 15.
fn tab_width(ctx: &egui::Context, name: &str) -> f32 {
    15.0 + galley(ctx, name, theme::rubik(16.0), theme::WHITE).size().x + 25.0 + theme::X_SIZE.x + 15.0
}

/// Shorten `text` with "…" so it fits in `max` points.
fn elide(ctx: &egui::Context, text: &str, font: FontId, max: f32) -> String {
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

struct TabResponse {
    body: egui::Response,
    close: egui::Response,
}

/// "Tab" component: 40 tall, rounded 10, name + close "x", 15 px padding, 25 px gap.
/// Active (the showing board): dark-to-grey gradient, grey "x". Default: flat dark,
/// white "x". Unsaved changes show a dot where the "x" is (the "x" comes back on hover).
fn board_tab(ui: &mut egui::Ui, body: egui::Response, name: &str, active: bool, dirty: bool, x_tex: &egui::TextureHandle, opacity: f32) -> TabResponse {
    let fade = |c: Color32| c.gamma_multiply(opacity);
    let g = galley(ui.ctx(), name, theme::rubik(16.0), theme::WHITE);
    let rect = body.rect;
    let body_t = hover_t(ui.ctx(), &body);
    let text_color = fade(if active { theme::WHITE } else { theme::lerp_color(theme::WHITE, Color32::WHITE, body_t) });
    let x_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 15.0 - theme::X_SIZE.x * 0.5, rect.center().y),
        theme::X_SIZE,
    );
    let close = ui.interact(x_rect.expand(6.0), body.id.with("close"), egui::Sense::click());

    let p = ui.painter();
    if active {
        theme::rounded_vgradient(p, rect, 10.0, fade(theme::TAB_ACTIVE_TOP), fade(theme::TAB_ACTIVE_BOTTOM));
    } else {
        p.rect_filled(rect, 10.0, fade(theme::TAB_DEFAULT));
    }
    p.galley(Pos2::new(rect.left() + 15.0, rect.center().y - g.size().y * 0.5), g, text_color);

    if dirty && !close.hovered() && !body.hovered() {
        p.circle_filled(x_rect.center(), 3.5, fade(if active { theme::GREY } else { theme::WHITE }));
    } else {
        let close_t = hover_t(ui.ctx(), &close);
        let rest = if active { theme::GREY } else { theme::WHITE };
        let tint = theme::lerp_color(rest, Color32::WHITE, close_t);
        theme::paint_icon(p, x_tex, x_rect, fade(tint));
    }
    TabResponse { body, close }
}

fn help_grid(ui: &mut egui::Ui, cmd: &str) {
    let rows: Vec<(String, &str)> = vec![
        ("Scroll / pinch".into(), "Zoom to cursor"),
        ("Middle / right drag, Space+drag".into(), "Pan"),
        ("Click, Shift+click, drag box".into(), "Select"),
        ("Drag a side or corner".into(), "Scale (keeps the ratio)"),
        (format!("{cmd}+drag a side or corner of a photo"), "Crop it (drag back out to undo the crop)"),
        ("Drop one frame of a render".into(), "Adds the whole image sequence as a clip (Refresh loads the frames again, Export saves it as an mp4, with Ctrl you choose where)"),
        (format!("{cmd}+V"), "Paste image, files, text (as a note), or a post link (downloads it)"),
        (format!("{cmd}+C"), "Copy the selected image in original quality (keeps transparency) / a note's text"),
        (format!("{cmd}+Shift+C"), "Copy the selected things to paste on any board (photos, videos, frames, drawings)"),
        ("Alt+click".into(), "Copy the color under the mouse as hex (without #); with the pen: its colour"),
        (format!("{cmd}+O"), "Open board or add media"),
        (format!("{cmd}+S"), "Save"),
        (format!("{cmd}+Shift+S"), "Save a copy (compact, for sending)"),
        (format!("{cmd}+N"), "New board (gets a tab once saved)"),
        (format!("{cmd}+W"), "Close tab (middle-click a tab works too)"),
        (format!("{cmd}+Tab / {cmd}+Shift+Tab"), "Next / previous tab (drag tabs to reorder them)"),
        (format!("{cmd}+Z / {cmd}+Shift+Z"), "Undo / redo"),
        (format!("{cmd}+A / {cmd}+D"), "Select all / duplicate"),
        ("Delete".into(), "Delete selection"),
        ("T".into(), "New note (or edit the selected note)"),
        ("R".into(), "Storyboard frame: click to place it (Shift+click: several)"),
        (format!("{cmd}+drag a box"), "Select frames only"),
        ("B".into(), "Pen: Shift = straight line, Alt+click = pick its colour"),
        ("Shift+R / O / L".into(), "Rectangle / circle / arrow (Ctrl+scroll on the rectangle: rounder corners)"),
        ("E".into(), "Eraser: takes away whole lines"),
        (format!("{cmd}+scroll (pen / eraser)"), "Its size"),
        ("V / Esc".into(), "Back to the normal mouse"),
        ("Enter".into(), "Edit selected note (Esc or click away to finish)"),
        (format!("{cmd}+click a link in a note"), "Open it in the browser"),
        ("P / Shift+P".into(), "Pause/play selected videos / all videos"),
        ("Left / Right".into(), "Previous / next frame (selected video)"),
        ("Shift+Left / Right, Home".into(), "-1 s / +1 s, back to start"),
        ("] / [".into(), "Bring to front / send to back"),
        ("F / 0".into(), "Fit / 100% zoom"),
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
        Drag::Scale { crop: Some(c), .. } => side_icon(c.side),
        Drag::Scale { anchor, corner, .. } => {
            let d = *corner - *anchor;
            let sign = |v: f64| if v.abs() < 1e-9 { 0 } else { v.signum() as i8 };
            side_icon((sign(d.x), sign(d.y)))
        }
        Drag::Move { started: true, .. } => CursorIcon::Move,
        _ if app.space_down => CursorIcon::Grab,
        // The pen and eraser: only their circle (`draw_pen_cursor`).
        _ if app.tool.pen.is_some_and(|p| p.fill() != 0) && !over_hud => CursorIcon::Crosshair,
        _ if app.tool.pen.is_some() && !over_hud => CursorIcon::None,
        _ if app.tool.pen.is_some() => CursorIcon::Default,
        _ if app.tool.frame || app.tool.comment => CursorIcon::Crosshair,
        _ if app.link_at(app.cursor).is_some() || app.comment_link => CursorIcon::PointingHand,
        _ if let Some(typing) = app.comment_card_at(app.cursor) => if typing { CursorIcon::Text } else { CursorIcon::Default },
        _ => app.handle_at(app.cursor).or_else(|| app.crop_side_at(app.cursor)).map_or(CursorIcon::Default, side_icon),
    }
}

/// For dragging this side or corner (-1 = left / top, 1 = right / bottom).
fn side_icon(side: (i8, i8)) -> CursorIcon {
    match side {
        (_, 0) => CursorIcon::ResizeHorizontal,
        (0, _) => CursorIcon::ResizeVertical,
        (x, y) if x == y => CursorIcon::ResizeNwSe,
        _ => CursorIcon::ResizeNeSw,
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

/// Bottom of the window: the darkening strip (purple while downloading), the "Download
/// media from socials" card (left), the zoom pill (centre), version + logo (right).
/// Pause all, the zoom pill and the logo share one centre line, this far above the
/// window's bottom edge.
const BOTTOM_ROW: f32 = 35.0;

/// One full breath of the purple download glow (half up, half down).
const BREATH_SECS: f32 = 2.5;
/// One breath of the red timeout strip.
const TIMEOUT_BREATH: f32 = 1.6;

fn draw_bottom(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let screen = ctx.content_rect();

    // Darkening strip, under everything else of the HUD. While downloading, the design's
    // purple variant fades in on top of it.
    let strip = Rect::from_min_max(Pos2::new(screen.left(), screen.bottom() - theme::STRIP_H), screen.max);
    let painter = ctx.layer_painter(egui::LayerId::background());
    let purple = if let Some(t0) = app.grab.busy_since {
        (t0.elapsed().as_secs_f32() / 0.6).min(1.0)
    } else if let Some(t0) = app.grab.idle_since {
        1.0 - (t0.elapsed().as_secs_f32() / 0.9).min(1.0)
    } else {
        0.0
    };
    // Breathing while it's on: 1.25 s brighter, 1.25 s dimmer (55..100 %).
    let breath = if purple > 0.0 {
        let phase = (ctx.input(|i| i.time) as f32 / BREATH_SECS) * std::f32::consts::TAU;
        0.775 + 0.225 * phase.cos()
    } else {
        1.0
    };
    let purple_glow = purple * breath;
    // Resting: neutral dark. Downloading (design's variant 2): the bluish dark + purple.
    let dark: Vec<(f32, Color32)> = theme::STRIP_DARK
        .iter()
        .zip(theme::STRIP_DOWNLOADING.iter())
        .map(|(&(t, a), &(_, b))| (t, theme::lerp_color(a, b, purple)))
        .collect();
    theme::vgradient(&painter, strip, &dark);
    let mut layers = vec![dark];
    if purple > 0.0 {
        let stops: Vec<(f32, Color32)> =
            theme::STRIP_PURPLE.iter().map(|&(t, c)| (t, c.gamma_multiply(purple_glow))).collect();
        theme::vgradient(&painter, strip, &stops);
        layers.push(stops);
        ctx.request_repaint(); // fading / breathing
    }
    // In timeout: red, breathing faster.
    let red = timeout_shown(app, ctx);
    if red > 0.0 {
        let phase = (ctx.input(|i| i.time) as f32 / TIMEOUT_BREATH) * std::f32::consts::TAU;
        let glow = red * (0.7 + 0.3 * phase.cos());
        let stops: Vec<(f32, Color32)> = theme::STRIP_RED.iter().map(|&(t, c)| (t, c.gamma_multiply(glow))).collect();
        theme::vgradient(&painter, strip, &stops);
        layers.push(stops);
    }
    app.strip = (strip, layers);

    // Centre bottom: the zoom pill, or "Stop following" while following someone.
    let tex = backdrop(app, true);
    let follow = follow_look(app, ctx);
    let place = egui::vec2(0.0, -(BOTTOM_ROW - theme::BAR_H * 0.5));
    if let Some((name, color, shown)) = &follow {
        let on = app.follow.is_some();
        egui::Area::new(egui::Id::unique("stop-following")).anchor(Align2::CENTER_BOTTOM, place).interactable(on).show(ctx, |ui| {
            ui.multiply_opacity(*shown);
            let dark = Color32::from_rgb(0x14, 0x12, 0x22);
            let g = galley(ctx, format!("Stop following @{name}"), theme::rubik(13.0), dark);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 30.0, theme::BAR_H), egui::Sense::click());
            let fill = theme::lerp_color(*color, Color32::WHITE, hover_t(ctx, &resp) * 0.5);
            ui.painter().rect_filled(rect, theme::BAR_H * 0.5, fill);
            ui.painter().galley(rect.center() - g.size() * 0.5, g, dark);
            if resp.on_hover_text("Or press Esc, or just move around yourself").clicked() {
                actions.stop_following = true;
            }
        });
    }
    let zoom_shown = 1.0 - follow.map_or(0.0, |f| f.2);
    egui::Area::new(egui::Id::unique("zoom")).anchor(Align2::CENTER_BOTTOM, place).interactable(zoom_shown >= 1.0).show(ctx, |ui| {
        ui.multiply_opacity(zoom_shown);
        let font = theme::rubik(14.0);
        let num = galley(ctx, format!("{:.0}", app.camera.zoom * 100.0), font.clone(), theme::WHITE);
        let pct = galley(ctx, "%", font.clone(), theme::GREY);
        let pad = 17.862;
        let gap = 2.0;
        // Fixed width, sized for the widest possible number (max zoom is 6400 %: 4 digits),
        // so the pill doesn't change size while zooming.
        let widest = (0..10)
            .map(|d| galley(ctx, d.to_string().repeat(4), font.clone(), theme::WHITE).size().x)
            .fold(0.0, f32::max);
        let w = pad * 2.0 + widest + gap + pct.size().x;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, theme::BAR_H), egui::Sense::click());
        let p = ui.painter();
        let radius = theme::BAR_H * 0.5;
        p.add(glass(ctx, &tex, rect, radius, Color32::TRANSPARENT));
        // rgba(155,170,190,0.11) at the bottom (0.25 hovered) to nearly clear at the top.
        let glow = (28.0 + 36.0 * hover_t(ctx, &resp)).round() as u8;
        theme::rounded_vgradient(p, rect, radius, Color32::from_black_alpha(3), Color32::from_rgba_unmultiplied(155, 170, 190, glow));
        p.rect_stroke(rect, radius, Stroke::new(1.0, theme::ZOOM_BORDER), StrokeKind::Inside);
        // The number + "%" sit centred in the pill.
        let x = rect.center().x - (num.size().x + gap + pct.size().x) * 0.5;
        let y = rect.center().y;
        let nw = num.size();
        p.galley(Pos2::new(x, y - nw.y * 0.5), num, theme::WHITE);
        p.galley(Pos2::new(x + nw.x + gap, y - pct.size().y * 0.5), pct, theme::GREY);

        let mut tip = format!("Zoom · click to fit (F) · 0 = 100%\n{} items", app.board.len());
        if !app.selection.is_empty() {
            tip.push_str(&format!(" ({} selected)", app.selection.len()));
        }
        tip.push_str(&format!(
            "\n{:.0} fps (capped at {:.0}) · slowest frame {:.0} ms",
            app.fps,
            crate::app::MAX_FPS,
            app.worst_ms
        ));
        if resp.on_hover_text(tip).clicked() {
            actions.fit = true;
        }
    });

    // App update available: a lilac pill left of the version.
    let update_label = match &app.updater.state {
        crate::update::State::Available { version, .. } => Some(format!("Update to V{version}")),
        crate::update::State::Downloading { .. } => {
            ctx.request_repaint_after(Duration::from_millis(250));
            Some(format!("Updating {:.0}%", app.updater.progress().unwrap_or(0.0) * 100.0))
        }
        crate::update::State::Installed => Some("Restarting…".into()),
        _ => None,
    };
    if let Some(label) = update_label {
        let ver_w = galley(ctx, concat!("V", env!("CARGO_PKG_VERSION")), theme::rubik(12.0), theme::GREY).size().x + 20.0;
        let right = 16.0 + theme::LOGO_SIZE.x + 15.0 + ver_w + 6.0;
        let clickable = matches!(app.updater.state, crate::update::State::Available { .. });
        egui::Area::new(egui::Id::unique("update-pill"))
            .anchor(Align2::RIGHT_BOTTOM, [-right, -(BOTTOM_ROW - theme::BAR_H * 0.5)])
            .show(ctx, |ui| {
                let g = galley(ctx, label, theme::rubik(13.0), Color32::from_rgb(0x14, 0x12, 0x22));
                let sense = if clickable { egui::Sense::click() } else { egui::Sense::hover() };
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 26.0, theme::BAR_H), sense);
                let t = hover_t(ctx, &resp);
                ui.painter().rect_filled(rect, theme::BAR_H * 0.5, theme::lerp_color(theme::LILAC, Color32::WHITE, t));
                ui.painter().galley(rect.center() - g.size() * 0.5, g, Color32::from_rgb(0x14, 0x12, 0x22));
                if clickable
                    && resp.on_hover_text("Download the new version and restart (you'll be asked to save first)").clicked()
                {
                    actions.update = true;
                }
            });
    }

    // Version + logo (bottom right).
    let logo = theme::Icons::get(&mut app.icons, ctx).logo.clone();
    egui::Area::new(egui::Id::unique("logo"))
        .anchor(Align2::RIGHT_BOTTOM, [-16.0, -(BOTTOM_ROW - theme::BAR_H * 0.5)])
        .interactable(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let g = galley(ctx, concat!("V", env!("CARGO_PKG_VERSION")), theme::rubik(12.0), theme::GREY);
                let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 20.0, theme::BAR_H), egui::Sense::hover());
                ui.painter().galley(r.center() - g.size() * 0.5, g, theme::GREY);
                ui.add_space(15.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(theme::LOGO_SIZE.x, theme::BAR_H), egui::Sense::hover());
                theme::paint_icon(ui.painter(), &logo, Rect::from_center_size(r.center(), theme::LOGO_SIZE), Color32::WHITE);
            });
        });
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

/// The notification area, centred above the zoom pill: just text, no box (the design's
/// area is a place, not a box). Status messages (5 s) and background work, one per line.
fn draw_notification(app: &App, ctx: &egui::Context) {
    let mut lines: Vec<(String, Color32)> = Vec::new();
    if let Some((msg, t)) = &app.status
        && t.elapsed() < Duration::from_secs(5) {
            lines.push((msg.clone(), theme::LILAC));
        }
    let (notes, ff_missing) = work_notes(app);
    if let Some(m) = ff_missing {
        lines.push((m, Color32::from_rgb(0xff, 0x80, 0x60)));
    }
    if !notes.is_empty() {
        lines.push((notes.join(" · "), theme::LILAC.gamma_multiply(0.7)));
        ctx.request_repaint_after(Duration::from_millis(250)); // counts change as work finishes
    }
    if lines.is_empty() {
        return;
    }
    let max_w = (ctx.content_rect().width() - 80.0).clamp(300.0, 900.0);
    let galleys: Vec<_> =
        lines.into_iter().map(|(t, c)| ctx.fonts_mut(|f| f.layout(t, theme::rubik(14.0), c, max_w))).collect();
    let w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max);
    let h: f32 = galleys.iter().map(|g| g.size().y).sum::<f32>() + 4.0 * (galleys.len() - 1) as f32;
    egui::Area::new(egui::Id::unique("notification"))
        .anchor(Align2::CENTER_BOTTOM, [0.0, -(BOTTOM_ROW + theme::BAR_H * 0.5 + 12.0)])
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_max_width(max_w); // areas start from last frame's size; don't squeeze the text
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
            let mut y = rect.top();
            for g in galleys {
                let x = rect.center().x - g.size().x * 0.5;
                let gh = g.size().y;
                ui.painter().galley(Pos2::new(x, y), g, theme::LILAC);
                y += gh + 4.0;
            }
        });
}

/// Last two folder names (e.g. "ELMNTL_WORKS\Boards") so long paths don't stretch the menu.
fn short_folder(folder: &str) -> String {
    let parts: Vec<&str> = folder.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 { folder.to_string() } else { format!("...\\{}", parts[parts.len() - 2..].join("\\")) }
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
            let r = Rect::from_two_pos(
                pt(app.camera.world_to_screen(it.pos), ppp),
                pt(app.camera.world_to_screen(max), ppp),
            );
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.7)), StrokeKind::Outside);
        }
    }

    // Selection bounding box with corner handles.
    if let Some(corners) = app.selection_corners_screen() {
        let r = Rect::from_two_pos(pt(corners[0], ppp), pt(corners[2], ppp));
        painter.rect_stroke(r, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
        let hs = HANDLE_SIZE as f32;
        for c in corners {
            let hr = Rect::from_center_size(pt(c, ppp), Vec2::splat(hs));
            painter.rect_filled(hr, 1.0, Color32::WHITE);
            painter.rect_stroke(hr, 1.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
        }
    }

    // Marquee.
    if let Drag::Marquee { start, current, .. } = &app.tool.drag {
        let r = Rect::from_two_pos(pt(*start, ppp), pt(*current, ppp));
        painter.rect_filled(r, 0.0, ACCENT.gamma_multiply(0.12));
        painter.rect_stroke(r, 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    }
}

// ---------------------------------------------------------------------------
// Storyboard: frames, tools, note colours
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
        let r = on_screen(app.frame_spot(), crate::frames::SIZE);
        painter.rect_filled(r, 0.0, Color32::from_white_alpha(36));
        painter.rect_stroke(r, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
    }
}

type ToolIcon<'a> = &'a dyn Fn(&egui::Painter, Pos2, Color32);

fn tool_button(ui: &mut egui::Ui, rect: Rect, name: &str, on: bool, tip: &str, icon: ToolIcon) -> bool {
    let resp = ui.interact(rect, egui::Id::unique(("tool", name)), egui::Sense::click());
    let t = hover_t(ui.ctx(), &resp);
    let p = ui.painter();
    if on {
        p.rect_filled(rect.shrink(4.0), 8.0, theme::TAB_ACTIVE_BOTTOM);
    } else if t > 0.0 {
        p.rect_filled(rect.shrink(4.0), 8.0, theme::BUTTON_FILL.gamma_multiply(1.6 * t));
    }
    icon(p, rect.center(), if on { theme::LILAC } else { theme::lerp_color(theme::GREY, theme::WHITE, t) });
    resp.on_hover_text(tip).clicked()
}

/// On the left: a button that opens and closes the storyboard tools under it.
fn draw_tools(app: &mut App, ctx: &egui::Context) {
    const B: f32 = theme::BTN_H;
    let tex = backdrop(app, true);
    let open = ctx.animate_bool_with_time(egui::Id::unique("tools-open"), app.prefs.tools, 0.16);
    let at = Pos2::new(29.0, (ctx.content_rect().center().y - 1.5 * B).round().max(90.0));
    egui::Area::new(egui::Id::unique("tools")).fixed_pos(at).show(ctx, |ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(B, B + 8.0 * B * open), egui::Sense::click());
        ui.painter().add(glass(ctx, &tex, rect, 10.0, theme::BUTTON_GLASS));
        let cell = |i: f32| Rect::from_min_size(rect.min + Vec2::new(0.0, i * B), Vec2::splat(B));
        let tip = if app.prefs.tools { "Hide the storyboard tools" } else { "Storyboard tools" };
        let sheets = |p: &egui::Painter, c: Pos2, col: Color32| {
            for (x, y) in [(-5.0, -4.0), (5.0, -4.0), (-5.0, 4.0), (5.0, 4.0)] {
                let r = Rect::from_center_size(c + Vec2::new(x, y), Vec2::new(7.0, 5.0));
                p.rect_stroke(r, 1.0, Stroke::new(1.3, col), StrokeKind::Middle);
            }
        };
        if tool_button(ui, cell(0.0), "toggle", false, tip, &sheets) {
            app.show_tools(!app.prefs.tools);
            app.tool.frame = false;
        }
        if open < 1.0 {
            return;
        }
        let arrow = |p: &egui::Painter, c: Pos2, col: Color32| {
            let at = |x: f32, y: f32| c + Vec2::new(x, y);
            p.add(egui::Shape::closed_line(vec![at(-4.5, -7.0), at(-4.5, 6.5), at(-0.9, 3.0), at(5.5, 3.0)], Stroke::new(1.4, col)));
        };
        let normal = !app.tool.frame && app.tool.pen.is_none() && !app.tool.comment;
        if tool_button(ui, cell(1.0), "select", normal, "Select and move (V)", &arrow) {
            app.set_frame_tool(false);
            app.set_pen(None);
            app.set_comment_tool(false);
        }
        let sheet = |p: &egui::Painter, c: Pos2, col: Color32| {
            p.rect_stroke(Rect::from_center_size(c, Vec2::new(18.0, 11.0)), 1.0, Stroke::new(1.5, col), StrokeKind::Middle);
        };
        if tool_button(ui, cell(2.0), "frame", app.tool.frame, "Frame, 1920 x 1080 (R). Shift+click places several", &sheet) {
            app.set_frame_tool(!app.tool.frame);
        }
        let ink = rgb32(app.prefs.pen_color);
        let pen = move |p: &egui::Painter, c: Pos2, col: Color32| {
            let at = |x: f32, y: f32| c + Vec2::new(x, y);
            p.add(egui::Shape::closed_line(vec![at(-6.5, 6.5), at(-6.0, 3.0), at(3.5, -6.5), at(6.5, -3.5), at(-3.0, 6.0)], Stroke::new(1.3, col)));
            p.circle_filled(at(6.0, 6.0), 2.6, ink);
        };
        let on = app.tool.pen == Some(Pen::Draw);
        if tool_button(ui, cell(3.0), "pen", on, "Pen (B). Ctrl+scroll = size, Shift = straight line, Alt+click = pick a colour", &pen) {
            app.set_pen(if on { None } else { Some(Pen::Draw) });
        }
        let eraser = |p: &egui::Painter, c: Pos2, col: Color32| {
            let at = |x: f32, y: f32| c + Vec2::new(x, y);
            p.add(egui::Shape::closed_line(vec![at(-7.0, 2.0), at(1.0, -6.0), at(7.0, 0.0), at(-1.0, 8.0)], Stroke::new(1.3, col)));
            p.line_segment([at(-3.0, -2.0), at(3.0, 4.0)], Stroke::new(1.3, col));
        };
        let on = app.tool.pen == Some(Pen::Erase);
        if tool_button(ui, cell(4.0), "eraser", on, "Eraser (E): takes away whole lines. Ctrl+scroll = size", &eraser) {
            app.set_pen(if on { None } else { Some(Pen::Erase) });
        }
        let square = |p: &egui::Painter, c: Pos2, col: Color32| {
            p.rect_stroke(Rect::from_center_size(c, Vec2::splat(13.0)), 3.0, Stroke::new(1.4, col), StrokeKind::Middle);
        };
        let circle = |p: &egui::Painter, c: Pos2, col: Color32| {
            p.circle_stroke(c, 7.0, Stroke::new(1.4, col));
        };
        let arrow_icon = |p: &egui::Painter, c: Pos2, col: Color32| {
            let at = |x: f32, y: f32| c + Vec2::new(x, y);
            let s = Stroke::new(1.4, col);
            p.line_segment([at(-6.0, 6.0), at(6.0, -6.0)], s);
            p.add(egui::Shape::line(vec![at(-0.5, -6.0), at(6.0, -6.0), at(6.0, 0.5)], s));
        };
        for (i, (pen, name, tip, icon)) in [
            (Pen::Rect, "rect", "Rectangle (Shift+R). Ctrl+scroll = rounder corners, Shift = square", &square as ToolIcon),
            (Pen::Ellipse, "ellipse", "Circle (O). Shift = perfectly round", &circle),
            (Pen::Arrow, "arrow", "Arrow (L). Ctrl+scroll = thickness, Shift = straight", &arrow_icon),
        ]
        .into_iter()
        .enumerate()
        {
            let on = app.tool.pen == Some(pen);
            if tool_button(ui, cell(5.0 + i as f32), name, on, tip, icon) {
                app.set_pen(if on { None } else { Some(pen) });
            }
        }
        let bubble = |p: &egui::Painter, c: Pos2, col: Color32| {
            let at = |x: f32, y: f32| c + Vec2::new(x, y);
            let s = Stroke::new(1.3, col);
            p.add(egui::Shape::closed_line(vec![at(-7.0, -6.0), at(7.0, -6.0), at(7.0, 3.5), at(-1.0, 3.5), at(-5.0, 7.0), at(-5.0, 3.5), at(-7.0, 3.5)], s));
        };
        let on = app.tool.comment;
        if tool_button(ui, cell(8.0), "comment", on, "Comment (C): drag a box over what it's about", &bubble) {
            app.set_comment_tool(!on);
        }
    });
}

fn rgb32([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Beside the tool strip while the pen is on: its colours, your own one, and its size.
fn draw_pen_colors(app: &mut App, ctx: &egui::Context) {
    const B: f32 = theme::BTN_H;
    const STEP: f32 = 24.0;
    if !app.tool.pen.is_some_and(Pen::draws) || !app.prefs.tools {
        return;
    }
    let strip = Pos2::new(29.0, (ctx.content_rect().center().y - 1.5 * B).round().max(90.0));
    let n = crate::draw::COLORS.len() as f32 + 1.0;
    let size = Vec2::new(n * STEP + 10.0 + 52.0, B);
    let at = Pos2::new(strip.x + B + 8.0, strip.y + 3.0 * B);
    let rect = Rect::from_min_size(at, size);
    let tex = backdrop(app, true);
    let now = app.prefs.pen_color;
    egui::Area::new(egui::Id::unique("pen-colors")).fixed_pos(at).show(ctx, |ui| {
        ui.allocate_exact_size(size, egui::Sense::click());
        ui.painter().add(glass(ctx, &tex, rect, 10.0, theme::BUTTON_GLASS));
        let center = |i: f32| Pos2::new(rect.left() + 5.0 + STEP * (i + 0.5), rect.center().y);
        for (i, c) in crate::draw::COLORS.into_iter().enumerate() {
            let at = center(i as f32);
            let resp = ui.interact(Rect::from_center_size(at, Vec2::new(STEP, B)), egui::Id::unique(("pen-color", i)), egui::Sense::click());
            let t = hover_t(ctx, &resp);
            let p = ui.painter();
            p.circle(at, 6.5 + t, rgb32(c), Stroke::new(1.0, Color32::from_white_alpha(40)));
            if c == now {
                p.circle_stroke(at, 9.5, Stroke::new(1.5, theme::LILAC));
            }
            if resp.on_hover_text(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).clicked() {
                app.set_pen_color(c);
            }
        }
        // Your own colour (Alt+click on anything picks one too): a colour wheel, opens a picker.
        let at = center(n - 1.0);
        let resp = ui.interact(Rect::from_center_size(at, Vec2::new(STEP, B)), egui::Id::unique("pen-own"), egui::Sense::click());
        let t = hover_t(ctx, &resp);
        let p = ui.painter();
        let r = 6.5 + t;
        for i in 0..12 {
            let a = |k: f32| (i as f32 + k) / 12.0 * std::f32::consts::TAU;
            let hue = egui::ecolor::Hsva::new(i as f32 / 12.0, 0.75, 1.0, 1.0);
            let pts = vec![at, at + Vec2::angled(a(0.0)) * r, at + Vec2::angled(a(0.5)) * r, at + Vec2::angled(a(1.05)) * r];
            p.add(egui::Shape::convex_polygon(pts, Color32::from(hue), Stroke::NONE));
        }
        if !crate::draw::COLORS.contains(&now) {
            p.circle_filled(at, 3.5, rgb32(now));
            p.circle_stroke(at, 9.5, Stroke::new(1.5, theme::LILAC));
        }
        let open_id = egui::Id::unique("pen-own-open");
        let mut open = ctx.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
        let resp = resp.on_hover_text("Your own colour. Alt+click picks one from the screen");
        if resp.clicked() {
            open = !open;
        }
        if open {
            let mut c = rgb32(now);
            let area = egui::Area::new(egui::Id::unique("pen-own-picker")).fixed_pos(Pos2::new(at.x - 20.0, rect.bottom() + 8.0)).order(egui::Order::Foreground);
            let shown = area.show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| egui::color_picker::color_picker_color32(ui, &mut c, egui::color_picker::Alpha::Opaque))
            });
            if shown.inner.inner {
                app.set_pen_color([c.r(), c.g(), c.b()]);
            }
            // A click anywhere else closes it.
            let away = ctx.input(|i| i.pointer.any_pressed()) && !shown.response.contains_pointer() && !resp.contains_pointer();
            if away {
                open = false;
            }
        }
        ctx.data_mut(|d| d.insert_temp(open_id, open));
        let label = match app.tool.pen {
            Some(Pen::Arrow) => format!("{:.0} px", app.prefs.shape_size),
            Some(Pen::Rect) => format!("round {:.0}", app.prefs.shape_round),
            Some(Pen::Ellipse) => String::new(),
            _ => format!("{:.0} px", app.prefs.pen_size),
        };
        ui.painter().text(Pos2::new(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, label, theme::rubik(13.0), theme::GREY);
    });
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
    let at = Pos2::new(a.x.clamp(8.0, (screen.right() - size.x - 8.0).max(8.0)), y.clamp(8.0, (screen.bottom() - H - 8.0).max(8.0)));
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

    // Zoomed far out (the clip is small): all of it fades away.
    let width = |s: &str| galley(ctx, s, theme::rubik(16.0), theme::WHITE).size().x + 30.0;
    let crop_w = width("Crop");
    let sequence = app.sequence_of(mid);
    let (inside, show_from) =
        clip_ui(Vec2::new(it.size.x as f32, it.size.y as f32), crop_w + if sequence.is_some() { width("Export") + width("Refresh") + 16.0 } else { 0.0 });
    let big = (it.size.max_element() * app.camera.zoom / ppp) as f32 >= show_from;
    let shown = ctx.animate_bool_with_time(egui::Id::unique(("clip-controls", item_id)), big, CLIP_UI_FADE_SECS);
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
    // No room below: it stays in the window, over the clip.
    let y = (br.y + 8.0).min(screen.bottom() - bar_h - 8.0).max(screen.top() + 8.0);

    egui::Area::new(egui::Id::unique("playback-bar")).fixed_pos(Pos2::new(x, y)).constrain(false).order(egui::Order::Foreground).show(
        ctx,
        |ui| {
            ui.multiply_opacity(shown);
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(bar_w - 16.0);
                ui.horizontal(|ui| {
                    let playing = !v.paused;
                    let (icon, tip) = if playing { (Icon::Pause, "Pause (P)") } else { (Icon::Play, "Play (P)") };
                    if icon_button(ui, icon, tip).clicked() {
                        actions.playback.push(PlayAction::Toggle(mid));
                    }
                    if icon_button(ui, Icon::StepBack, "Previous frame (Left)").clicked() {
                        actions.playback.push(PlayAction::Step(mid, -1));
                    }
                    if icon_button(ui, Icon::StepFwd, "Next frame (Right)").clicked() {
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
    // it "Export" and "Refresh" when the clip was made from frames on this PC.
    let tex = backdrop(app, false);
    // (The same width whatever they say: they don't move while something is being done.)
    let refreshing = app.sequences.refreshing(mid);
    let (export_w, refresh_w) = (width("Export"), width("Refresh"));
    let label_w = crop_w + if sequence.is_some() { export_w + refresh_w + 16.0 } else { 0.0 };
    let pos = if inside {
        Pos2::new(br.x - label_w - 10.0, tl.y + 10.0)
    } else {
        Pos2::new(br.x - label_w, tl.y - theme::BTN_H - 8.0)
    };
    let x = pos.x.min(screen.right() - label_w - 8.0).max(screen.left() + 8.0);
    // (In the corner: below the board's menu, not on it.)
    let top = if x + label_w > screen.right() - 160.0 { 94.0 } else { 8.0 };
    let pos = Pos2::new(x, pos.y.min(screen.bottom() - theme::BTN_H - 8.0).max(screen.top() + top));
    egui::Area::new(egui::Id::unique("crop-button")).fixed_pos(pos).constrain(false).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.multiply_opacity(shown);
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.horizontal(|ui| {
            if let Some(link) = sequence {
                let tip = format!("Save it as an mp4 in {} and show it there\n{}+click: choose where", link.seq.folder.display(), cmd_label());
                if glass_button(ui, &tex, "Export", export_w).on_hover_text(tip).clicked() {
                    actions.export = Some(mid);
                }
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
fn follow_look(app: &App, ctx: &egui::Context) -> Option<(String, Color32, f32)> {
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
fn timeout_shown(app: &App, ctx: &egui::Context) -> f32 {
    let on = app.timed_out().is_some();
    let shown = ctx.animate_bool_with_time(egui::Id::unique("timeout-look"), on, 0.25);
    if shown > 0.0 {
        ctx.request_repaint();
    }
    shown
}

/// In timeout (`app/timeout.rs`): a red frame around the window and "TIMEOUT" with the
/// seconds left in the middle (the strip at the bottom breathes red, `draw_bottom`).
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

/// Teammates' cursors on the board, with their names.
fn draw_cursors(app: &App, ctx: &egui::Context) {
    let Some(on) = app.online_here() else { return };
    if on.peers.is_empty() {
        return;
    }
    let ppp = ctx.pixels_per_point() as f64;
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("peer-cursors")));
    let screen = ctx.content_rect();
    for p in on.peers.values() {
        if p.cursor.is_none() {
            continue;
        }
        let at = pt(app.camera.world_to_screen(p.shown), ppp);
        if !screen.expand(40.0).contains(at) {
            continue;
        }
        crate::prefs::paint_cursor(&painter, at, &p.name, p.color, crate::prefs::skin(p.skin.as_deref()));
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

/// People in the online bar; more are only counted.
const SHOWN_PEERS: usize = 10;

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

/// Beside the File button while the showing board is online: state, who's here, and its actions.
/// Under it when the window is too narrow for the bar and some tabs.
fn draw_online_bar(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    use crate::app::Link;
    let Some(on) = app.online_here() else {
        app.online_bar = (0.0, true);
        return;
    };
    let tex = backdrop(app, true);
    let time = ctx.input(|i| i.time) as f32;
    let live = on.link == Link::Live;
    let waiting = on.auto && !live;
    let server_off = waiting && on.local && !app.studios.iter().any(|s| s.local && s.live());
    let copy = |what: &str| match on.changes {
        0 => what.to_string(),
        1 => format!("{what} · 1 change"),
        n => format!("{what} · {n} changes"),
    };
    let (dot, label) = if live {
        (theme::LILAC, "Live".to_string())
    } else if server_off {
        (theme::GREY, copy("Server is off"))
    } else if waiting {
        ctx.request_repaint();
        let t = if on.ever_live { copy("Reconnecting…") } else { copy("Connecting…") };
        (theme::LILAC.gamma_multiply(0.45 + 0.4 * (time * 3.0).sin().abs()), t)
    } else {
        (theme::GREY, copy("Offline copy"))
    };
    let reason = match &on.link {
        Link::Offline(r) => Some(r.clone()),
        _ => None,
    };
    // Not by choice: say why without hovering.
    let why = reason.clone().filter(|_| !on.auto && !on.by_choice);
    let now = std::time::Instant::now();
    let peers: Vec<(u32, String, Color32, bool)> =
        on.peers.iter().map(|(id, p)| (*id, p.name.clone(), p.color, p.timeout_until.is_some_and(|t| t > now))).collect();
    let host = on.local; // (only the host can give a timeout)
    let right_alt = app.right_alt && host;
    let old_copy = on.old_copy();
    let following = app.follow.as_ref().map(|f| f.peer);
    let link = live.then(|| (on.addr.clone(), on.code.clone()));

    let beside = app.file_panel_right + 12.0;
    let fits = beside + app.online_bar.0 + TABS_LEAST < ctx.content_rect().width();
    let at = if fits { Pos2::new(beside, 30.0) } else { Pos2::new(29.0, 82.0) };
    let area = egui::Area::new(egui::Id::unique("online-bar")).fixed_pos(at).show(ctx, |ui| {
        ui.set_max_width(1000.0); // areas start from last frame's size; don't wrap
        let bg = ui.painter().add(egui::Shape::Noop);
        let frame = egui::Frame::NONE.inner_margin(egui::Margin { left: 14, right: 6, top: 6, bottom: 6 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
            ui.horizontal(|ui| {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(10.0, 28.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
                let state = ui.label(egui::RichText::new(label).font(theme::rubik(14.0)).color(theme::WHITE));
                if let Some(r) = &reason {
                    resp.on_hover_text(r.as_str());
                    state.on_hover_text(r.as_str());
                }
                if let Some(w) = &why {
                    ui.label(egui::RichText::new(w.as_str()).font(theme::rubik(13.0)).color(theme::GREY));
                }
                if !peers.is_empty() {
                    ui.add_space(4.0);
                    for (id, name, color, timed_out) in peers.iter().take(SHOWN_PEERS) {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::click());
                        let t = hover_t(ctx, &resp);
                        let followed = following == Some(*id);
                        let ring = if followed { 1.0 } else { t };
                        if *timed_out {
                            ui.painter().circle_stroke(r.center(), 13.0, Stroke::new(2.0, theme::TIMEOUT_RED));
                            ctx.request_repaint_after(std::time::Duration::from_millis(500)); // (to take it off)
                        } else if ring > 0.0 {
                            let c = if right_alt { theme::TIMEOUT_RED } else { Color32::WHITE };
                            ui.painter().circle_stroke(r.center(), 12.5, Stroke::new(1.5, c.gamma_multiply(ring)));
                        }
                        ui.painter().circle_filled(r.center(), 11.0, *color);
                        let initial: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::rubik(12.0), ink_on(*color));
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let tip = if *timed_out {
                            format!("{name} is in timeout")
                        } else if followed {
                            format!("Stop following {name}")
                        } else {
                            let mut tip = format!("{name}: click to follow them and see what they see");
                            if host {
                                tip += &format!("\nRight Alt + click: timeout ({} s)", crate::online::proto::TIMEOUT_SECS);
                            }
                            tip
                        };
                        if resp.on_hover_text(tip).clicked() {
                            if right_alt {
                                actions.timeout_peer = Some(*id);
                            } else {
                                actions.go_to_peer = Some(*id);
                            }
                        }
                    }
                    if peers.len() > SHOWN_PEERS {
                        ui.label(egui::RichText::new(format!("+{}", peers.len() - SHOWN_PEERS)).font(theme::rubik(13.0)).color(theme::GREY));
                    }
                }
                ui.add_space(4.0);
                if live || waiting {
                    if server_off && bar_button(ui, "Start server", true).clicked() {
                        actions.start_server = true;
                    }
                    if let Some((addr, code)) = &link
                        && bar_button(ui, "Copy link", false).on_hover_text("The studio link: teammates paste it once").clicked()
                    {
                        actions.copy_link = Some(app.studio_link(addr, code));
                    }
                    if bar_button(ui, "Disconnect", false)
                        .on_hover_text("Keep working on your own copy; push your changes to the live board later")
                        .clicked()
                    {
                        actions.leave_online = true;
                    }
                } else {
                    if !old_copy
                        && bar_button(ui, "Push update to main", true)
                            .on_hover_text("Connect again and add your changes to the live board")
                            .clicked()
                    {
                        actions.push_online = true;
                    }
                    if bar_button(ui, "Save local copy", false)
                        .on_hover_text("Save your version as a normal .elmb board (nothing goes to the server)")
                        .clicked()
                    {
                        actions.save_local_copy = true;
                    }
                }
            });
        });
        ui.painter().set(bg, glass(ctx, &tex, frame.response.rect, 12.0, theme::FILE_PANEL));
    });
    app.online_bar = (area.response.rect.width(), fits);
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
        ui.label(egui::RichText::new("Join a studio").font(theme::rubik(18.0)).color(theme::WHITE));
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Studio link (from the host, you need it once)").font(theme::rubik(13.0)).color(theme::GREY));
        let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .font(theme::rubik(15.0))
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(10, 8)),
            )
        };
        let invite = field(ui, &mut d.link, "elmntl://...");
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
            if bar_button(ui, "Join", true).clicked() || enter {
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

    /// Real mouse input on the tabs, without a window.
    struct Clicks {
        ctx: egui::Context,
        time: f64,
        tabs: Vec<TabInfo>,
        drag: Option<TabDrag>,
        clicked: Option<usize>,
    }

    impl Clicks {
        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 0.02;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut actions = UiActions::default();
            let mut out = self.ctx.run_ui(raw, |ui| {
                let names: Vec<String> = self.tabs.iter().map(|t| t.name.clone()).collect();
                let widths = vec![100.0; names.len()];
                let shown: Vec<usize> = (0..names.len()).collect();
                let x = ui.ctx().load_texture("x", egui::ColorImage::example(), Default::default());
                egui::Area::new(egui::Id::unique("tabs")).fixed_pos(Pos2::new(50.0, 20.0)).show(ui.ctx(), |ui| {
                    let strip = Strip { tabs: &self.tabs, names: &names, widths: &widths, shown: &shown, x_tex: &x };
                    tab_strip(ui, strip, &mut self.drag, &mut actions);
                });
            });
            out.textures_delta.clear();
            self.clicked = self.clicked.or(actions.switch_tab);
            if let Some((from, to)) = actions.move_tab {
                let t = self.tabs.remove(from);
                self.tabs.insert(to, t);
                (0..).zip(&mut self.tabs).for_each(|(i, t)| t.slot = i);
            }
        }

        fn button(&mut self, x: f32, pressed: bool) {
            let pos = Pos2::new(x, 40.0);
            self.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }

        fn drag(&mut self, from: f32, to: f32) {
            self.frame(vec![egui::Event::PointerMoved(Pos2::new(from, 40.0))]);
            self.button(from, true);
            for i in 1..=20 {
                self.frame(vec![egui::Event::PointerMoved(Pos2::new(from + (to - from) * i as f32 / 20.0, 40.0))]);
            }
            self.button(to, false);
            self.frame(vec![]);
            assert!(self.drag.is_none());
        }

        fn order(&self) -> String {
            self.tabs.iter().map(|t| t.name.as_str()).collect()
        }
    }

    #[test]
    fn tabs_are_dragged_like_in_a_browser() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let tab = |slot: usize, name: &str| TabInfo {
            slot,
            id: slot as u64 + 10,
            name: name.into(),
            dirty: false,
            active: slot == 0,
            saving: false,
            path: None,
            team: true,
        };
        let tabs = ["a", "b", "c", "d"].iter().enumerate().map(|(i, n)| tab(i, n)).collect();
        let mut ui = Clicks { ctx, time: 0.0, tabs, drag: None, clicked: None };
        for _ in 0..3 {
            ui.frame(vec![]);
        }
        // Tabs are 100 wide with 10 between them, from x = 50 on.
        ui.drag(80.0, 190.0);
        assert_eq!(ui.order(), "bacd");
        ui.drag(80.0, 900.0); // past the end
        assert_eq!(ui.order(), "acdb");
        ui.drag(410.0, 180.0);
        assert_eq!(ui.order(), "abcd");
        ui.drag(80.0, 100.0); // not far enough
        assert_eq!((ui.order(), ui.clicked), ("abcd".to_string(), None));
        // A click still switches.
        ui.button(190.0, true);
        ui.button(190.0, false);
        assert_eq!(ui.clicked, Some(1));
    }
}
