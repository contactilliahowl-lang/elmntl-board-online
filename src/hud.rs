//! The HUD of the "V2" design (docs/DESIGN-V2.md): menu and live bar top left, the toolbar with
//! its lists and one row above it, the tabs sidebar on the right, logo and zoom in the corners.
//! What's drawn over the board itself, and all windows, are in `ui`.

use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::app::{App, Link, TabInfo};
use crate::draw::Pen;
use crate::theme::{self, Glyph};
use crate::tools::Drag;
use crate::ui::{Backdrop, UiActions, backdrop, bar_button, cmd_label, elide, follow_look, galley, glass, hover_t, ink_on, rgb32, timeout_shown};
use crate::video::Tier;

/// Everything keeps this far from the window's edges.
const EDGE: f32 = 15.0;
/// The toolbar, and how much of the window's bottom it takes.
const BAR_H: f32 = 40.0;
pub const DOCK_H: f32 = EDGE + BAR_H;
/// Top of the menu: what's below the menu button and the live bar.
pub const TOP_H: f32 = 68.0;

/// What the HUD remembers from frame to frame.
pub struct Hud {
    /// The open tool list (`GROUPS`), and the tool each group's button stands for.
    list: Option<usize>,
    last: [usize; GROUPS.len()],
    /// What the row above the toolbar shows.
    row: Option<Row>,
    /// Top edge of what's at the bottom centre now (toolbar, its row, an open list).
    top: f32,
    /// The tabs sidebar: open, and how far (0..1).
    side_open: bool,
    side: f32,
    /// The tabs it last showed (`tabs_key`).
    side_tabs: (usize, u64),
    /// The open submenu, and when the mouse was last on it or on its row.
    sub: Option<(Sub, f64)>,
    /// The menu's height at full size, as last drawn (`menu_fit`).
    menu_h: f32,
    /// Right edge of the menu button / live bar.
    pub top_left: f32,
}

impl Hud {
    pub fn new() -> Hud {
        Hud { list: None, last: [0, 2, 1], row: None, top: 0.0, side_open: false, side: 0.0, side_tabs: (0, 0), sub: None, menu_h: 0.0, top_left: 60.0 }
    }
}

fn panel(ctx: &egui::Context, tex: &Backdrop, rect: Rect, radius: f32) -> egui::Shape {
    glass(ctx, tex, rect, radius, theme::PANEL)
}

// ---------------------------------------------------------------------------
// Top left: menu and live bar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sub {
    File,
    Studio,
    Recent,
}

const ROW_H: f32 = 24.0;
const MENU_W: f32 = 313.0;
const SUB_W: f32 = 183.0;
/// "Show all": the list of every recent board, and how many the menu itself shows.
const RECENT_W: f32 = 420.0;
const RECENT_SHOWN: usize = 6;
const MENU_TEXT: f32 = 11.2;
/// The submenu stays this long while the mouse crosses other rows on its way there.
const SUB_STAYS: f64 = 0.3;

/// The menu always shows every row, never a scrollbar: with more than the window has room for, all
/// of it gets smaller. `full`: its height at full size, `room`: what there is.
fn menu_fit(full: f32, room: f32) -> f32 {
    if full > room { (room / full).max(0.1) } else { 1.0 }
}

/// Set the size of the rows that follow: `menu_row`, `menu_title` and `menu_line` go by it.
fn menu_rows(ui: &mut egui::Ui, fit: f32) {
    let s = ui.spacing_mut();
    s.item_spacing = Vec2::new(0.0, 4.0 * fit);
    s.interact_size.y = ROW_H * fit;
}

/// One row of the menu: text left, grey text right. `sub`: it has a submenu (which is open).
fn menu_row(ui: &mut egui::Ui, left: &str, right: &str, dim: bool, sub: Option<bool>) -> egui::Response {
    let ctx = ui.ctx().clone();
    let row_h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), egui::Sense::click());
    let hot = if sub == Some(true) { 1.0 } else { hover_t(&ctx, &resp) };
    let p = ui.painter();
    if hot > 0.0 {
        p.rect_filled(rect, 4.0, theme::BUTTON_FILL.gamma_multiply(hot));
    }
    let font = theme::rubik(MENU_TEXT * row_h / ROW_H);
    let room = rect.width() - 16.0;
    let mut name_room = room;
    if !right.is_empty() {
        let g = galley(&ctx, elide(&ctx, right, font.clone(), room * 0.6), font.clone(), theme::DARK_GREY);
        name_room -= g.size().x + 10.0;
        p.galley(Pos2::new(rect.right() - 8.0 - g.size().x, rect.center().y - g.size().y * 0.5), g, theme::DARK_GREY);
    }
    let color = theme::lerp_color(if dim { theme::GREY } else { theme::WHITE }, Color32::WHITE, hot);
    let g = galley(&ctx, elide(&ctx, left, font.clone(), name_room), font, color);
    p.galley(Pos2::new(rect.left() + 8.0, rect.center().y - g.size().y * 0.5), g, color);
    if sub.is_some() {
        let c = Pos2::new(rect.right() - 11.0, rect.center().y);
        p.add(egui::Shape::line(vec![c + Vec2::new(-2.5, -3.5), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.5, 3.5)], Stroke::new(1.0, color)));
    }
    resp
}

/// A recent board: a click opens it, a right-click shows it in its folder. True: close the menu.
fn recent_row(ui: &mut egui::Ui, path: &std::path::Path, actions: &mut UiActions) -> bool {
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = path.parent().map(|f| short_folder(&f.display().to_string())).unwrap_or_default();
    let exists = path.is_file();
    let tip = if exists { format!("{}\nRight-click: show in its folder", path.display()) } else { format!("{} - not found", path.display()) };
    let resp = menu_row(ui, &name, &folder, !exists, None).on_hover_text(tip);
    if resp.clicked() {
        actions.open_recent = Some(path.to_path_buf());
        return true;
    }
    let show = resp.secondary_clicked() && exists;
    if show {
        crate::install::show_in_folder(path);
    }
    show
}

/// A section's name with a line after it.
fn menu_title(ui: &mut egui::Ui, text: &str) {
    let row_h = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), egui::Sense::hover());
    let p = ui.painter();
    p.text(rect.left_center(), Align2::LEFT_CENTER, text, theme::rubik(12.0 * row_h / ROW_H), theme::DARK_GREY);
    p.hline(rect.left() + 70.0..=rect.right(), rect.center().y, Stroke::new(1.0, theme::DARK_GREY));
}

/// Over a studio's boards: half as strong as the sections' lines.
fn menu_line(ui: &mut egui::Ui) {
    let height = 16.0 * ui.spacing().interact_size.y / ROW_H;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, theme::DARK_GREY.gamma_multiply(0.5)));
}

/// Top left: the button with three lines, and the menu under it.
pub fn draw_menu(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let tex = backdrop(app, true);
    let open = app.file_menu_open;
    let button = Rect::from_min_size(Pos2::new(EDGE, EDGE), Vec2::splat(45.0));
    egui::Area::new(egui::Id::unique("menu-button")).fixed_pos(button.min).show(ctx, |ui| {
        let (rect, mut resp) = ui.allocate_exact_size(button.size(), egui::Sense::click());
        let t = if open { 1.0 } else { hover_t(ctx, &resp) };
        let p = ui.painter();
        p.add(panel(ctx, &tex, rect, 6.0));
        p.rect_filled(rect, 6.0, theme::BUTTON_FILL.gamma_multiply(t));
        for y in [-8.5, 0.0, 8.5] {
            let line = Rect::from_center_size(rect.center() + Vec2::new(0.0, y), Vec2::new(25.0, 2.0));
            p.rect_filled(line, 0.0, theme::lerp_color(theme::GREY, theme::WHITE, t));
        }
        if !open {
            resp = resp.on_hover_text("Menu: files, studio, recent boards, settings");
        }
        if resp.clicked() {
            app.file_menu_open = !open;
        }
    });
    app.hud.top_left = button.right();
    let shown = ctx.animate_bool_with_time(egui::Id::unique("menu-fade"), open, 0.15);
    if !open {
        app.hud.sub = None;
    }
    if shown <= 0.0 {
        return;
    }

    let screen = ctx.content_rect();
    let time = ctx.input(|i| i.time);
    let sub = app.hud.sub.map(|s| s.0);
    let mut hovered_sub: Option<Sub> = None;
    let mut sub_row: Option<Rect> = None;
    let mut close = false;
    let offline = app.online_here().is_none();
    let fit = menu_fit(app.hud.menu_h, screen.bottom() - EDGE - TOP_H - 30.0);
    let area = egui::Area::new(egui::Id::unique("menu"))
        .fixed_pos(Pos2::new(EDGE, TOP_H))
        .constrain(false)
        .order(egui::Order::Foreground)
        .interactable(open) // (fading out: just a picture)
        .show(ctx, |ui| {
            ui.multiply_opacity(shown);
            ui.set_width(MENU_W);
            let bg = ui.painter().add(egui::Shape::Noop);
            let frame = egui::Frame::NONE.inner_margin(egui::Margin::same(15)).show(ui, |ui| {
                menu_rows(ui, fit);
                let top = ui.cursor().top();
                ui.set_width(MENU_W - 30.0);
                let mut parent = |ui: &mut egui::Ui, label: &str, which: Sub| {
                    let resp = menu_row(ui, label, "", false, Some(sub == Some(which)));
                    if resp.hovered() || resp.clicked() {
                        hovered_sub = Some(which);
                    }
                    if sub == Some(which) {
                        sub_row = Some(resp.rect);
                    }
                };
                if menu_row(ui, "New Project", "", false, None).on_hover_text(format!("{}+N", cmd_label())).clicked() {
                    actions.new_board = true;
                    close = true;
                }
                parent(ui, "File", Sub::File);

                menu_title(ui, "App");
                if menu_row(ui, "Settings", "", false, None).on_hover_text("Splash screen, smooth movement, your name, color and cursor").clicked() {
                    actions.prefs = true;
                    close = true;
                }
                if !crate::grab::installed()
                    && menu_row(ui, "Download Chrome extension", "", false, None)
                        .on_hover_text("Optional: buttons to save media while you browse, and to send Behance media to the board.\nPasting post links onto a board works without it")
                        .clicked()
                {
                    actions.get_extension = true;
                    close = true;
                }
                if menu_row(ui, app.updater.ask_label(), concat!("V", env!("CARGO_PKG_VERSION")), false, None).clicked() {
                    actions.check_updates = true; // (the menu stays: the answer shows right here)
                }

                menu_title(ui, "Studio");
                if offline && menu_row(ui, "Share this file", "", false, None).on_hover_text(SHARE_TIP).clicked() {
                    actions.share_online = true;
                    close = true;
                }
                parent(ui, "Studio", Sub::Studio);
                close |= studio_boards(app, ui, actions);

                menu_title(ui, "Recent");
                for path in app.recent.iter().take(RECENT_SHOWN) {
                    close |= recent_row(ui, path, actions);
                }
                if app.recent.len() > RECENT_SHOWN {
                    parent(ui, "Show all", Sub::Recent);
                }
                if app.recent.is_empty() {
                    menu_row(ui, "No recent boards yet", "", true, None);
                } else if menu_row(ui, "Clear recents", "", true, None).on_hover_text("Only the list: no board is deleted").clicked() {
                    actions.clear_recent = true;
                }
                // (Without the gap under the last row.)
                ui.min_rect().bottom() - top
            });
            ui.painter().set(bg, panel(ctx, &tex, frame.response.rect, 10.0));
            frame.inner / fit
        });
    let menu_rect = area.response.rect;
    if (area.inner - app.hud.menu_h).abs() > 0.5 {
        app.hud.menu_h = area.inner;
        ctx.request_repaint();
    }

    // The submenu, right beside its row.
    let mut sub_rect = Rect::NOTHING;
    if let (Some(which), Some(row)) = (sub, sub_row) {
        let (picked, rect) = draw_submenu(app, ctx, &tex, which, row, shown, actions);
        close |= picked;
        sub_rect = rect;
    }
    if !open {
        return;
    }
    let (pressed, pos, esc) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos(), i.key_pressed(egui::Key::Escape)));
    if let Some(which) = hovered_sub {
        app.hud.sub = Some((which, time));
    } else if let Some((which, since)) = app.hud.sub {
        if pos.is_none_or(|p| !menu_rect.contains(p)) {
            app.hud.sub = Some((which, time));
        } else if time - since > SUB_STAYS {
            app.hud.sub = None;
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64(SUB_STAYS));
        }
    }
    // Closed by Esc, a pick, or a click anywhere else.
    let outside = pos.is_some_and(|p| !menu_rect.contains(p) && !sub_rect.contains(p) && !button.contains(p)) && !egui::Popup::is_any_open(ctx);
    if close || esc || (pressed && outside) {
        app.file_menu_open = false;
    }
}

const SHARE_TIP: &str = "Teammates with your studio link can open this board and work on it live";

/// The boards of the studios, with who's on them. True: close the menu.
fn studio_boards(app: &App, ui: &mut egui::Ui, actions: &mut UiActions) -> bool {
    let mut close = false;
    for (i, st) in app.studios.iter().enumerate() {
        menu_line(ui);
        let mut rows = Vec::new();
        // Its name only when there's something to say, or more than one.
        if !st.live() || app.studios.len() > 1 {
            let state = match &st.link {
                Link::Live => "",
                _ if st.refused => "not connected",
                _ if st.local => "server is off",
                _ => "connecting…",
            };
            let resp = menu_row(ui, if st.local { "Studio boards (this PC)" } else { "Studio boards" }, state, true, None);
            if st.local {
                let tip = if st.live() { "Click to open the board server's window" } else { "Click to start the board server" };
                if resp.on_hover_text(tip).clicked() {
                    actions.start_server = true;
                    close = true;
                }
            } else {
                let why = if let Link::Offline(r) = &st.link { format!("{r}\n") } else { String::new() };
                rows.push(resp.on_hover_text(format!("{why}Right-click: remove this studio from the menu")));
            }
        }
        if st.live() && st.boards.is_empty() {
            rows.push(menu_row(ui, "No shared boards yet", "", true, None));
        }
        for b in &st.boards {
            let people = match b.people.len() {
                0 => String::new(),
                1..=2 => b.people.join(", "),
                n => format!("{}, {} +{}", b.people[0], b.people[1], n - 2),
            };
            let mut tip = format!("{} files", b.files);
            if !b.people.is_empty() {
                tip += &format!(". Here now: {}", b.people.join(", "));
            }
            if !st.local {
                tip += "\nRight-click: remove this studio from the menu";
            }
            let resp = menu_row(ui, &b.name, &people, false, None).on_hover_text(tip);
            if resp.clicked() {
                actions.open_live = Some(b.id.clone());
                close = true;
            }
            rows.push(resp);
        }
        for resp in rows.iter().filter(|_| !st.local) {
            resp.context_menu(|ui| {
                if ui.button("Remove studio").clicked() {
                    actions.forget_studio = Some(i);
                    ui.close();
                }
            });
        }
    }
    close
}

/// File or Studio, level with its row in the menu. Returns (something was picked, where it is).
fn draw_submenu(app: &App, ctx: &egui::Context, tex: &Backdrop, which: Sub, row: Rect, shown: f32, actions: &mut UiActions) -> (bool, Rect) {
    let id = egui::Id::unique(("submenu", which as u8));
    let screen = ctx.content_rect();
    let left = EDGE + MENU_W + 9.0;
    let (width, fit, height) = if which == Sub::Recent {
        let full = (app.recent.len() + 1) as f32 * (ROW_H + 4.0) - 4.0;
        let fit = menu_fit(full, screen.height() - 2.0 * EDGE - 30.0);
        (RECENT_W.min(screen.right() - EDGE - left).max(SUB_W), fit, full * fit + 30.0)
    } else {
        (SUB_W, 1.0, ctx.memory(|m| m.area_rect(id)).map_or(170.0, |r| r.height()))
    };
    let y = (row.top() - 15.0).min(screen.bottom() - height - EDGE).max(EDGE);
    let cmd = cmd_label();
    let mut close = false;
    let on = app.online_here();
    let area = egui::Area::new(id).fixed_pos(Pos2::new(left, y)).constrain(false).order(egui::Order::Foreground).show(ctx, |ui| {
        ui.multiply_opacity(shown);
        ui.set_width(width);
        let bg = ui.painter().add(egui::Shape::Noop);
        let frame = egui::Frame::NONE.inner_margin(egui::Margin::same(15)).show(ui, |ui| {
            menu_rows(ui, fit);
            let mut item = |ui: &mut egui::Ui, label: &str, tip: String, dim: bool| {
                let picked = menu_row(ui, label, "", dim, None).on_hover_text(tip).clicked() && !dim;
                close |= picked;
                picked
            };
            match which {
                Sub::File => {
                    menu_title(ui, "File");
                    actions.open |= item(ui, "Open file", format!("{cmd}+O"), false);
                    actions.save |= item(ui, "Save file", format!("{cmd}+S"), false);
                    // (The same thing. Online it's how you get a file of your own.)
                    if on.is_some() {
                        let tip = format!("{cmd}+Shift+S\nA normal .elmb file on this PC, nothing goes to the server");
                        actions.save_local_copy |= item(ui, "Save local copy", tip, false);
                    } else {
                        actions.save_as |= item(ui, "Save as copy", format!("{cmd}+Shift+S"), false);
                        actions.share_online |= item(ui, "Share this file", SHARE_TIP.into(), false);
                    }
                }
                Sub::Recent => {
                    menu_title(ui, "Recent");
                    for path in &app.recent {
                        close |= recent_row(ui, path, actions);
                    }
                }
                Sub::Studio => {
                    menu_title(ui, "Studio");
                    actions.join_dialog |= item(ui, "Join studio space", "Paste a studio link once: its boards show up in this menu".into(), false);
                    let (label, tip) = match app.studios.iter().find(|s| s.local) {
                        None => ("Create studio space", "Your own board server on this PC, for boards your team works on live"),
                        Some(s) if s.live() => ("Open my studio space", "The board server's window on this PC"),
                        Some(_) => ("Start my studio space", "Starts the board server on this PC"),
                    };
                    actions.start_server |= item(ui, label, tip.into(), false);
                    // The studio of the showing board, else this PC's, else the first one that's there.
                    let link = on.filter(|o| o.link == Link::Live).map(|o| (&o.addr, &o.code)).or_else(|| {
                        let live = || app.studios.iter().filter(|s| s.live());
                        live().find(|s| s.local).or_else(|| live().next()).map(|s| (&s.addr, &s.code))
                    });
                    let tip = if link.is_some() { "Copies the studio link: teammates paste it once" } else { "Join or create a studio first" };
                    if item(ui, "Give invite link", tip.into(), link.is_none())
                        && let Some((addr, code)) = link
                    {
                        actions.copy_link = Some(app.studio_link(addr, code));
                    }
                }
            }
        });
        ui.painter().set(bg, panel(ctx, tex, frame.response.rect, 10.0));
    });
    (close, area.response.rect)
}

/// Last two folder names (e.g. "ELMNTL_WORKS\Boards") so long paths don't stretch the menu.
fn short_folder(folder: &str) -> String {
    let parts: Vec<&str> = folder.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 2 { folder.to_string() } else { format!("...\\{}", parts[parts.len() - 2..].join("\\")) }
}

/// People in the live bar; more are only counted.
const SHOWN_PEERS: usize = 10;

/// Beside the menu button while the showing board is online: state, who's here, and what to do
/// when it isn't live.
pub fn draw_live_bar(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let Some(on) = app.online_here() else { return };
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
        (theme::LIVE, "Live".to_string())
    } else if server_off {
        (theme::GREY, copy("Server is off"))
    } else if waiting {
        ctx.request_repaint();
        let t = if on.ever_live { copy("Reconnecting…") } else { copy("Connecting…") };
        (theme::LIVE.gamma_multiply(0.45 + 0.4 * (time * 3.0).sin().abs()), t)
    } else {
        (theme::GREY, copy("Offline copy"))
    };
    let reason = if let Link::Offline(r) = &on.link { Some(r.clone()) } else { None };
    // Not by choice: say why without hovering.
    let why = reason.clone().filter(|_| !on.auto && !on.by_choice);
    let now = std::time::Instant::now();
    let host = on.local; // (only the host can give a timeout)
    let right_alt = app.right_alt && host;
    let following = app.follow.as_ref().map(|f| f.peer);

    let area = egui::Area::new(egui::Id::unique("live-bar")).fixed_pos(Pos2::new(67.0, EDGE)).show(ctx, |ui| {
        ui.set_max_width(1000.0); // areas start from last frame's size; don't wrap
        let bg = ui.painter().add(egui::Shape::Noop);
        let frame = egui::Frame::NONE.inner_margin(egui::Margin { left: 15, right: 15, top: 0, bottom: 0 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                ui.set_height(45.0);
                let (r, resp) = ui.allocate_exact_size(Vec2::new(9.0, 45.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.5, dot);
                ui.add_space(6.0);
                let state = ui.label(egui::RichText::new(label).font(theme::rubik(15.0)).color(theme::WHITE));
                if let Some(r) = &reason {
                    resp.on_hover_text(r.as_str());
                    state.on_hover_text(r.as_str());
                }
                if let Some(w) = &why {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(w.as_str()).font(theme::rubik(13.0)).color(theme::GREY));
                }
                if !on.peers.is_empty() {
                    ui.add_space(10.0);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(4.0, 26.0), egui::Sense::hover());
                    for x in [r.left() + 0.5, r.right() - 0.5] {
                        ui.painter().vline(x, r.y_range(), Stroke::new(1.0, theme::DARK_GREY));
                    }
                    ui.add_space(10.0);
                    for (i, (id, p)) in on.peers.iter().take(SHOWN_PEERS).enumerate() {
                        if i > 0 {
                            ui.add_space(5.0);
                        }
                        let timed_out = p.timeout_until.is_some_and(|t| t > now);
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(27.0), egui::Sense::click());
                        let followed = following == Some(*id);
                        let ring = if followed { 1.0 } else { hover_t(ctx, &resp) };
                        ui.painter().circle_filled(r.center(), 13.5, p.color);
                        if timed_out {
                            ui.painter().circle_stroke(r.center(), 15.0, Stroke::new(2.0, theme::TIMEOUT_RED));
                            ctx.request_repaint_after(Duration::from_millis(500)); // (to take it off)
                        } else if ring > 0.0 {
                            let c = if right_alt { theme::TIMEOUT_RED } else { Color32::WHITE };
                            ui.painter().circle_stroke(r.center(), 14.5, Stroke::new(1.5, c.gamma_multiply(ring)));
                        }
                        let initial: String = p.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::rubik(13.0), ink_on(p.color));
                        let name = &p.name;
                        let tip = if timed_out {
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
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked() {
                            if right_alt {
                                actions.timeout_peer = Some(*id);
                            } else {
                                actions.go_to_peer = Some(*id);
                            }
                        }
                    }
                    if on.peers.len() > SHOWN_PEERS {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(format!("+{}", on.peers.len() - SHOWN_PEERS)).font(theme::rubik(13.0)).color(theme::GREY));
                    }
                }
                if server_off {
                    ui.add_space(12.0);
                    actions.start_server |= bar_button(ui, "Start server", true).clicked();
                } else if !live && !waiting && !on.old_copy() {
                    ui.add_space(12.0);
                    let push = bar_button(ui, "Push update to main", true).on_hover_text("Connect again and add your changes to the live board");
                    actions.push_online |= push.clicked();
                }
            });
        });
        ui.painter().set(bg, panel(ctx, &tex, frame.response.rect, 6.0));
    });
    app.hud.top_left = area.response.rect.right();
}

// ---------------------------------------------------------------------------
// Bottom: glow, logo, zoom
// ---------------------------------------------------------------------------

/// One full breath of the purple download glow (half up, half down).
const BREATH_SECS: f32 = 2.5;
/// One breath of the red timeout strip.
const TIMEOUT_BREATH: f32 = 1.6;

/// Under everything else of the HUD: a soft dark glow behind the toolbar. While downloading the
/// whole bottom glows purple, in a timeout red.
pub fn draw_glow(app: &mut App, ctx: &egui::Context) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    let strip = Rect::from_min_max(Pos2::new(screen.left(), screen.bottom() - theme::STRIP_H), screen.max);
    let purple = if let Some(t0) = app.grab.busy_since {
        (t0.elapsed().as_secs_f32() / 0.6).min(1.0)
    } else if let Some(t0) = app.grab.idle_since {
        1.0 - (t0.elapsed().as_secs_f32() / 0.9).min(1.0)
    } else {
        0.0
    };
    let time = ctx.input(|i| i.time) as f32;
    let wave = |secs: f32| (time / secs * std::f32::consts::TAU).cos();
    let mut layers: Vec<Vec<(f32, Color32)>> = Vec::new();
    let mut lay = |stops: &[(f32, Color32)], on: f32| {
        let stops: Vec<_> = stops.iter().map(|&(t, c)| (t, c.gamma_multiply(on))).collect();
        theme::vgradient(&painter, strip, &stops);
        layers.push(stops);
    };
    if purple > 0.0 {
        lay(&theme::STRIP_DOWNLOADING, purple);
        lay(&theme::STRIP_PURPLE, purple * (0.775 + 0.225 * wave(BREATH_SECS))); // (55..100 %)
        ctx.request_repaint(); // fading / breathing
    }
    let red = timeout_shown(app, ctx);
    if red > 0.0 {
        lay(&theme::STRIP_RED, red * (0.7 + 0.3 * wave(TIMEOUT_BREATH)));
    }
    app.strip = (strip, layers);
    theme::half_glow(&painter, Pos2::new(screen.center().x, screen.bottom()), Vec2::new(298.0, 108.0), theme::DOCK_GLOW);
}

/// Logo bottom left, zoom bottom right (beside the open tabs).
pub fn draw_corners(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let logo = theme::Icons::get(&mut app.icons, ctx).logo.clone();
    // (Not under the toolbar when the window is narrow.)
    if ctx.content_rect().center().x - 130.0 > EDGE + theme::LOGO_SIZE.x {
        egui::Area::new(egui::Id::unique("logo")).anchor(Align2::LEFT_BOTTOM, [EDGE, -EDGE]).interactable(false).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(theme::LOGO_SIZE, egui::Sense::hover());
            theme::paint_icon(ui.painter(), &logo, r, Color32::WHITE);
        });
    }

    let tex = backdrop(app, true);
    egui::Area::new(egui::Id::unique("zoom")).anchor(Align2::RIGHT_BOTTOM, [-EDGE - SIDE_W * app.hud.side, -EDGE]).show(ctx, |ui| {
        let font = theme::rubik(11.5);
        let num = galley(ctx, format!("{:.0}", app.camera.zoom * 100.0), font.clone(), theme::WHITE);
        let pct = galley(ctx, "%", font, theme::GREY);
        // (Wide enough for four digits: the biggest zoom is 6400 %.)
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(63.0, 25.0), egui::Sense::click());
        let p = ui.painter();
        let radius = rect.height() * 0.5;
        p.add(glass(ctx, &tex, rect, radius, theme::ZOOM_FILL));
        // rgba(155,170,190,0.11) at the bottom (0.25 hovered) to nearly clear at the top.
        let glow = (28.0 + 36.0 * hover_t(ctx, &resp)).round() as u8;
        theme::rounded_vgradient(p, rect, radius, Color32::from_black_alpha(3), Color32::from_rgba_unmultiplied(155, 170, 190, glow));
        p.rect_stroke(rect, radius, Stroke::new(1.0, theme::ZOOM_BORDER), StrokeKind::Inside);
        let (nw, pw) = (num.size(), pct.size());
        let x = rect.center().x - (nw.x + 2.0 + pw.x) * 0.5;
        p.galley(Pos2::new(x, rect.center().y - nw.y * 0.5), num, theme::WHITE);
        p.galley(Pos2::new(x + nw.x + 2.0, rect.center().y - pw.y * 0.5), pct, theme::GREY);

        let mut tip = format!("Zoom · click to fit (F) · 0 = 100%\n{} items", app.board.len());
        if !app.selection.is_empty() {
            tip.push_str(&format!(" ({} selected)", app.selection.len()));
        }
        tip.push_str(&format!("\n{:.0} fps (capped at {:.0}) · slowest frame {:.0} ms", app.fps, crate::app::MAX_FPS, app.worst_ms));
        if resp.on_hover_text(tip).clicked() {
            actions.fit = true;
        }
    });
}

// ---------------------------------------------------------------------------
// Bottom centre: the toolbar, its lists, the row above it
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    Select,
    Frame,
    Pencil,
    Eraser,
    Arrow,
    Circle,
    Square,
    Note,
    Comment,
}

/// The tools behind one button each, with a list.
const GROUPS: [&[Tool]; 3] = [&[Tool::Pencil, Tool::Eraser], &[Tool::Arrow, Tool::Circle, Tool::Square], &[Tool::Note, Tool::Comment]];

/// The list of the frame's formats, after those of `GROUPS`.
const FORMATS: usize = GROUPS.len();

impl Tool {
    fn now(app: &App) -> Tool {
        match app.tool.pen {
            Some(Pen::Draw) => Tool::Pencil,
            Some(Pen::Erase) => Tool::Eraser,
            Some(Pen::Arrow) => Tool::Arrow,
            Some(Pen::Ellipse) => Tool::Circle,
            Some(Pen::Rect) => Tool::Square,
            None if app.tool.frame => Tool::Frame,
            None if app.tool.note => Tool::Note,
            None if app.tool.comment => Tool::Comment,
            None => Tool::Select,
        }
    }

    fn pick(self, app: &mut App) {
        match self {
            Tool::Select => app.select_tool(),
            Tool::Frame => app.set_frame_tool(true),
            Tool::Pencil => app.set_pen(Some(Pen::Draw)),
            Tool::Eraser => app.set_pen(Some(Pen::Erase)),
            Tool::Arrow => app.set_pen(Some(Pen::Arrow)),
            Tool::Circle => app.set_pen(Some(Pen::Ellipse)),
            Tool::Square => app.set_pen(Some(Pen::Rect)),
            Tool::Note => app.set_note_tool(),
            Tool::Comment => app.set_comment_tool(true),
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Tool::Select => Glyph::Select,
            Tool::Frame => Glyph::Frame,
            Tool::Pencil => Glyph::Pen,
            Tool::Eraser => Glyph::Eraser,
            Tool::Arrow => Glyph::Arrow,
            Tool::Circle => Glyph::Circle,
            Tool::Square => Glyph::Square,
            Tool::Note => Glyph::Note,
            Tool::Comment => Glyph::Comment,
        }
    }

    /// Name, key, and what else there is to know.
    fn text(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Tool::Select => ("Select", "V", "Select and move things"),
            Tool::Frame => ("Frame", "R", "Shift+click places several"),
            Tool::Pencil => ("Pencil", "B", "Ctrl+scroll = size, Shift = straight line, Alt+click = pick a colour"),
            Tool::Eraser => ("Eraser", "E", "Takes away whole lines. Ctrl+scroll = size"),
            Tool::Arrow => ("Arrow", "L", "Ctrl+scroll = thickness, Shift = straight"),
            Tool::Circle => ("Circle", "O", "Shift = perfectly round"),
            Tool::Square => ("Square", "Shift+R", "Ctrl+scroll = rounder corners, Shift = equal sides"),
            Tool::Note => ("Text note", "T", "Click where it goes and type"),
            Tool::Comment => ("Comment", "C", "Drag a box over what it's about"),
        }
    }

    fn tip(self, app: &App) -> String {
        let (name, key, more) = self.text();
        if self == Tool::Frame {
            return format!("{name} {} ({key})\n{more}", app.frame_format().0);
        }
        format!("{name} ({key})\n{more}")
    }
}

/// What the row above the toolbar shows: one thing at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    /// The pen's colours and size.
    Pen,
    Align,
    /// The thickness of the arrow being edited.
    Arrow,
}

/// Aligning wins: choosing a pen drops the selection, so what's selected now was picked later.
/// An open list takes the row's place.
fn row_wanted(list_open: bool, can_align: bool, arrow: bool, pen_draws: bool) -> Option<Row> {
    match (list_open, can_align, arrow, pen_draws) {
        (true, ..) => None,
        (_, true, ..) => Some(Row::Align),
        (_, _, true, _) => Some(Row::Arrow),
        (.., true) => Some(Row::Pen),
        _ => None,
    }
}

/// The purple of the tool in use fades in, and out on the one before it, over this long.
const LIT_SECS: f32 = 0.25;

/// "Toolbar/item": 30 x 30, dark; under the mouse it glows at the edges, in use it's purple ("SELECTED TOOL").
fn item(ui: &mut egui::Ui, icons: &theme::ToolIcons, rect: Rect, name: &str, on: bool, tip: String, icon: impl FnOnce(&egui::Painter, Pos2, f32)) -> bool {
    let resp = ui.interact(rect, egui::Id::unique(("dock", name)), egui::Sense::click());
    // (The same curve both ways: switching back halfway doesn't jump.)
    let lit = ui.ctx().animate_bool_with_time_and_easing(resp.id.with("lit"), on, LIT_SECS, egui::emath::easing::cubic_in_out);
    let p = ui.painter();
    let grey = Color32::from_gray;
    let soft = 1.0 / ui.ctx().pixels_per_point();
    let t = hover_t(ui.ctx(), &resp) * (1.0 - lit);
    if lit < 1.0 {
        p.rect_filled(rect, theme::ITEM_RADIUS, theme::ITEM_FILL.gamma_multiply(1.0 - lit));
        if t > 0.0 {
            p.add(theme::rounded_fan(rect, theme::ITEM_RADIUS, soft, grey(0x1c).gamma_multiply(t), |_| grey(0x37).gamma_multiply(t)));
        }
    }
    if lit > 0.0 {
        icons.paint_lit(p, rect, lit);
    }
    icon(p, rect.center(), lit);
    resp.on_hover_text(tip).clicked()
}

/// Bottom centre: the toolbar, a tool list or the row above it, and the update pill beside it.
pub fn draw_dock(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let screen = ctx.content_rect();
    let tex = backdrop(app, true);
    let icons = theme::Icons::get(&mut app.icons, ctx).tools.clone();
    let ink = rgb32(app.prefs.pen_color);
    let now = Tool::now(app);
    for (g, tools) in GROUPS.iter().enumerate() {
        if let Some(i) = tools.iter().position(|t| *t == now) {
            app.hud.last[g] = i;
        }
    }
    let clips = app.video_stats.videos > 0;
    let width = 228.0 + if clips { 35.0 } else { 0.0 };
    let bar = Rect::from_min_size(Pos2::new((screen.center().x - width * 0.5).round(), screen.bottom() - DOCK_H), Vec2::new(width, BAR_H));
    let mut arrows = [Rect::NOTHING; GROUPS.len() + 1];
    egui::Area::new(egui::Id::unique("toolbar")).fixed_pos(bar.min).constrain(false).show(ctx, |ui| {
        ui.allocate_exact_size(bar.size(), egui::Sense::click());
        ui.painter().add(panel(ctx, &tex, bar, 10.0));
        let mut x = bar.left() + 5.0;
        let mut cell = |w: f32, gap: f32| {
            let r = Rect::from_min_size(Pos2::new(x, bar.top() + 5.0), Vec2::new(w, 30.0));
            x += w + gap;
            r
        };
        if clips {
            let playing = app.any_video_playing();
            if item(ui, &icons, cell(30.0, 5.0), "pause-all", false, clips_tip(app, playing), |p, c, _| play_icon(p, c, playing)) {
                actions.pause_all = Some(playing);
            }
        }
        let button = |ui: &mut egui::Ui, app: &mut App, rect: Rect, name: &str, tool: Tool| {
            let on = now == tool;
            if item(ui, &icons, rect, name, on, tool.tip(app), |p, c, lit| {
                icons.paint(p, tool.glyph(), c, true, theme::ICON_LIT.map(|to| theme::lerp_color(theme::WHITE, to, lit)), ink);
            }) {
                if on { Tool::Select } else { tool }.pick(app);
                app.hud.list = None;
            }
        };
        button(ui, app, cell(30.0, 5.0), "select", Tool::Select);
        for g in [FORMATS, 0, 1, 2] {
            let (name, tool) = match GROUPS.get(g) {
                Some(tools) => (["pen", "shape", "note"][g], tools[app.hud.last[g]]),
                None => ("frame", Tool::Frame),
            };
            button(ui, app, cell(30.0, 2.0), name, tool);
            let rect = cell(10.0, 5.0);
            arrows[g] = rect.expand2(Vec2::new(2.0, 0.0));
            let resp = ui.interact(arrows[g], egui::Id::unique(("dock-arrow", g)), egui::Sense::click());
            let open = app.hud.list == Some(g);
            let p = ui.painter();
            p.rect_filled(rect, 3.0, if open { theme::ARROW_OPEN } else { theme::ITEM_FILL.gamma_multiply(hover_t(ctx, &resp)) });
            let c = rect.center();
            p.add(egui::Shape::line(vec![c + Vec2::new(-2.2, 1.3), c + Vec2::new(0.0, -1.3), c + Vec2::new(2.2, 1.3)], Stroke::new(1.0, theme::WHITE)));
            if resp.clicked() {
                app.hud.list = if open { None } else { Some(g) };
            }
        }
    });

    // One thing above it: what was there is gone before the next one comes.
    let can_align = app.editing.is_none() && app.align_units().len() >= 2;
    let arrow = app.editing_arrow().is_some();
    if !arrow {
        app.tool.shape.arrow = None; // (something else was selected, or it's gone)
    }
    let want = row_wanted(app.hud.list.is_some(), can_align, arrow, app.tool.pen.is_some_and(Pen::draws));
    let shown = ctx.animate_bool_with_time(egui::Id::unique("dock-row"), want.is_some() && app.hud.row == want, 0.1);
    if shown <= 0.0 && app.hud.row != want {
        app.hud.row = want;
        ctx.request_repaint();
    }
    app.hud.top = bar.top();
    if shown > 0.0 {
        let bottom = Pos2::new(bar.center().x, bar.top() - 7.0);
        let live = want == app.hud.row;
        app.hud.top = match app.hud.row {
            Some(Row::Pen) => pen_row(app, ctx, &tex, bottom, shown, live).top(),
            Some(Row::Align) => align_row(app, ctx, &tex, bottom, shown, live).top(),
            Some(Row::Arrow) => arrow_row(app, ctx, &tex, bottom, shown, live).top(),
            None => bar.top(),
        };
    } else if let Some(g) = app.hud.list {
        // (Over the middle of the button with its arrow.)
        let bottom = Pos2::new(arrows[g].left() - 9.0, bar.top() - 5.0);
        let list = if g == FORMATS { format_list(app, ctx, &tex, bottom, now) } else { tool_list(app, ctx, &tex, &icons, g, bottom, now) };
        app.hud.top = list.top();
        // Closed by a click anywhere else, or Esc.
        let (pressed, pos, esc) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos(), i.key_pressed(egui::Key::Escape)));
        let away = pos.is_some_and(|p| !list.contains(p) && !arrows.iter().any(|a| a.contains(p)));
        if esc || (pressed && away) {
            app.hud.list = None;
        }
    }

    update_pill(app, ctx, Pos2::new(bar.right() + 10.0, bar.center().y), actions);
}

fn clips_tip(app: &App, playing: bool) -> String {
    let s = &app.video_stats;
    let what = if playing { "Pause all" } else { "Play all" };
    let mut tip = format!("{what} (Shift+P)\n{} of {} clips playing", s.playing.iter().sum::<usize>(), s.videos);
    for t in [Tier::P180, Tier::P360, Tier::Full, Tier::Max] {
        let n = s.playing[t as usize];
        if n > 0 {
            tip.push_str(&format!("\n{}: {n}", t.label()));
        }
    }
    tip
}

/// Two bars while clips play, else a triangle (in the line style of the tools).
fn play_icon(p: &egui::Painter, c: Pos2, playing: bool) {
    let s = Stroke::new(1.5, theme::WHITE);
    if playing {
        for x in [-4.0, 4.0] {
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(x, 0.0), Vec2::new(4.0, 14.0)), 1.5, s, StrokeKind::Middle);
        }
    } else {
        p.add(egui::Shape::closed_line(vec![c + Vec2::new(-5.0, -7.5), c + Vec2::new(7.5, 0.0), c + Vec2::new(-5.0, 7.5)], s));
    }
}

/// One row of a list: is it the one in use, its name, what's on the right, its tip.
struct ListRow {
    on: bool,
    name: &'static str,
    right: String,
    tip: String,
}

/// A list right above the arrow of button `g`: its place, and the row that was clicked.
fn list_above(
    ctx: &egui::Context,
    tex: &Backdrop,
    g: usize,
    (bottom, width): (Pos2, f32),
    rows: Vec<ListRow>,
    icon: impl Fn(&egui::Painter, usize, Pos2),
) -> (Rect, Option<usize>) {
    let size = Vec2::new(width, rows.len() as f32 * 25.0 + 5.0);
    let rect = Rect::from_min_size(Pos2::new((bottom.x - size.x * 0.5).round(), bottom.y - size.y), size);
    let mut picked = None;
    let area = egui::Area::new(egui::Id::unique(("tool-list", g))).fixed_pos(rect.min).constrain(false).order(egui::Order::Foreground);
    let shown = area.show(ctx, |ui| {
        ui.allocate_exact_size(size, egui::Sense::click());
        ui.painter().add(panel(ctx, tex, rect, 10.0));
        for (i, row) in rows.into_iter().enumerate() {
            let r = Rect::from_min_size(rect.min + Vec2::new(5.0, 5.0 + 25.0 * i as f32), Vec2::new(width - 10.0, 20.0));
            let resp = ui.interact(r, egui::Id::unique(("tool-row", g, i)), egui::Sense::click());
            let t = hover_t(ctx, &resp).max(if row.on { 0.6 } else { 0.0 });
            let p = ui.painter();
            p.rect_filled(r, 5.0, theme::lerp_color(theme::ITEM_FILL, theme::LIST_HOVER, t));
            icon(p, i, Pos2::new(r.left() + 11.0, r.center().y));
            p.text(Pos2::new(r.left() + 22.0, r.center().y), Align2::LEFT_CENTER, row.name, theme::rubik(9.0), theme::WHITE);
            p.text(Pos2::new(r.right() - 7.0, r.center().y), Align2::RIGHT_CENTER, row.right, theme::rubik(9.0), theme::WHITE.gamma_multiply(0.5));
            if resp.on_hover_text(row.tip).clicked() {
                picked = Some(i);
            }
        }
    });
    ctx.move_to_top(shown.response.layer_id);
    (rect, picked)
}

/// The tools of a group.
fn tool_list(app: &mut App, ctx: &egui::Context, tex: &Backdrop, icons: &theme::ToolIcons, g: usize, bottom: Pos2, now: Tool) -> Rect {
    let tools = GROUPS[g];
    let ink = rgb32(app.prefs.pen_color);
    let row = |t: &Tool| ListRow { on: now == *t, name: t.text().0, right: t.text().1.into(), tip: t.tip(app) };
    let rows = tools.iter().map(row).collect();
    let (rect, picked) = list_above(ctx, tex, g, (bottom, 110.0), rows, |p, i, at| icons.paint(p, tools[i].glyph(), at, false, [theme::WHITE; 2], ink));
    if let Some(i) = picked {
        tools[i].pick(app);
        app.hud.list = None;
    }
    rect
}

/// The frame tool's formats: picking one takes the tool.
fn format_list(app: &mut App, ctx: &egui::Context, tex: &Backdrop, bottom: Pos2, now: Tool) -> Rect {
    use crate::frames::RATIOS;
    let on = app.frame_format().0;
    let row = |(name, _): (&'static str, glam::DVec2)| ListRow {
        on: name == on && now == Tool::Frame,
        name,
        right: String::new(),
        tip: format!("A {name} frame. Shift+click places several"),
    };
    let (rect, picked) = list_above(ctx, tex, FORMATS, (bottom, 64.0), RATIOS.into_iter().map(row).collect(), |p, i, at| {
        let size = RATIOS[i].1 / RATIOS[i].1.max_element() * 12.0;
        p.rect_stroke(Rect::from_center_size(at, Vec2::new(size.x as f32, size.y as f32)), 1.5, Stroke::new(1.0, theme::WHITE), StrokeKind::Inside);
    });
    if let Some(i) = picked {
        app.prefs.frame = i as u8;
        app.prefs.save();
        app.set_frame_tool(true);
        app.hud.list = None;
    }
    rect
}

const ROW: f32 = 26.0;

/// The row's glass, its bottom middle at `bottom`.
fn row_area<R>(
    ctx: &egui::Context,
    tex: &Backdrop,
    name: &str,
    bottom: Pos2,
    width: f32,
    (shown, live): (f32, bool),
    draw: impl FnOnce(&mut egui::Ui, Rect) -> R,
) -> (Rect, R) {
    let rect = Rect::from_min_size(Pos2::new((bottom.x - width * 0.5).round(), bottom.y - ROW), Vec2::new(width, ROW));
    let area = egui::Area::new(egui::Id::unique(("dock-row", name))).fixed_pos(rect.min).constrain(false).interactable(live);
    let out = area.show(ctx, |ui| {
        ui.multiply_opacity(shown);
        ui.allocate_exact_size(rect.size(), egui::Sense::click());
        ui.painter().add(panel(ctx, tex, rect, 6.0));
        draw(ui, rect)
    });
    (rect, out.inner)
}

/// While drawing: the pen's colours and its size (Alt+click picks any other colour).
fn pen_row(app: &mut App, ctx: &egui::Context, tex: &Backdrop, bottom: Pos2, shown: f32, live: bool) -> Rect {
    const STEP: f32 = 15.0;
    let label = match app.tool.pen {
        Some(Pen::Arrow) => format!("{:.0} px", app.prefs.shape_size),
        Some(Pen::Rect) => format!("round {:.0}", app.prefs.shape_round),
        Some(Pen::Ellipse) => String::new(),
        _ => format!("{:.0} px", app.prefs.pen_size),
    };
    let n = crate::draw::COLORS.len() as f32;
    let width = 12.0 + n * STEP + if label.is_empty() { 0.0 } else { 46.0 };
    let now = app.prefs.pen_color;
    let (rect, ()) = row_area(ctx, tex, "pen", bottom, width, (shown, live), |ui, rect| {
        let cell = |i: f32| Rect::from_center_size(Pos2::new(rect.left() + 6.0 + STEP * (i + 0.5), rect.center().y), Vec2::new(STEP, ROW));
        for (i, c) in crate::draw::COLORS.into_iter().enumerate() {
            let cell = cell(i as f32);
            let resp = ui.interact(cell, egui::Id::unique(("pen-color", i)), egui::Sense::click());
            let p = ui.painter();
            p.circle(cell.center(), 4.5 + 0.8 * hover_t(ctx, &resp), rgb32(c), Stroke::new(1.0, Color32::from_white_alpha(40)));
            if c == now {
                p.circle_stroke(cell.center(), 6.5, Stroke::new(1.3, theme::LILAC));
            }
            if resp.on_hover_text(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).clicked() {
                app.set_pen_color(c);
            }
        }
        ui.painter().text(Pos2::new(rect.right() - 9.0, rect.center().y), Align2::RIGHT_CENTER, label, theme::rubik(9.0), theme::GREY);
    });
    rect
}

/// While an arrow is edited: its thickness, on a slider that's finer for thin ones.
fn arrow_row(app: &mut App, ctx: &egui::Context, tex: &Backdrop, bottom: Pos2, shown: f32, live: bool) -> Rect {
    use crate::draw::MIN_SIZE;
    const MAX_SIZE: f32 = 100.0; // (Ctrl+scroll goes further)
    let px = app.arrow_px();
    let (rect, new) = row_area(ctx, tex, "arrow", bottom, 222.0, (shown, live), |ui, rect| {
        let y = rect.center().y;
        let track = Rect::from_x_y_ranges(rect.left() + 64.0..=rect.right() - 48.0, y - ROW * 0.5..=y + ROW * 0.5);
        let resp = ui.interact(track.expand2(Vec2::new(8.0, 0.0)), egui::Id::unique("arrow-size"), egui::Sense::click_and_drag());
        let resp = resp.on_hover_text(format!("{}+scroll changes it too", crate::ui::cmd_label()));
        let range = (MAX_SIZE / MIN_SIZE).ln();
        let px = px.unwrap_or(MIN_SIZE);
        let at = track.left() + track.width() * ((px / MIN_SIZE).max(1.0).ln() / range).min(1.0);
        let p = ui.painter();
        p.text(Pos2::new(rect.left() + 10.0, y), Align2::LEFT_CENTER, "Thickness", theme::rubik(9.0), theme::WHITE);
        p.hline(track.x_range(), y, Stroke::new(2.0, theme::DARK_GREY));
        p.hline(track.left()..=at, y, Stroke::new(2.0, theme::LILAC));
        p.circle_filled(Pos2::new(at, y), 5.0 + hover_t(ctx, &resp), theme::WHITE);
        p.text(Pos2::new(rect.right() - 9.0, y), Align2::RIGHT_CENTER, format!("{px:.0} px"), theme::rubik(9.0), theme::GREY);
        let pos = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked())?;
        let t = ((pos.x - track.left()) / track.width()).clamp(0.0, 1.0);
        Some((MIN_SIZE * (t * range).exp(), resp.drag_started() || resp.clicked()))
    });
    if let Some((px, first)) = new.filter(|_| live) {
        app.set_arrow_px(px, first);
    }
    rect
}

/// With 2 or more things selected: left, centre, right | top, middle, bottom | space across,
/// down | tidy up (`align.rs`).
fn align_row(app: &mut App, ctx: &egui::Context, tex: &Backdrop, bottom: Pos2, shown: f32, live: bool) -> Rect {
    use crate::align::Align;
    const SEP: f32 = 7.0;
    let width = ROW * 9.0 + SEP * 3.0 + 6.0;
    let (rect, picked) = row_area(ctx, tex, "align", bottom, width, (shown, live), |ui, rect| {
        let mut x = rect.left() + 3.0;
        let mut picked = None;
        for (i, kind) in Align::ALL.into_iter().enumerate() {
            if matches!(i, 3 | 6 | 8) {
                ui.painter().vline(x + SEP * 0.5, rect.top() + 7.0..=rect.bottom() - 7.0, Stroke::new(1.0, theme::DARK_GREY));
                x += SEP;
            }
            let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::splat(ROW));
            x += ROW;
            let resp = ui.interact(cell, egui::Id::unique(("align", kind.name())), egui::Sense::click());
            let t = hover_t(ctx, &resp);
            let p = ui.painter();
            p.rect_filled(cell.shrink(2.5), 5.0, theme::LIST_HOVER.gamma_multiply(t));
            align_icon(p, cell.center(), theme::lerp_color(theme::WHITE, Color32::WHITE, t), kind);
            if resp.on_hover_text(kind.tip()).clicked() {
                picked = Some(kind);
            }
        }
        picked
    });
    if let Some(kind) = picked.filter(|_| live) {
        app.align(kind);
    }
    rect
}

/// A line for the edge (or the centre) and two bars against it; space = two lines with a
/// box between; tidy = a 2 x 2 grid. Top / middle / bottom / down are the same turned.
fn align_icon(p: &egui::Painter, c: Pos2, col: Color32, kind: crate::align::Align) {
    use crate::align::Align::*;
    const K: f32 = 0.8;
    let s = Stroke::new(1.1, col);
    let turned = matches!(kind, Top | Middle | Bottom | SpaceY);
    let at = |x: f32, y: f32| c + (if turned { Vec2::new(y, x) } else { Vec2::new(x, y) }) * K;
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
                p.rect_filled(Rect::from_center_size(at(x, y), Vec2::splat(5.0 * K)), 1.0, col);
            }
        }
    }
}

/// A newer version is there: a lilac pill right of the toolbar.
fn update_pill(app: &App, ctx: &egui::Context, left: Pos2, actions: &mut UiActions) {
    use crate::update::State;
    const DARK: Color32 = Color32::from_rgb(0x14, 0x12, 0x22);
    let label = match &app.updater.state {
        State::Available { version, .. } => format!("Update to V{version}"),
        State::Downloading { .. } => {
            ctx.request_repaint_after(Duration::from_millis(250));
            format!("Updating {:.0}%", app.updater.progress().unwrap_or(0.0) * 100.0)
        }
        State::Installed => "Restarting…".into(),
        _ => return,
    };
    let clickable = matches!(app.updater.state, State::Available { .. });
    egui::Area::new(egui::Id::unique("update-pill")).fixed_pos(left - Vec2::new(0.0, 15.0)).constrain(false).show(ctx, |ui| {
        let g = galley(ctx, label, theme::rubik(13.0), DARK);
        let sense = if clickable { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 26.0, 30.0), sense);
        ui.painter().rect_filled(rect, 15.0, theme::lerp_color(theme::LILAC, Color32::WHITE, hover_t(ctx, &resp)));
        ui.painter().galley(rect.center() - g.size() * 0.5, g, DARK);
        if clickable && resp.on_hover_text("Download the new version and restart (you'll be asked to save first)").clicked() {
            actions.update = true;
        }
    });
}

/// Above all of that: "Stop following", then status messages and background work, one per line.
pub fn draw_messages(app: &App, ctx: &egui::Context, lines: Vec<(String, Color32)>, actions: &mut UiActions) {
    let screen = ctx.content_rect();
    // (It glides up when the row or a list opens.)
    let above = ctx.animate_value_with_time(egui::Id::unique("messages-y"), screen.bottom() - app.hud.top + 8.0, 0.1);
    let mut bottom = Pos2::new(screen.center().x, screen.bottom() - above);
    if let Some((name, color, shown)) = follow_look(app, ctx) {
        let dark = Color32::from_rgb(0x14, 0x12, 0x22);
        let g = galley(ctx, format!("Stop following @{name}"), theme::rubik(13.0), dark);
        let size = Vec2::new(g.size().x + 30.0, 30.0);
        let area = egui::Area::new(egui::Id::unique("stop-following")).fixed_pos(bottom - Vec2::new(size.x * 0.5, size.y)).constrain(false);
        area.interactable(app.follow.is_some()).show(ctx, |ui| {
            ui.multiply_opacity(shown);
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
            ui.painter().rect_filled(rect, 15.0, theme::lerp_color(color, Color32::WHITE, hover_t(ctx, &resp) * 0.5));
            ui.painter().galley(rect.center() - g.size() * 0.5, g, dark);
            if resp.on_hover_text("Or press Esc, or just move around yourself").clicked() {
                actions.stop_following = true;
            }
        });
        bottom.y -= (size.y + 8.0) * shown;
    }
    if lines.is_empty() {
        return;
    }
    let max_w = (screen.width() - 80.0).clamp(300.0, 900.0);
    let galleys: Vec<_> = lines.into_iter().map(|(t, c)| ctx.fonts_mut(|f| f.layout(t, theme::rubik(13.0), c, max_w))).collect();
    let w = galleys.iter().map(|g| g.size().x).fold(0.0, f32::max);
    let h: f32 = galleys.iter().map(|g| g.size().y).sum::<f32>() + 4.0 * (galleys.len() - 1) as f32;
    let rect = Rect::from_min_size(bottom - Vec2::new(w * 0.5 + 12.0, h + 12.0), Vec2::new(w + 24.0, h + 12.0));
    let tex = backdrop(app, true);
    egui::Area::new(egui::Id::unique("notification")).fixed_pos(rect.min).constrain(false).interactable(false).show(ctx, |ui| {
        ui.allocate_exact_size(rect.size(), egui::Sense::hover());
        ui.painter().add(panel(ctx, &tex, rect, 6.0));
        let mut y = rect.top() + 6.0;
        for g in galleys {
            let size = g.size();
            ui.painter().galley(Pos2::new(rect.center().x - size.x * 0.5, y), g, theme::LILAC);
            y += size.y + 4.0;
        }
    });
}

// ---------------------------------------------------------------------------
// Right: the tabs
// ---------------------------------------------------------------------------

const SIDE_W: f32 = 70.0;
const HANDLE: Vec2 = Vec2::new(20.0, 170.0);
const TAB_W: f32 = 40.0;
/// Longest tab label before it's shortened with "…".
const TAB_NAME_MAX: f32 = 220.0;
const TAB_GAP: f32 = 15.0;

/// Right edge: only a handle; with the mouse on it the tabs slide in over the board, and out again
/// when the mouse leaves them. Tabs that don't fit are scrolled (mouse wheel, or switching tabs
/// brings the active one into view).
pub fn draw_sidebar(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    // Only boards with a file get a tab; the untitled board has none.
    let tabs: Vec<_> = app.tab_infos().into_iter().filter(|t| t.path.is_some() || t.team).collect();
    let n = tabs.len();
    if n == 0 {
        (app.tab_drag, app.hud.side_open, app.hud.side) = (None, false, 0.0);
        return;
    }
    let id = egui::Id::unique("tabs");
    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    let screen = ctx.content_rect();
    // (Not under a window that's open, and not while something is dragged past it.)
    let on_it = ctx.pointer_hover_pos().is_some_and(|p| ctx.layer_id_at(p) == Some(layer));
    let busy = !matches!(app.tool.drag, Drag::None) || ctx.input(|i| i.pointer.any_down());
    let was_open = app.hud.side_open;
    let open = app.tab_drag.is_some() || (on_it && (was_open || !busy));
    if open && !was_open {
        ctx.move_to_top(layer);
    }
    app.hud.side_open = open;
    let side = ctx.animate_bool_with_time_and_easing(id.with("open"), open, 0.16, egui::emath::easing::cubic_out);
    app.hud.side = side;

    let body = Rect::from_min_max(Pos2::new((screen.right() - SIDE_W * side).round(), screen.top()), screen.max);
    let handle = Rect::from_min_size(Pos2::new(body.left() - HANDLE.x, (screen.center().y - HANDLE.y * 0.5).round()), HANDLE);
    let whole = if side > 0.0 { Rect::from_min_max(Pos2::new(handle.left(), screen.top()), screen.max) } else { handle };
    let tex = backdrop(app, true);
    let x_tex = theme::Icons::get(&mut app.icons, ctx).x.clone();
    let mut drag = app.tab_drag.take();
    egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(whole.min).constrain(false).show(ctx, |ui| {
        ui.allocate_exact_size(whole.size(), egui::Sense::click());
        let p = ui.painter();
        // (Round on the left only: the rest of it is cut off.)
        let long = Rect::from_min_max(handle.min, handle.max + Vec2::new(20.0, 0.0));
        p.with_clip_rect(handle).add(panel(ctx, &tex, long, 20.0));
        p.rect_filled(Rect::from_center_size(handle.center(), Vec2::new(2.4, 93.0)), 1.2, theme::WHITE.gamma_multiply(0.5));
        if side <= 0.0 {
            return;
        }
        p.add(panel(ctx, &tex, body, 0.0));

        let names: Vec<String> = tabs.iter().map(|t| elide(ctx, &t.name, theme::rubik(16.0), TAB_NAME_MAX)).collect();
        let heights: Vec<f32> = names.iter().map(|nm| tab_height(ctx, nm)).collect();
        let fits = |first: usize, upto: usize| heights[first..=upto].iter().sum::<f32>() + TAB_GAP * (upto - first) as f32 <= screen.height() - 2.0 * EDGE;
        // The one that has to be in view: the dragged one, else the showing board's when that's new.
        let key = (n, tabs.iter().find(|t| t.active).map_or(0, |t| t.id));
        let fresh = key != app.hud.side_tabs || !was_open;
        app.hud.side_tabs = key;
        let dragged = drag.as_ref().and_then(|d| tabs.iter().position(|t| t.id == d.id));
        let mut first = app.tab_scroll.min(n - 1);
        if let Some(a) = dragged.or_else(|| tabs.iter().position(|t| t.active && fresh)) {
            first = first.min(a);
            while first < a && !fits(first, a) {
                first += 1;
            }
        }
        let wheel = ctx.input(|i| i.smooth_scroll_delta.y);
        if wheel < -20.0 && first + 1 < n {
            first += 1;
        } else if wheel > 20.0 && first > 0 {
            first -= 1;
        }
        // Don't leave empty space when scrolled.
        while first > 0 && fits(first - 1, n - 1) {
            first -= 1;
        }
        app.tab_scroll = first;
        let shown: Vec<usize> = (first..n).take_while(|&i| i == first || fits(first, i)).collect();
        let used = shown.iter().map(|&i| heights[i]).sum::<f32>() + TAB_GAP * (shown.len() - 1) as f32;
        let top = Pos2::new(body.left() + (SIDE_W - TAB_W) * 0.5, (screen.center().y - used * 0.5).max(screen.top() + EDGE).round());
        let strip = Strip { tabs: &tabs, names: &names, heights: &heights, shown: &shown, x_tex: &x_tex };
        tab_strip(ui, top, strip, &mut drag, actions);
    });
    app.tab_drag = drag;
}

/// A tab is being dragged.
pub struct TabDrag {
    /// `TabInfo::id`
    id: u64,
    /// Where on the tab it's held (from its top edge).
    grab: f32,
    /// It last went on to a tab that wasn't in view.
    moved: f64,
}

struct Strip<'a> {
    tabs: &'a [TabInfo],
    /// Shortened, and how high those tabs are.
    names: &'a [String],
    heights: &'a [f32],
    /// Which of them are in view.
    shown: &'a [usize],
    x_tex: &'a egui::TextureHandle,
}

/// The tabs under each other. One that's dragged follows the mouse and the others glide out of its way.
fn tab_strip(ui: &mut egui::Ui, top: Pos2, s: Strip, drag: &mut Option<TabDrag>, actions: &mut UiActions) {
    let ctx = ui.ctx().clone();
    let count = s.shown.len();
    let more_below = s.shown.last().is_some_and(|&l| l + 1 < s.tabs.len());
    let more_above = s.shown.first().is_some_and(|&f| f > 0);
    // Where each one belongs (from the top of the column).
    let mut place = Vec::with_capacity(count);
    let mut used = 0.0;
    for (k, &i) in s.shown.iter().enumerate() {
        used += if k > 0 { TAB_GAP } else { 0.0 };
        place.push(used);
        used += s.heights[i];
    }
    let (pointer, down, time) = ctx.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.time));
    if !down {
        *drag = None;
    }
    // The dragged one last: it's above the others.
    let held = drag.as_ref().and_then(|d| s.shown.iter().position(|&i| s.tabs[i].id == d.id));
    for k in (0..count).filter(|k| Some(*k) != held).chain(held) {
        let i = s.shown[k];
        let (t, h) = (&s.tabs[i], s.heights[i]);
        let id = egui::Id::unique("board-tab").with(t.id);
        let y = match (drag.as_mut().filter(|_| Some(k) == held), pointer) {
            (Some(d), Some(p)) => {
                let y = (p.y - d.grab - top.y).clamp(0.0, (used - h).max(0.0));
                let middle = |k: usize| place[k] + s.heights[s.shown[k]] * 0.5;
                // Held at the end of the column: on to those that aren't in view, one by one.
                let on = time - d.moved > 0.25;
                let to = if k + 1 < count && y + h > middle(k + 1) {
                    Some(i + 1)
                } else if k > 0 && y < middle(k - 1) {
                    Some(i - 1)
                } else if k + 1 == count && more_below && on && p.y > top.y + used - 10.0 {
                    d.moved = time;
                    Some(i + 1)
                } else if k == 0 && more_above && on && p.y < top.y + 10.0 {
                    d.moved = time;
                    Some(i - 1)
                } else {
                    None
                };
                actions.move_tab = to.map(|to| (t.slot, s.tabs[to].slot));
                ctx.request_repaint();
                ctx.animate_value_with_time(id.with("y"), y, 0.0) // it glides to its place from here
            }
            _ => ctx.animate_value_with_time(id.with("y"), place[k], 0.15),
        };
        let rect = Rect::from_min_size(top + Vec2::new(0.0, y), Vec2::new(TAB_W, h));
        let body = ui.interact(rect, id, egui::Sense::click_and_drag());
        // The last ones fade when there are more below.
        let fade = match count - 1 - k {
            _ if !more_below || count < 3 || Some(k) == held => 1.0,
            0 => 0.2,
            1 => 0.56,
            _ => 1.0,
        };
        let tab = board_tab(ui, body, &s.names[i], t.active, t.dirty, s.x_tex, fade);
        if tab.body.drag_started_by(egui::PointerButton::Primary) && s.tabs.len() > 1 {
            let from = ctx.input(|i| i.pointer.press_origin()).map_or(0.0, |p| p.y - rect.top());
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

/// Height of a tab with this (already shortened) name: 15 + x + 15 + name + 15.
fn tab_height(ctx: &egui::Context, name: &str) -> f32 {
    (45.0 + theme::X_SIZE.y + galley(ctx, name, theme::rubik(16.0), theme::WHITE).size().x).round()
}

struct TabResponse {
    body: egui::Response,
    close: egui::Response,
}

/// "Sidebar/Tabs": 40 wide, rounded 10, the close "x" on top, the name turned (it reads upwards).
/// Unsaved changes show a dot where the "x" is (the "x" comes back on hover).
fn board_tab(ui: &mut egui::Ui, body: egui::Response, name: &str, active: bool, dirty: bool, x_tex: &egui::TextureHandle, opacity: f32) -> TabResponse {
    let fade = |c: Color32| c.gamma_multiply(opacity);
    let ctx = ui.ctx().clone();
    let rect = body.rect;
    let t = hover_t(&ctx, &body);
    let x_rect = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 15.0 + theme::X_SIZE.y * 0.5), theme::X_SIZE);
    let close = ui.interact(x_rect.expand(9.0), body.id.with("close"), egui::Sense::click());

    let p = ui.painter();
    let fill = if active { theme::TAB_ACTIVE } else { theme::lerp_color(theme::ITEM_FILL, theme::BUTTON_FILL, t) };
    p.rect_filled(rect, 10.0, fade(fill));
    let color = fade(theme::lerp_color(theme::WHITE, Color32::WHITE, t));
    let g = galley(&ctx, name, theme::rubik(16.0), Color32::PLACEHOLDER);
    // (Turned about its top left corner, which is at the bottom left now. On whole pixels.)
    let ppp = ctx.pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    let at = Pos2::new(snap(rect.center().x - g.size().y * 0.5), snap(rect.bottom() - 15.0));
    p.add(egui::epaint::TextShape::new(at, g, color).with_angle(-std::f32::consts::FRAC_PI_2));

    if dirty && !close.hovered() && !body.hovered() {
        p.circle_filled(x_rect.center(), 3.5, fade(theme::WHITE));
    } else {
        theme::paint_icon(p, x_tex, x_rect, fade(theme::lerp_color(theme::WHITE, Color32::WHITE, hover_t(&ctx, &close))));
    }
    TabResponse { body, close }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_thing_above_the_toolbar() {
        assert_eq!(row_wanted(false, false, false, false), None);
        assert_eq!(row_wanted(false, false, false, true), Some(Row::Pen));
        assert_eq!(row_wanted(false, false, true, false), Some(Row::Arrow));
        // Drew something, then selected things: aligning instead of the pen's settings.
        assert_eq!(row_wanted(false, true, false, true), Some(Row::Align));
        // An open list takes the place of both.
        assert_eq!(row_wanted(true, true, true, true), None);
    }

    /// The tabs with a fake mouse.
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
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut actions = UiActions::default();
            let mut out = self.ctx.run_ui(raw, |ui| {
                let names: Vec<String> = self.tabs.iter().map(|t| t.name.clone()).collect();
                let heights = vec![100.0; names.len()];
                let shown: Vec<usize> = (0..names.len()).collect();
                let x = ui.ctx().load_texture("x", egui::ColorImage::example(), Default::default());
                egui::Area::new(egui::Id::unique("tabs")).fixed_pos(Pos2::new(20.0, 50.0)).show(ui.ctx(), |ui| {
                    ui.allocate_exact_size(Vec2::new(40.0, 900.0), egui::Sense::hover());
                    let strip = Strip { tabs: &self.tabs, names: &names, heights: &heights, shown: &shown, x_tex: &x };
                    tab_strip(ui, Pos2::new(20.0, 50.0), strip, &mut self.drag, &mut actions);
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

        fn button(&mut self, y: f32, pressed: bool) {
            let pos = Pos2::new(40.0, y);
            self.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }]);
        }

        fn drag(&mut self, from: f32, to: f32) {
            self.frame(vec![egui::Event::PointerMoved(Pos2::new(40.0, from))]);
            self.button(from, true);
            for i in 1..=20 {
                self.frame(vec![egui::Event::PointerMoved(Pos2::new(40.0, from + (to - from) * i as f32 / 20.0))]);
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
    fn the_menu_fits_whatever_is_in_it() {
        assert_eq!(menu_fit(0.0, 700.0), 1.0);
        assert_eq!(menu_fit(700.0, 700.0), 1.0);
        for full in [701.0, 900.0, 2500.0] {
            assert!(full * menu_fit(full, 700.0) <= 700.01, "{full}");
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
        // Tabs are 100 high with 15 between them, from y = 50 on.
        ui.drag(90.0, 205.0);
        assert_eq!(ui.order(), "bacd");
        ui.drag(90.0, 900.0); // past the end
        assert_eq!(ui.order(), "acdb");
        ui.drag(435.0, 190.0);
        assert_eq!(ui.order(), "abcd");
        ui.drag(90.0, 110.0); // not far enough
        assert_eq!((ui.order(), ui.clicked), ("abcd".to_string(), None));
        // A click still switches.
        ui.button(220.0, true);
        ui.button(220.0, false);
        assert_eq!(ui.clicked, Some(1));
    }
}
