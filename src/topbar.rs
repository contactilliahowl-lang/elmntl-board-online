//! The top bar: three glass islands ("B, three islands" on Page 3 of his Figma file, 22 Dec):
//! the menu button, the board tabs beside it with a "+" for a new board, and on the right everyone
//! who's here and the live badge ("Live · You host" when the board server is on this PC). Between
//! them the board shows and can be used. The menu under the button is in `hud`.

use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Stroke, Vec2};

use crate::app::{App, Link, TabInfo};
use crate::hud::{EDGE, panel};
use crate::theme;
use crate::ui::{Backdrop, UiActions, backdrop, bar_button, elide, galley, hover_t, ink_on};

/// An island's height, its inner padding, corners, and the space between islands.
const BAR_H: f32 = 40.0;
const PAD: f32 = 5.0;
const ITEM_H: f32 = BAR_H - 2.0 * PAD;
const ISLAND_R: f32 = 10.0;
const ISLAND_GAP: f32 = 10.0;
/// Its lower edge: what must not be under it starts below that.
pub const BOTTOM: f32 = EDGE + BAR_H;

const TAB_TEXT: f32 = 12.0;
/// In a tab: left, right, and between the live dot, name, unsaved dot and "x".
const TAB_PAD_L: f32 = 12.0;
const TAB_PAD_R: f32 = 10.0;
const TAB_GAP: f32 = 8.0;
const X_BOX: f32 = 10.0;
const LIVE_DOT: f32 = 6.0;
const UNSAVED_DOT: f32 = 5.0;
/// The tabs island: left padding (the "+" button sits after the tabs).
const TABS_PAD_L: f32 = 8.0;
/// Longest name before it's shortened with "…", and how narrow tabs get when there are many.
const TAB_NAME_MAX: f32 = 220.0;
const TAB_MIN: f32 = 120.0;

/// Everyone is shown (no "+2"): circles overlap a bit, more when there are very many.
const PEER_D: f32 = 24.0;
const PEER_OVERLAP: f32 = 3.0;
const PEERS_MAX_W: f32 = 420.0;

/// The menu island (the button is inside it).
pub fn menu_button() -> Rect {
    Rect::from_min_size(Pos2::new(EDGE, EDGE), Vec2::splat(BAR_H))
}

pub fn draw(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let tex = backdrop(app, true);
    let screen = ctx.content_rect();
    // (The live island first: the tabs end before it.)
    let right = draw_live(app, ctx, &tex, actions).map_or(screen.right() - EDGE, |r| r.left() - ISLAND_GAP);
    draw_menu_button(app, ctx, &tex);
    let left = menu_button().right() + ISLAND_GAP;
    draw_tabs(app, ctx, &tex, left, right.max(left), actions);
}

fn draw_menu_button(app: &mut App, ctx: &egui::Context, tex: &Backdrop) {
    let island = menu_button();
    egui::Area::new(egui::Id::unique("menu-island")).fixed_pos(island.min).constrain(false).show(ctx, |ui| {
        ui.allocate_exact_size(island.size(), egui::Sense::hover());
        let rect = island.shrink(PAD);
        let open = app.file_menu_open;
        let mut resp = ui.interact(rect, egui::Id::unique("menu-button"), egui::Sense::click());
        let t = if open { 1.0 } else { hover_t(ctx, &resp) };
        let p = ui.painter();
        p.add(panel(ctx, tex, island, ISLAND_R));
        p.rect_filled(rect, 6.0, theme::ITEM_FILL);
        p.rect_filled(rect, 6.0, theme::BUTTON_FILL.gamma_multiply(t));
        for y in [-5.4, 0.0, 5.4] {
            let line = Rect::from_center_size(rect.center() + Vec2::new(0.0, y), Vec2::new(15.8, 1.4));
            p.rect_filled(line, 0.0, theme::lerp_color(theme::GREY, theme::WHITE, t));
        }
        if !open {
            resp = resp.on_hover_text("Menu: files, studio, recent boards, settings");
        }
        if resp.clicked() {
            app.file_menu_open = !open;
        }
    });
}

// ---------------------------------------------------------------------------
// Right: who's here, live
// ---------------------------------------------------------------------------

/// While the showing board is online: everyone here, the badge, and what to do when it isn't
/// live. Returns the island.
fn draw_live(app: &App, ctx: &egui::Context, tex: &Backdrop, actions: &mut UiActions) -> Option<Rect> {
    let on = app.online_here()?;
    let time = ctx.input(|i| i.time) as f32;
    let live = on.link == Link::Live;
    let waiting = on.auto && !live;
    let server_off = waiting && on.local && !app.studios.iter().any(|s| s.local && s.live());
    let copy = |what: &str| match on.changes {
        0 => what.to_string(),
        1 => format!("{what} · 1 change"),
        n => format!("{what} · {n} changes"),
    };
    // (`local`: the board server runs on this PC: he hosts.)
    let (dot, label) = if live {
        (theme::LIVE, if on.local { "Live · You host".to_string() } else { "Live".to_string() })
    } else if server_off {
        (theme::GREY, copy("Server is off"))
    } else if waiting {
        ctx.request_repaint();
        let t = if on.ever_live { copy("Reconnecting…") } else { copy("Connecting…") };
        (theme::LIVE.gamma_multiply(0.45 + 0.4 * (time * 3.0).sin().abs()), t)
    } else {
        (theme::GREY, copy("Offline copy"))
    };
    let reason = if let Link::Offline(r) = &on.link { Some(r.as_str()) } else { None };
    // Not by choice: say why without hovering.
    let why = reason.filter(|_| !on.auto && !on.by_choice);

    let area = egui::Area::new(egui::Id::unique("live-island")).anchor(Align2::RIGHT_TOP, Vec2::new(-EDGE, EDGE)).constrain(false).show(ctx, |ui| {
        let bg = ui.painter().add(egui::Shape::Noop);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_min_height(BAR_H);
            ui.add_space(10.0);
            if !on.peers.is_empty() {
                draw_people(app, ui, actions);
                ui.add_space(10.0);
            }
            let resp = badge(ui, dot, &label, live || waiting, !live && !waiting);
            if let Some(r) = reason {
                resp.on_hover_text(r);
            }
            // (Only to this board, never the studio; servers before 0.8.11 can't.)
            if on.can_invite() && !app.guest_here() {
                ui.add_space(10.0);
                let inv = invite_button(ui).on_hover_text("Copy a link that opens only this board (not your studio)\nRight-click: new link, the old one stops working");
                if inv.clicked() {
                    actions.invite = Some(false);
                }
                inv.context_menu(|ui| {
                    if ui.button("New invite link (the old one stops working)").clicked() {
                        actions.invite = Some(true);
                        ui.close();
                    }
                });
            }
            if server_off {
                ui.add_space(8.0);
                actions.start_server |= bar_button(ui, "Start server", true).clicked();
            } else if !live && !waiting && !on.old_copy() {
                ui.add_space(8.0);
                let push = bar_button(ui, "Push update to main", true).on_hover_text("Connect again and add your changes to the live board");
                actions.push_online |= push.clicked();
            }
            if let Some(w) = why {
                ui.add_space(10.0);
                let font = theme::rubik(12.0);
                let text = elide(ctx, w, font.clone(), 420.0);
                ui.label(egui::RichText::new(text).font(font).color(theme::GREY)).on_hover_text(w);
            }
            ui.add_space(PAD);
        });
        let r = ui.min_rect();
        let island = Rect::from_min_size(r.min, Vec2::new(r.width(), BAR_H));
        ui.painter().set(bg, panel(ctx, tex, island, ISLAND_R));
        island
    });
    Some(area.inner)
}

/// "Invite" (his Figma, next to the live badge): a share icon and the word.
fn invite_button(ui: &mut egui::Ui) -> egui::Response {
    let ctx = ui.ctx().clone();
    let g = galley(&ctx, "Invite", theme::rubik(12.0), theme::WHITE);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(10.0 + 14.0 + 7.0 + g.size().x + 12.0, ITEM_H), egui::Sense::click());
    let t = hover_t(&ctx, &resp);
    let p = ui.painter();
    p.rect_filled(r, 8.0, theme::DARK_GREY.gamma_multiply(0.55 + 0.25 * t));
    // Share: a tray and an arrow out of it.
    let (x, cy) = (r.left() + 10.0, r.center().y);
    let s = Stroke::new(1.4, theme::WHITE);
    p.line(vec![Pos2::new(x + 1.0, cy - 1.0), Pos2::new(x + 1.0, cy + 6.0), Pos2::new(x + 13.0, cy + 6.0), Pos2::new(x + 13.0, cy - 1.0)], s);
    p.line_segment([Pos2::new(x + 7.0, cy + 2.5), Pos2::new(x + 7.0, cy - 7.0)], s);
    p.line(vec![Pos2::new(x + 3.8, cy - 3.8), Pos2::new(x + 7.0, cy - 7.0), Pos2::new(x + 10.2, cy - 3.8)], s);
    p.galley(Pos2::new(x + 14.0 + 7.0, cy - g.size().y * 0.5), g, theme::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// "TopBar/Live badge": a pill with a dot (glowing when live) and its text.
fn badge(ui: &mut egui::Ui, dot: Color32, label: &str, lilac: bool, muted: bool) -> egui::Response {
    let ctx = ui.ctx().clone();
    let color = if muted { theme::GREY } else { theme::WHITE };
    let g = galley(&ctx, label, theme::rubik(12.0), color);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(10.0 + 7.0 + 7.0 + g.size().x + 12.0, ITEM_H), egui::Sense::hover());
    let p = ui.painter();
    let c = Pos2::new(r.left() + 13.5, r.center().y);
    if lilac {
        for (radius, a) in [(7.0, 0.10), (5.2, 0.22)] {
            p.circle_filled(c, radius, dot.gamma_multiply(a));
        }
    }
    p.circle_filled(c, 3.5, dot);
    p.galley(Pos2::new(r.left() + 24.0, r.center().y - g.size().y * 0.5), g, color);
    resp
}

/// A circle for everyone else here, all of them, the first one on the left.
fn draw_people(app: &App, ui: &mut egui::Ui, actions: &mut UiActions) {
    let Some(on) = app.online_here() else { return };
    let ctx = &ui.ctx().clone();
    let now = std::time::Instant::now();
    let host = on.local; // (only the host can give a timeout)
    let right_alt = app.right_alt && host;
    let following = app.follow.as_ref().map(|f| f.peer);
    let n = on.peers.len();
    let step = (PEER_D - PEER_OVERLAP).min((PEERS_MAX_W - PEER_D) / (n.max(2) - 1) as f32);
    let (strip, _) = ui.allocate_exact_size(Vec2::new(PEER_D + step * (n - 1) as f32, PEER_D), egui::Sense::hover());
    let r = PEER_D * 0.5;
    for (i, (id, p)) in on.peers.iter().enumerate() {
        let center = Pos2::new(strip.left() + r + step * i as f32, strip.center().y);
        let resp = ui.interact(Rect::from_center_size(center, Vec2::splat(PEER_D)), egui::Id::unique("peer").with(*id), egui::Sense::click());
        let timed_out = p.timeout_until.is_some_and(|t| t > now);
        let followed = following == Some(*id);
        let ring = if followed { 1.0 } else { hover_t(ctx, &resp) };
        let painter = ui.painter();
        painter.circle_filled(center, r + 2.0, theme::BG32); // (the dark edge between them)
        painter.circle_filled(center, r, p.color);
        if timed_out {
            painter.circle_stroke(center, r + 1.0, Stroke::new(2.0, theme::TIMEOUT_RED));
            ctx.request_repaint_after(Duration::from_millis(500)); // (to take it off)
        } else if ring > 0.0 {
            let c = if right_alt { theme::TIMEOUT_RED } else { Color32::WHITE };
            painter.circle_stroke(center, r + 1.0, Stroke::new(1.5, c.gamma_multiply(ring)));
        }
        let initial: String = p.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        painter.text(center, Align2::CENTER_CENTER, initial, theme::rubik(11.0), ink_on(p.color));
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
}

// ---------------------------------------------------------------------------
// The tabs
// ---------------------------------------------------------------------------

/// A tab is being dragged.
pub struct TabDrag {
    /// `TabInfo::id`
    id: u64,
    /// Where on the tab it's held (from its left edge).
    grab: f32,
}

/// The row of tabs, as far as it's scrolled.
#[derive(Default)]
pub struct TabRow {
    scroll: f32,
    /// The showing board's tab when it was last brought into view, and how many there were.
    seen: (u64, usize),
    drag: Option<TabDrag>,
}

/// What a tab needs besides its name.
fn tab_extras(t: &TabInfo) -> f32 {
    TAB_PAD_L + TAB_GAP + X_BOX + TAB_PAD_R + if t.live { LIVE_DOT + TAB_GAP } else { 0.0 } + if t.dirty { UNSAVED_DOT + TAB_GAP } else { 0.0 }
}

fn tab_width(ctx: &egui::Context, t: &TabInfo) -> f32 {
    (galley(ctx, t.name.as_str(), theme::rubik(TAB_TEXT), theme::WHITE).size().x.min(TAB_NAME_MAX) + tab_extras(t)).ceil()
}

/// The tabs island from `left`, ending before `right` at the most: the tabs, then "+" (a new board).
fn draw_tabs(app: &mut App, ctx: &egui::Context, tex: &Backdrop, left: f32, right: f32, actions: &mut UiActions) {
    // Only boards with a file get a tab; the untitled board has none.
    let tabs: Vec<_> = app.tab_infos().into_iter().filter(|t| t.path.is_some() || t.team).collect();
    if tabs.is_empty() {
        app.tab_row.drag = None;
    }
    let want: f32 = tabs.iter().map(|t| tab_width(ctx, t)).sum();
    let gap = if tabs.is_empty() { 0.0 } else { 2.0 };
    let room = (right - left - TABS_PAD_L - gap - ITEM_H - PAD).max(0.0);
    let view_w = want.min(room).floor();
    let island = Rect::from_min_size(Pos2::new(left, EDGE), Vec2::new(TABS_PAD_L + view_w + gap + ITEM_H + PAD, BAR_H));
    let x_tex = theme::Icons::get(&mut app.icons, ctx).x.clone();
    egui::Area::new(egui::Id::unique("tabs-island")).fixed_pos(island.min).constrain(false).show(ctx, |ui| {
        ui.allocate_exact_size(island.size(), egui::Sense::hover());
        ui.painter().add(panel(ctx, tex, island, ISLAND_R));
        let view = Rect::from_min_size(Pos2::new(island.left() + TABS_PAD_L, EDGE + PAD), Vec2::new(view_w, ITEM_H));
        if !tabs.is_empty() && view_w >= 20.0 {
            let keys = &app.prefs.hotkeys;
            let tips = [keys.tip("Not saved yet", crate::hotkeys::Action::Save), keys.tip("Close", crate::hotkeys::Action::CloseTab)];
            tab_row(ui, view, &tabs, &x_tex, &mut app.tab_row, &tips, actions);
        }
        let plus = Rect::from_min_size(Pos2::new(island.right() - PAD - ITEM_H, EDGE + PAD), Vec2::splat(ITEM_H));
        let resp = ui.interact(plus, egui::Id::unique("new-board"), egui::Sense::click());
        let t = hover_t(ctx, &resp);
        let p = ui.painter();
        p.rect_filled(plus, 6.0, theme::BUTTON_FILL.gamma_multiply(t));
        let c = theme::lerp_color(theme::GREY, theme::WHITE, 0.6 + 0.4 * t);
        p.rect_filled(Rect::from_center_size(plus.center(), Vec2::new(10.0, 1.4)), 0.7, c);
        p.rect_filled(Rect::from_center_size(plus.center(), Vec2::new(1.4, 10.0)), 0.7, c);
        if resp.on_hover_text(app.prefs.hotkeys.tip("New board", crate::hotkeys::Action::NewBoard)).clicked() {
            actions.new_board = true;
        }
    });
}

/// How wide the tabs are: as they'd like, or with less room the widest ones narrower (not under
/// `TAB_MIN`: then the row scrolls).
fn fit_widths(full: &[f32], room: f32) -> Vec<f32> {
    let mut sorted = full.to_vec();
    sorted.sort_by(f32::total_cmp);
    let (mut left, mut cap) = (room, f32::INFINITY);
    for (i, w) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - i) as f32;
        if *w > share {
            cap = share.floor().max(TAB_MIN);
            break;
        }
        left -= w;
    }
    full.iter().map(|w| w.min(cap)).collect()
}

/// The tabs beside each other. One that's dragged follows the mouse and the others glide out of
/// its way. The mouse wheel scrolls them when they don't fit.
/// `tips`: a tab that isn't saved yet, the "x" (they name the shortcuts in use).
fn tab_row(ui: &mut egui::Ui, view: Rect, tabs: &[TabInfo], x_tex: &egui::TextureHandle, row: &mut TabRow, tips: &[String; 2], actions: &mut UiActions) {
    let ctx = ui.ctx().clone();
    let font = theme::rubik(TAB_TEXT);
    let full: Vec<f32> = tabs.iter().map(|t| tab_width(&ctx, t)).collect();
    let widths = fit_widths(&full, view.width());
    // Where each one belongs (from the first one's left edge).
    let mut used = 0.0;
    let place: Vec<f32> = widths
        .iter()
        .map(|w| {
            used += w;
            used - w
        })
        .collect();

    let (pointer, down, wheel, dt) = ctx.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.smooth_scroll_delta, i.stable_dt.min(0.1)));
    if !down {
        row.drag = None;
    }
    let held = row.drag.as_ref().and_then(|d| tabs.iter().position(|t| t.id == d.id));
    // A new showing board comes into view.
    let active = tabs.iter().position(|t| t.active);
    let seen = (active.map_or(0, |a| tabs[a].id), tabs.len());
    if let Some(a) = active.filter(|_| seen != row.seen && held.is_none()) {
        row.scroll = row.scroll.min(place[a]).max(place[a] + widths[a] - view.width());
    }
    row.seen = seen;
    if let (Some(_), Some(p)) = (held, pointer) {
        // Held past an end: on to those that aren't in view.
        let past = (p.x - view.right() + 10.0).max(0.0) - (view.left() + 10.0 - p.x).max(0.0);
        if past != 0.0 {
            row.scroll += past.signum() * 600.0 * dt;
        }
    } else if ctx.pointer_hover_pos().is_some_and(|p| view.contains(p)) && ui.ui_contains_pointer() {
        row.scroll -= wheel.x + wheel.y;
    }
    row.scroll = row.scroll.clamp(0.0, (used - view.width()).max(0.0)).round();
    let left = view.left() - row.scroll;

    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(view));
    ui.set_clip_rect(view.intersect(ui.clip_rect()));
    // The dragged one last: it's above the others.
    for k in (0..tabs.len()).filter(|k| Some(*k) != held).chain(held) {
        let (t, w) = (&tabs[k], widths[k]);
        let id = egui::Id::unique("board-tab").with(t.id);
        let x = match (row.drag.as_ref().filter(|_| Some(k) == held), pointer) {
            (Some(d), Some(p)) => {
                let x = (p.x - d.grab - left).clamp(0.0, (used - w).max(0.0));
                let middle = |k: usize| place[k] + widths[k] * 0.5;
                let to = if k + 1 < tabs.len() && x + w > middle(k + 1) {
                    Some(k + 1)
                } else if k > 0 && x < middle(k - 1) {
                    Some(k - 1)
                } else {
                    None
                };
                actions.move_tab = to.map(|to| (t.slot, tabs[to].slot));
                ctx.request_repaint();
                ctx.animate_value_with_time(id.with("x"), x, 0.0) // it glides to its place from here
            }
            _ => ctx.animate_value_with_time(id.with("x"), place[k], 0.15),
        };
        let rect = Rect::from_min_size(Pos2::new(left + x, view.top()), Vec2::new(w, view.height()));
        if !rect.intersects(view) {
            continue;
        }
        let body = ui.interact(rect, id, egui::Sense::click_and_drag());
        let name = elide(&ctx, &t.name, font.clone(), w - tab_extras(t) + 0.5);
        let tab = board_tab(&mut ui, body, &name, t, Some(k) == held, x_tex);
        if tab.body.drag_started_by(egui::PointerButton::Primary) && tabs.len() > 1 {
            let grab = ctx.input(|i| i.pointer.press_origin()).map_or(0.0, |p| p.x - rect.left());
            row.drag = Some(TabDrag { id: t.id, grab });
        }
        if tab.close.clicked() || tab.body.middle_clicked() {
            actions.close_tab = Some(t.slot);
        } else if tab.body.clicked() && !t.active {
            actions.switch_tab = Some(t.slot);
        }
        if row.drag.is_some() {
            continue; // no tips in the way
        }
        let mut tip = match &t.path {
            Some(p) => p.display().to_string(),
            None => tips[0].clone(),
        };
        if t.saving {
            tip.push_str("\nsaving…");
        }
        if t.dirty {
            tip.push_str("\nunsaved changes");
        }
        tab.body.on_hover_text(tip);
        tab.close.on_hover_text(&tips[1]);
    }
}

struct TabResponse {
    body: egui::Response,
    close: egui::Response,
}

/// "TopBar/Tab", line style: the open board's has a lilac line under it, hovered ones a grey line
/// and a light fill. A lilac dot before the name = that board is live, a white dot after it = unsaved
/// changes. The "x" shows on the open one and on hover.
fn board_tab(ui: &mut egui::Ui, body: egui::Response, name: &str, tab: &TabInfo, held: bool, x_tex: &egui::TextureHandle) -> TabResponse {
    let ctx = ui.ctx().clone();
    let rect = body.rect;
    let inner = rect.shrink2(Vec2::new(1.0, 0.0)); // (2 apart, as drawn)
    let t = hover_t(&ctx, &body);
    // (On whole pixels, as it was drawn: it's so small that it would look soft.)
    let ppp = ctx.pixels_per_point();
    let size = (theme::X_SIZE * ppp).ceil() / ppp;
    let at = Pos2::new(rect.right() - TAB_PAD_R - X_BOX * 0.5, rect.center().y) - size * 0.5;
    let x_rect = Rect::from_min_size((at * ppp).round() / ppp, size);
    let close = ui.interact(x_rect.expand(8.0), body.id.with("close"), egui::Sense::click());

    let p = ui.painter();
    if held {
        p.rect_filled(inner, 0.0, theme::TAB_HELD); // (it's over the others)
    }
    p.rect_filled(inner, 0.0, theme::DARK_GREY.gamma_multiply(0.12 * t));
    let line = Rect::from_min_max(Pos2::new(inner.left(), inner.bottom() - 2.0), inner.max);
    if tab.active {
        p.rect_filled(line, 0.0, theme::LILAC);
    } else if t > 0.0 {
        p.rect_filled(line, 0.0, theme::DARK_GREY.gamma_multiply(0.8 * t));
    }
    let mut x = rect.left() + TAB_PAD_L;
    if tab.live {
        p.circle_filled(Pos2::new(x + LIVE_DOT * 0.5, rect.center().y), LIVE_DOT * 0.5, theme::LIVE);
        x += LIVE_DOT + TAB_GAP;
    }
    let color = if tab.active { theme::WHITE } else { theme::lerp_color(theme::GREY, theme::WHITE, t) };
    let g = galley(&ctx, name, theme::rubik(TAB_TEXT), color);
    let name_w = g.size().x;
    p.galley(Pos2::new(x, rect.center().y - g.size().y * 0.5), g, color);
    x += name_w + TAB_GAP;
    if tab.dirty {
        p.circle_filled(Pos2::new(x + UNSAVED_DOT * 0.5, rect.center().y), UNSAVED_DOT * 0.5, theme::WHITE);
    }
    let shown = if tab.active { 1.0 } else { 0.6 * t }.max(hover_t(&ctx, &close));
    if shown > 0.01 {
        theme::paint_icon(p, x_tex, x_rect, theme::WHITE.gamma_multiply(shown));
    }
    TabResponse { body, close }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_tabs_get_narrower() {
        assert_eq!(fit_widths(&[150.0, 100.0], 300.0), [150.0, 100.0]);
        // The wide ones give, the short one stays.
        assert_eq!(fit_widths(&[250.0, 100.0, 200.0], 400.0), [150.0, 100.0, 150.0]);
        assert_eq!(fit_widths(&[200.0; 10], 500.0), [TAB_MIN; 10]);
        for room in [0.0, 95.0, 333.0, 700.0] {
            let w = fit_widths(&[120.0, 260.0, 95.0, 180.0], room);
            assert!(w.iter().sum::<f32>() <= room.max(4.0 * TAB_MIN), "{room}: {w:?}");
        }
    }

    /// The tabs with a fake mouse: all 150 wide, from x = 50 on.
    struct Clicks {
        ctx: egui::Context,
        time: f64,
        tabs: Vec<TabInfo>,
        row: TabRow,
        width: f32,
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
                let x = ui.ctx().load_texture("x", egui::ColorImage::example(), Default::default());
                let view = Rect::from_min_size(Pos2::new(50.0, 20.0), Vec2::new(self.width, BAR_H));
                egui::Area::new(egui::Id::unique("tabs")).fixed_pos(view.min).show(ui.ctx(), |ui| {
                    ui.allocate_exact_size(view.size(), egui::Sense::hover());
                    tab_row(ui, view, &self.tabs, &x, &mut self.row, &["Not saved yet".into(), "Close".into()], &mut actions);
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
            assert!(self.row.drag.is_none());
        }

        fn order(&self) -> String {
            self.tabs.iter().map(|t| &t.name[..1]).collect()
        }
    }

    #[test]
    fn tabs_are_dragged_like_in_a_browser() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let tab = |slot: usize, name: &str| TabInfo {
            slot,
            id: slot as u64 + 10,
            name: name.repeat(60), // (wider than there's room: all get the same width)
            dirty: false,
            active: slot == 0,
            saving: false,
            path: None,
            team: true,
            live: false,
        };
        let tabs = ["a", "b", "c", "d"].iter().enumerate().map(|(i, n)| tab(i, n)).collect();
        let mut ui = Clicks { ctx, time: 0.0, tabs, row: TabRow::default(), width: 600.0, clicked: None };
        for _ in 0..3 {
            ui.frame(vec![]);
        }
        ui.drag(70.0, 210.0);
        assert_eq!(ui.order(), "bacd");
        ui.drag(70.0, 1100.0); // past the end
        assert_eq!(ui.order(), "acdb");
        ui.drag(520.0, 210.0);
        assert_eq!(ui.order(), "abcd");
        ui.drag(70.0, 100.0); // not far enough
        assert_eq!((ui.order(), ui.clicked), ("abcd".to_string(), None));
        // A click still switches.
        ui.button(220.0, true);
        ui.button(220.0, false);
        assert_eq!(ui.clicked, Some(1));

        // With too little room the row scrolls: to the board that's now showing, and by the wheel.
        ui.width = 200.0;
        ui.tabs.iter_mut().for_each(|t| t.active = t.slot == 3);
        ui.frame(vec![]);
        assert_eq!(ui.row.scroll, 4.0 * TAB_MIN - 200.0);
        ui.tabs.iter_mut().for_each(|t| t.active = t.slot == 0);
        ui.frame(vec![]);
        assert_eq!(ui.row.scroll, 0.0);
    }
}
