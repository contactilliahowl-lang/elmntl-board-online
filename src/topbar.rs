//! The top bar ("TOP BAR" in his Figma file): the menu button, the board tabs, and on the right
//! who's here and whether the board is live. The menu under it is in `hud`.

use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Stroke, Vec2};

use crate::app::{App, Link, TabInfo};
use crate::hud::{EDGE, panel};
use crate::theme;
use crate::ui::{Backdrop, UiActions, backdrop, bar_button, cmd_label, elide, galley, hover_t, ink_on};

const BAR_H: f32 = 36.0;
/// Its lower edge: what must not be under it starts below that.
pub const BOTTOM: f32 = EDGE + BAR_H;
const MENU_BUTTON: f32 = BAR_H;
/// The two thin lines between its parts.
const LINES: Vec2 = Vec2::new(3.2, 20.8);
/// Around the lines after the menu button.
const GAP: f32 = 10.0;

const TAB_TEXT: f32 = 14.4;
/// Left and right in a tab, and between its name and the "x".
const TAB_PAD: f32 = 13.5;
/// Longest name before it's shortened with "…", and how narrow tabs get when there are many.
const TAB_NAME_MAX: f32 = 220.0;
const TAB_MIN: f32 = 120.0;

/// People shown; more are only counted.
const SHOWN_PEERS: usize = 10;
const PEER_R: f32 = 10.8;

/// Where the menu button is.
pub fn menu_button() -> Rect {
    Rect::from_min_size(Pos2::new(EDGE, EDGE), Vec2::splat(MENU_BUTTON))
}

pub fn draw(app: &mut App, ctx: &egui::Context, actions: &mut UiActions) {
    let tex = backdrop(app, true);
    let bar = Rect::from_min_size(Pos2::new(EDGE, EDGE), Vec2::new(ctx.content_rect().width() - 2.0 * EDGE, BAR_H));
    egui::Area::new(egui::Id::unique("top-bar")).fixed_pos(bar.min).constrain(false).show(ctx, |ui| {
        ui.allocate_exact_size(bar.size(), egui::Sense::click());
        ui.painter().add(panel(ctx, &tex, bar, 5.0));
        draw_menu_button(app, ui, &tex);
        // (Its left side is where the tabs have to end.)
        let right = draw_live(app, ui, bar, actions).map_or(bar.right(), |x| x - 2.0) - GAP;
        let left = menu_button().right() + GAP;
        draw_tabs(app, ui, Rect::from_min_max(Pos2::new(left, bar.top()), Pos2::new(right.max(left), bar.bottom())), actions);
    });
}

fn draw_menu_button(app: &mut App, ui: &mut egui::Ui, tex: &Backdrop) {
    let ctx = ui.ctx().clone();
    let (rect, open) = (menu_button(), app.file_menu_open);
    let mut resp = ui.interact(rect, egui::Id::unique("menu-button"), egui::Sense::click());
    let t = if open { 1.0 } else { hover_t(&ctx, &resp) };
    let p = ui.painter();
    p.add(panel(&ctx, tex, rect, 5.0));
    p.rect_filled(rect, 5.0, theme::BUTTON_FILL.gamma_multiply(t));
    for y in [-7.12, -0.4, 6.32] {
        let line = Rect::from_center_size(rect.center() + Vec2::new(0.0, y), Vec2::new(19.76, 1.58));
        p.rect_filled(line, 0.0, theme::lerp_color(theme::GREY, theme::WHITE, t));
    }
    if !open {
        resp = resp.on_hover_text("Menu: files, studio, recent boards, settings");
    }
    if resp.clicked() {
        app.file_menu_open = !open;
    }
}

fn lines(p: &egui::Painter, left: f32, y: f32) {
    for x in [left, left + LINES.x - 0.8] {
        p.rect_filled(Rect::from_min_size(Pos2::new(x, y - LINES.y * 0.5), Vec2::new(0.8, LINES.y)), 0.0, theme::DARK_GREY);
    }
}

// ---------------------------------------------------------------------------
// Right: live
// ---------------------------------------------------------------------------

/// While the showing board is online, from the right: its state, who's here, and what to do when
/// it isn't live. Returns where that starts.
fn draw_live(app: &App, ui: &mut egui::Ui, bar: Rect, actions: &mut UiActions) -> Option<f32> {
    let on = app.online_here()?;
    let ctx = &ui.ctx().clone();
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
    let reason = if let Link::Offline(r) = &on.link { Some(r.as_str()) } else { None };
    // Not by choice: say why without hovering.
    let why = reason.filter(|_| !on.auto && !on.by_choice);

    let room = Rect::from_min_max(bar.min, bar.max - Vec2::new(12.0, 0.0));
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    let shown = ui.scope_builder(egui::UiBuilder::new().max_rect(room).layout(layout), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let g = galley(ctx, label, theme::rubik(12.0), Color32::WHITE);
        let (r, resp) = ui.allocate_exact_size(Vec2::new(7.2 + 4.8 + g.size().x, BAR_H), egui::Sense::hover());
        ui.painter().circle_filled(Pos2::new(r.left() + 3.6, r.center().y), 3.6, dot);
        ui.painter().galley(Pos2::new(r.right() - g.size().x, r.center().y - g.size().y * 0.5), g, Color32::WHITE);
        if let Some(r) = reason {
            resp.on_hover_text(r);
        }
        if !on.peers.is_empty() {
            ui.add_space(8.0);
            let (r, _) = ui.allocate_exact_size(LINES, egui::Sense::hover());
            lines(ui.painter(), r.left(), r.center().y);
            ui.add_space(8.0);
            if on.peers.len() > SHOWN_PEERS {
                ui.label(egui::RichText::new(format!("+{}", on.peers.len() - SHOWN_PEERS)).font(theme::rubik(12.0)).color(theme::GREY));
                ui.add_space(6.0);
            }
            draw_people(app, ui, actions);
        }
        if server_off {
            ui.add_space(12.0);
            actions.start_server |= bar_button(ui, "Start server", true).clicked();
        } else if !live && !waiting && !on.old_copy() {
            ui.add_space(12.0);
            let push = bar_button(ui, "Push update to main", true).on_hover_text("Connect again and add your changes to the live board");
            actions.push_online |= push.clicked();
        }
        if let Some(w) = why {
            ui.add_space(10.0);
            let font = theme::rubik(12.0);
            let text = elide(ctx, w, font.clone(), 420.0);
            ui.label(egui::RichText::new(text).font(font).color(theme::GREY)).on_hover_text(w);
        }
        ui.min_rect().left()
    });
    Some(shown.inner)
}

/// A circle for everyone else here (from the right, so the first one is on the left).
fn draw_people(app: &App, ui: &mut egui::Ui, actions: &mut UiActions) {
    let Some(on) = app.online_here() else { return };
    let ctx = &ui.ctx().clone();
    let now = std::time::Instant::now();
    let host = on.local; // (only the host can give a timeout)
    let right_alt = app.right_alt && host;
    let following = app.follow.as_ref().map(|f| f.peer);
    let people: Vec<_> = on.peers.iter().take(SHOWN_PEERS).collect();
    for (i, (id, p)) in people.into_iter().rev().enumerate() {
        if i > 0 {
            ui.add_space(4.0);
        }
        let timed_out = p.timeout_until.is_some_and(|t| t > now);
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(PEER_R * 2.0), egui::Sense::click());
        let followed = following == Some(*id);
        let ring = if followed { 1.0 } else { hover_t(ctx, &resp) };
        ui.painter().circle_filled(r.center(), PEER_R, p.color);
        if timed_out {
            ui.painter().circle_stroke(r.center(), PEER_R + 1.0, Stroke::new(2.0, theme::TIMEOUT_RED));
            ctx.request_repaint_after(Duration::from_millis(500)); // (to take it off)
        } else if ring > 0.0 {
            let c = if right_alt { theme::TIMEOUT_RED } else { Color32::WHITE };
            ui.painter().circle_stroke(r.center(), PEER_R + 0.8, Stroke::new(1.5, c.gamma_multiply(ring)));
        }
        let initial: String = p.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::rubik(11.0), ink_on(p.color));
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

/// `room`: from the lines after the menu button to where the tabs have to end.
fn draw_tabs(app: &mut App, ui: &mut egui::Ui, room: Rect, actions: &mut UiActions) {
    // Only boards with a file get a tab; the untitled board has none.
    let tabs: Vec<_> = app.tab_infos().into_iter().filter(|t| t.path.is_some() || t.team).collect();
    if tabs.is_empty() {
        app.tab_row.drag = None;
        return;
    }
    lines(ui.painter(), room.left(), room.center().y);
    let view = Rect::from_min_max(Pos2::new(room.left() + LINES.x + GAP, room.top()), room.max);
    if view.width() < 20.0 {
        return; // (a very narrow window)
    }
    let x_tex = theme::Icons::get(&mut app.icons, ui.ctx()).x.clone();
    tab_row(ui, view, &tabs, &x_tex, &mut app.tab_row, actions);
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
fn tab_row(ui: &mut egui::Ui, view: Rect, tabs: &[TabInfo], x_tex: &egui::TextureHandle, row: &mut TabRow, actions: &mut UiActions) {
    let ctx = ui.ctx().clone();
    let font = theme::rubik(TAB_TEXT);
    let around = TAB_PAD * 3.0 + theme::X_SIZE.x;
    let full: Vec<f32> =
        tabs.iter().map(|t| (galley(&ctx, t.name.as_str(), font.clone(), theme::WHITE).size().x.min(TAB_NAME_MAX) + around).ceil()).collect();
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
        let name = elide(&ctx, &t.name, font.clone(), w - around + 0.5);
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

struct TabResponse {
    body: egui::Response,
    close: egui::Response,
}

/// "Sidebar/Tabs": the name and the close "x". Only the showing board's has a fill. Unsaved changes
/// show a dot where the "x" is (the "x" comes back on hover).
fn board_tab(ui: &mut egui::Ui, body: egui::Response, name: &str, tab: &TabInfo, held: bool, x_tex: &egui::TextureHandle) -> TabResponse {
    let ctx = ui.ctx().clone();
    let rect = body.rect;
    let t = hover_t(&ctx, &body);
    // (On whole pixels, as it was drawn: it's so small that it would look soft.)
    let ppp = ctx.pixels_per_point();
    let size = (theme::X_SIZE * ppp).ceil() / ppp;
    let at = Pos2::new(rect.right() - TAB_PAD - theme::X_SIZE.x, rect.center().y - size.y * 0.5);
    let x_rect = Rect::from_min_size((at * ppp).round() / ppp, size);
    let close = ui.interact(x_rect.expand(9.0), body.id.with("close"), egui::Sense::click());

    let p = ui.painter();
    if held {
        p.rect_filled(rect, 0.0, theme::TAB_HELD); // (it's over the others)
    }
    p.rect_filled(rect, 0.0, if tab.active { theme::TAB_ACTIVE } else { theme::BUTTON_FILL.gamma_multiply(t) });
    let color = theme::lerp_color(theme::WHITE, Color32::WHITE, t);
    let g = galley(&ctx, name, theme::rubik(TAB_TEXT), color);
    p.galley(Pos2::new(rect.left() + TAB_PAD, rect.center().y - g.size().y * 0.5), g, color);
    if tab.dirty && !close.hovered() && !body.hovered() {
        p.circle_filled(x_rect.center(), 3.2, theme::WHITE);
    } else {
        theme::paint_icon(p, x_tex, x_rect, theme::lerp_color(theme::WHITE, Color32::WHITE, hover_t(&ctx, &close)));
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
                    tab_row(ui, view, &self.tabs, &x, &mut self.row, &mut actions);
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
