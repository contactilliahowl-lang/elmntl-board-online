//! Comments on an area of the board (Illia: like Figma's, but the area always shows).
//!
//! A comment is a board item (`Item::comment`, media `COMMENT_MEDIA`), so files, undo and live
//! boards carry it like any other. Its area is kept relative to the thing it was made on (its
//! owner), so it follows every move and resize, also those made by apps that don't know
//! comments. Comments are never in the board's R-tree: never selected, hit, aligned or snapped.

use std::collections::HashSet;
use std::sync::Arc;

use glam::DVec2;
use serde::{Deserialize, Serialize};

use egui::{Color32, Pos2, Rect, Stroke, Vec2};

use crate::app::App;
use crate::board::{Board, COMMENT_MEDIA, Item, ItemId};
use crate::tools::Drag;

/// What a comment is saved with as its file in board files: older apps skip it.
pub const FILE_KEY: &str = "comment";

/// Longest text and name that are kept (also checked by the server).
pub const MAX_TEXT: usize = 4000;
pub const MAX_NAME: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Comment {
    pub text: String,
    /// Who wrote it, and their colour (from the profile).
    pub name: String,
    pub color: [u8; 3],
    /// The thing it was made on. None: it stays where it is on the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<ItemId>,
    /// The area in the owner's box: left, top, right, bottom in 0..1 of it.
    #[serde(default)]
    pub area: [f64; 4],
}

impl Comment {
    /// Within the limits (it goes on to everyone).
    pub fn checked(mut self) -> Comment {
        let cut = |s: &mut String, max: usize| {
            if s.len() > max {
                let at = s.floor_char_boundary(max);
                s.truncate(at);
            }
        };
        cut(&mut self.text, MAX_TEXT);
        cut(&mut self.name, MAX_NAME);
        if !self.area.iter().all(|v| v.is_finite()) {
            self.area = [0.0, 0.0, 1.0, 1.0];
        }
        self
    }
}

/// Of `items` (the things a new comment's box `min`..`max` touches, in draw order): the one it
/// overlaps most (share of the box; ties: the one on top). None when it overlaps nothing. Pen
/// lines only when there's nothing else (their box is often much bigger than the line).
pub fn owner_of(items: &[&Item], min: DVec2, max: DVec2) -> Option<ItemId> {
    let solid: Vec<&Item> = items.iter().copied().filter(|it| it.stroke.is_none()).collect();
    best_overlap(if solid.is_empty() { items } else { &solid }, min, max)
}

fn best_overlap(items: &[&Item], min: DVec2, max: DVec2) -> Option<ItemId> {
    let area = ((max - min).x * (max - min).y).max(1e-9);
    let mut best: Option<(f64, ItemId)> = None;
    for it in items.iter().filter(|it| !it.is_comment()) {
        let d = (max.min(it.max()) - min.max(it.pos)).max(DVec2::ZERO);
        let share = d.x * d.y / area;
        if share > 0.0 && best.is_none_or(|b| share >= b.0) {
            best = Some((share, it.id));
        }
    }
    best.map(|b| b.1)
}

/// The box `min`..`max` in 0..1 of `owner`'s box.
pub fn relative(owner: &Item, min: DVec2, max: DVec2) -> [f64; 4] {
    let s = owner.size.max(DVec2::splat(1e-9));
    let (a, b) = ((min - owner.pos) / s, (max - owner.pos) / s);
    [a.x, a.y, b.x, b.y]
}

/// Where a comment's area is now: on its owner, or where it was left.
pub fn area_of(it: &Item, c: &Comment, owner: Option<&Item>) -> (DVec2, DVec2) {
    match owner {
        Some(o) => {
            let [l, t, r, b] = c.area;
            (o.pos + DVec2::new(l, t) * o.size, o.pos + DVec2::new(r, b) * o.size)
        }
        None => (it.pos, it.max()),
    }
}

/// All comments of the board with their areas now (min, max).
pub fn all(board: &mut Board) -> Vec<(ItemId, Arc<Comment>, DVec2, DVec2)> {
    let list: Vec<(Item, Arc<Comment>)> =
        board.items().iter().filter_map(|it| it.comment.clone().map(|c| (it.clone(), c))).collect();
    list.into_iter()
        .map(|(it, c)| {
            let owner = c.owner.and_then(|o| board.get(o).cloned());
            let (min, max) = area_of(&it, &c, owner.as_ref());
            (it.id, c, min, max)
        })
        .collect()
}

/// The comments that go with `ids` when those are deleted.
pub fn owned_by(items: &[Item], ids: &HashSet<ItemId>) -> HashSet<ItemId> {
    items.iter().filter(|it| it.comment.as_ref().is_some_and(|c| c.owner.is_some_and(|o| ids.contains(&o)))).map(|it| it.id).collect()
}

/// A comment being written or edited.
pub struct CommentEdit {
    /// None: a new one, added when it's finished (if it says something).
    pub id: Option<ItemId>,
    pub text: String,
    /// A new one: its box on the board and its owner.
    pub area: (DVec2, DVec2),
    pub owner: Option<ItemId>,
    /// Frames left in which the editor takes the keyboard (as for notes).
    pub focus_frames: u8,
}

/// A comment item (from a file or a live board).
pub fn item(id: ItemId, pos: DVec2, size: DVec2, c: Comment) -> Item {
    let ok = |v: DVec2| if v.is_finite() { v } else { DVec2::ZERO };
    Item {
        id,
        media: COMMENT_MEDIA,
        pos: ok(pos),
        size: ok(size),
        color: [1.0; 3],
        note: None,
        crop: None,
        stroke: None,
        comment: Some(Arc::new(c.checked())),
        links: None,
    }
}

impl App {
    /// The comment tool (C): drag a box to comment on it.
    pub fn set_comment_tool(&mut self, on: bool) {
        if on && self.online.as_ref().is_some_and(|o| !o.can_comment()) {
            self.set_status("The board server needs the newest version for comments");
            return;
        }
        self.tool.comment = on;
        if on {
            self.set_pen(None);
            self.set_frame_tool(false);
            self.tool.note = false;
            self.tool.comment = true; // (those turn it off)
            self.finish_comment();
            self.selection.clear();
        }
        self.window.request_redraw();
    }

    /// Who writes: name and colour from the preferences.
    fn my_look(&self) -> (String, [u8; 3]) {
        (self.profile.name.clone(), self.profile.color.unwrap_or(DEFAULT_COLOR))
    }

    /// The box was drawn (world units): the card opens to type in.
    pub fn start_comment(&mut self, a: DVec2, b: DVec2) {
        let (mut min, mut max) = (a.min(b), a.max(b));
        // A click (or a tiny box): a small box around it.
        if (max - min).max_element() * self.camera.zoom < 12.0 {
            let mid = (min + max) * 0.5;
            let half = DVec2::new(40.0, 40.0) / self.camera.zoom;
            (min, max) = (mid - half, mid + half);
        }
        let near: HashSet<ItemId> = self.board.query_rect(min, max).into_iter().collect();
        let items: Vec<&Item> = self.board.items().iter().filter(|it| near.contains(&it.id)).collect();
        let owner = owner_of(&items, min, max);
        self.tool.comment = false;
        self.comment_edit = Some(CommentEdit { id: None, text: String::new(), area: (min, max), owner, focus_frames: 3 });
        self.window.request_redraw();
    }

    /// Double-click on a comment: edit its text.
    pub fn edit_comment(&mut self, id: ItemId) {
        self.finish_comment();
        let Some(c) = self.board.get(id).and_then(|it| it.comment.clone()) else { return };
        self.comment_edit = Some(CommentEdit { id: Some(id), text: c.text.clone(), area: (DVec2::ZERO, DVec2::ZERO), owner: c.owner, focus_frames: 3 });
        self.window.request_redraw();
    }

    /// Done typing: a new comment goes on the board, an edited one changes (one undo step);
    /// emptied, it's deleted.
    pub fn finish_comment(&mut self) {
        let Some(ed) = self.comment_edit.take() else { return };
        let text = ed.text.trim_end().to_string();
        match ed.id {
            None if text.trim().is_empty() => {}
            None => {
                let (name, color) = self.my_look();
                let (min, max) = ed.area;
                let owner = ed.owner.and_then(|o| self.board.get(o).cloned());
                let area = owner.as_ref().map_or([0.0, 0.0, 1.0, 1.0], |o| relative(o, min, max));
                let c = Comment { text, name, color, owner: owner.map(|o| o.id), area };
                self.board.checkpoint();
                self.board.push_item(item(0, min, max - min, c));
            }
            Some(id) if text.trim().is_empty() => self.delete_comment(id),
            Some(id) => {
                let Some(old) = self.board.get(id).and_then(|it| it.comment.clone()) else { return };
                if old.text == text {
                    return;
                }
                self.board.checkpoint();
                if let Some(it) = self.board.get_mut(id) {
                    it.comment = Some(Arc::new(Comment { text, ..(*old).clone() }.checked()));
                }
            }
        }
        self.window.request_redraw();
    }

    pub fn delete_comment(&mut self, id: ItemId) {
        if self.comment_edit.as_ref().is_some_and(|e| e.id == Some(id)) {
            self.comment_edit = None;
        }
        if self.board.get(id).is_none() {
            return;
        }
        self.board.checkpoint();
        self.board.remove(&HashSet::from([id]));
        self.window.request_redraw();
    }
}

impl App {
    /// The comment card (or its delete button) at a screen point: whether it's the one being
    /// typed in. Clicks there don't reach the board (cards are under the rest of the HUD, where
    /// egui doesn't keep the mouse to itself).
    pub fn comment_card_at(&self, p: DVec2) -> Option<bool> {
        let ppp = self.egui_ctx.pixels_per_point() as f64;
        let at = Pos2::new((p.x / ppp) as f32, (p.y / ppp) as f32);
        self.comment_cards.iter().rev().find(|(r, _)| r.contains(at)).map(|(_, typing)| *typing)
    }
}

/// Shown for someone who didn't pick a colour (the preferences' lilac).
const DEFAULT_COLOR: [u8; 3] = [0xc2, 0xbc, 0xff];
const CARD_W: f32 = 240.0;
const CARD_GAP: f32 = 8.0;
const CARD_FILL: Color32 = Color32::from_rgba_premultiplied(0x1c, 0x1c, 0x21, 0xf0);
const DELETE_RED: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
/// Zoomed out so far that what a comment is on is smaller than this (points): the card fades
/// away and a dot in the writer's colour stays on its corner (click: zoom to it).
/// (Was 120: Illia, 21 Dec, "the comments start to appear really late". Then 48, and 64 since 29 Dec:
/// "a lot of them overlap and they take a lot of space".)
const SHOW_PT: f64 = 64.0;
/// Cards get smaller as you zoom out: full size while what they're on is this big on screen
/// (points), down to `MIN_SCALE` just before they turn into the dot.
const FULL_PT: f64 = 360.0;
const MIN_SCALE: f32 = 0.6;
const DOT_PT: f32 = 12.0;
const SHOW_FREE_PT: f64 = 24.0;
const FADE_SECS: f32 = 0.25;
const TEXT_PT: f32 = 14.0;

/// How big a card is (1 = full) when what it's on is `on_pt` points on screen.
fn card_scale(on_pt: f64) -> f32 {
    let k = ((on_pt - SHOW_PT) / (FULL_PT - SHOW_PT)).clamp(0.0, 1.0) as f32;
    MIN_SCALE + (1.0 - MIN_SCALE) * k
}

/// The text with its links (as in notes), wrapped to the card.
fn text_job(text: &str, ppp: f32) -> egui::text::LayoutJob {
    let [r, g, b] = crate::notes::LINK_COLOR;
    let mut job = crate::ui::note_job(text, egui::FontId::proportional(TEXT_PT), Color32::WHITE, Color32::from_rgb(r, g, b), ppp);
    job.wrap.max_width = CARD_W - 24.0;
    job
}

/// The link at a byte of the text (www. ones open as https).
fn link_at(text: &str, at: usize) -> Option<String> {
    let r = crate::notes::links(text).into_iter().find(|r| r.contains(&at))?;
    let link = &text[r];
    Some(if link.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("www.")) { format!("https://{link}") } else { link.to_string() })
}

/// The comments: each area as a dashed box and its card beside it; the one being written with
/// its text box and the delete button. Cards are under the rest of the HUD.
pub fn draw(app: &mut App, ctx: &egui::Context, ppp: f64) {
    let to_screen = |app: &App, p: DVec2| {
        let s = app.camera.world_to_screen(p);
        Pos2::new((s.x / ppp) as f32, (s.y / ppp) as f32)
    };
    let painter = ctx.layer_painter(egui::LayerId::background());
    let screen = ctx.content_rect();

    // The box being drawn with the tool.
    if let Drag::Comment { start, current } = &app.tool.drag {
        let r = Rect::from_two_pos(Pos2::new((start.x / ppp) as f32, (start.y / ppp) as f32), Pos2::new((current.x / ppp) as f32, (current.y / ppp) as f32));
        dashed_box(&painter, r, 1.0);
    }

    let editing = app.comment_edit.as_ref().map(|e| e.id);
    let mut list: Vec<(Option<ItemId>, Arc<Comment>, DVec2, DVec2)> =
        all(&mut app.board).into_iter().map(|(id, c, min, max)| (Some(id), c, min, max)).collect();
    if let Some(ed) = app.comment_edit.as_ref().filter(|e| e.id.is_none()) {
        let (name, color) = app.my_look();
        let c = Comment { text: String::new(), name, color, owner: ed.owner, area: [0.0; 4] };
        list.push((None, Arc::new(c), ed.area.0, ed.area.1));
    }
    let mut open: Option<ItemId> = None;
    let mut follow: Option<String> = None;
    let cmd = app.cmd();
    app.comment_cards.clear();
    app.comment_link = false;
    let hover = ctx.pointer_hover_pos();
    let mut done = false;
    let mut delete = false;
    for (id, c, min, max) in list {
        let area = Rect::from_two_pos(to_screen(app, min), to_screen(app, max));
        let mine = editing == Some(id);
        let area_id = egui::Id::unique(("comment", id));
        // Zoomed far out (what it's on is small): it fades away, and back in closer.
        // (One on nothing: its own box, which may be small.)
        let owner = c.owner.and_then(|o| app.board.get(o)).map(|o| o.size);
        let big = owner.unwrap_or(max - min).max_element() * app.camera.zoom / ppp >= if owner.is_some() { SHOW_PT } else { SHOW_FREE_PT };
        let t = ctx.animate_bool_with_time(area_id.with("shown"), mine || big, FADE_SECS);
        // (The one being written stays full size.)
        let on_pt = owner.unwrap_or(max - min).max_element() * app.camera.zoom / ppp;
        let scale = if mine { 1.0 } else { card_scale(on_pt) };
        if t < 1.0 && id.is_some() {
            let r = DOT_PT * 0.5;
            let dot = Rect::from_center_size(Pos2::new(area.right() - r * 0.4, area.top() + r * 0.4), Vec2::splat(DOT_PT));
            if screen.intersects(dot) {
                let resp = egui::Area::new(area_id.with("dot")).fixed_pos(dot.min).constrain(false).order(egui::Order::Background).show(ctx, |ui| {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(DOT_PT), egui::Sense::click());
                    let a = 1.0 - t;
                    let [r8, g8, b8] = c.color;
                    let col = Color32::from_rgb(r8, g8, b8);
                    let p = ui.painter();
                    p.circle_filled(rect.center(), r + 1.5, Color32::from_black_alpha(110).gamma_multiply(a));
                    p.circle_filled(rect.center(), r, col.gamma_multiply(a));
                    p.circle_stroke(rect.center(), r, Stroke::new(1.0, Color32::WHITE.gamma_multiply(a)));
                    resp
                });
                app.comment_cards.push((dot, false));
                let resp = resp.inner;
                if t <= 0.0 {
                    let name = if c.name.trim().is_empty() { "Someone" } else { c.name.as_str() };
                    if resp.on_hover_text(format!("{name}: {}", c.text.chars().take(80).collect::<String>())).clicked() {
                        // Zoom in until what it's on fills about half the window.
                        let on = owner.unwrap_or(max - min).max(DVec2::splat(1.0));
                        let zoom = (app.camera.viewport.min_element() * 0.5 / on.max_element()).clamp(app.camera.zoom, crate::camera::MAX_ZOOM);
                        let center = c.owner.and_then(|o| app.board.get(o)).map_or((min + max) * 0.5, |o| o.pos + o.size * 0.5);
                        app.motion.fly_to(&app.camera, center, zoom);
                        app.window.request_redraw();
                    }
                }
            }
        }
        if t <= 0.0 {
            continue;
        }
        let at = Pos2::new(area.right() + CARD_GAP * scale, area.top());
        // (Off screen: a card reaches CARD_W to the right, and some way down.)
        if !mine && !screen.intersects(Rect::from_min_max(area.min, Pos2::new(at.x + CARD_W * scale, area.max.y.max(at.y + 200.0 * scale)))) {
            continue;
        }
        dashed_box(&painter, area, t);
        // (A card takes its clicks: they don't reach the board. Double-click: edit.)
        let sense = if mine || t < 1.0 { egui::Sense::hover() } else { egui::Sense::click() };
        let mut text_at: Option<(Pos2, Arc<egui::Galley>)> = None;
        // Smaller: the card's layer is scaled around its corner (clicks follow it).
        let layer = egui::LayerId::new(egui::Order::Background, area_id);
        let zoomed = egui::emath::TSTransform::new(at.to_vec2() * (1.0 - scale), scale);
        ctx.set_transform_layer(layer, zoomed);
        let shown = egui::Area::new(area_id).fixed_pos(at).constrain(false).order(egui::Order::Background).sense(sense).show(ctx, |ui| {
            ui.multiply_opacity(t);
            egui::Frame::new().fill(CARD_FILL).corner_radius(10.0).inner_margin(egui::Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.set_max_width(CARD_W - 24.0);
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    let [r, g, b] = c.color;
                    ui.painter().circle_filled(dot.center(), 4.5, Color32::from_rgb(r, g, b));
                    let name = if c.name.trim().is_empty() { "Someone" } else { c.name.as_str() };
                    ui.label(egui::RichText::new(name).size(12.0).color(Color32::from_gray(0xb4)));
                });
                ui.add_space(2.0);
                if mine {
                    let Some(ed) = app.comment_edit.as_mut() else { return };
                    // Enter: done (Shift+Enter: a new line).
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
                        done = true;
                    }
                    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
                        ui.ctx().fonts_mut(|f| f.layout_job(text_job(buf.as_str(), ppp as f32)))
                    };
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut ed.text)
                            .layouter(&mut layouter)
                            .font(egui::FontId::proportional(TEXT_PT))
                            .text_color(Color32::WHITE)
                            .frame(egui::Frame::NONE)
                            .desired_width(CARD_W - 24.0)
                            .desired_rows(1)
                            .char_limit(MAX_TEXT)
                            .hint_text(egui::RichText::new("Write a comment…").color(Color32::from_gray(0x80))),
                    );
                    if ed.focus_frames > 0 {
                        resp.request_focus();
                        ed.focus_frames -= 1;
                        ctx.request_repaint();
                    } else if resp.lost_focus() {
                        done = true;
                    }
                } else {
                    let (pos, galley, _) = egui::Label::new(text_job(&c.text, ppp as f32)).selectable(false).layout_in_ui(ui);
                    ui.painter().galley(pos, galley.clone(), Color32::WHITE);
                    text_at = Some((pos, galley));
                }
            })
        });
        let card = zoomed.mul_rect(shown.response.rect);
        app.comment_cards.push((card, mine));
        if !mine {
            if shown.response.double_clicked() {
                open = id;
            }
            // Ctrl+click on a link opens it (as on notes).
            if cmd
                && let (Some(p), Some((pos, galley))) = (hover.filter(|p| card.contains(*p)).map(|p| zoomed.inverse() * p), &text_at)
                && galley.rect.translate(pos.to_vec2()).contains(p)
            {
                let ch = galley.cursor_from_pos(p - *pos).index.0;
                let byte = c.text.char_indices().nth(ch).map_or(c.text.len(), |(i, _)| i);
                if let Some(link) = link_at(&c.text, byte) {
                    app.comment_link = true;
                    if shown.response.clicked() {
                        follow = Some(link);
                    }
                }
            }
            continue;
        }
        // The delete button, left of the card.
        let size = 30.0;
        let at = Pos2::new(card.left() - CARD_GAP - size, card.top());
        app.comment_cards.push((Rect::from_min_size(at, Vec2::splat(size)), false));
        egui::Area::new(area_id.with("delete")).fixed_pos(at).constrain(false).order(egui::Order::Background).show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
            let fill = if resp.hovered() { DELETE_RED.gamma_multiply(1.15) } else { DELETE_RED };
            ui.painter().rect_filled(rect, 8.0, fill);
            trash_icon(ui.painter(), rect.center(), Color32::WHITE);
            if resp.on_hover_text("Delete the comment").clicked() {
                delete = true;
            }
        });
    }
    if delete {
        match app.comment_edit.as_ref().and_then(|e| e.id) {
            Some(id) => app.delete_comment(id),
            None => app.comment_edit = None,
        }
    } else if done {
        app.finish_comment();
    }
    if let Some(id) = open {
        app.edit_comment(id);
    }
    if let Some(url) = follow {
        app.open_link(&url);
    }
}

/// The commented area: a white dashed box with rounded corners (on a dark one, so it shows on
/// light pictures too).
fn dashed_box(painter: &egui::Painter, r: Rect, t: f32) {
    let rad = 6.0f32.min(r.width() / 2.0).min(r.height() / 2.0);
    let mut pts = Vec::with_capacity(24);
    let corners = [(r.right_top() + Vec2::new(-rad, rad), -90.0f32), (r.right_bottom() + Vec2::new(-rad, -rad), 0.0), (r.left_bottom() + Vec2::new(rad, -rad), 90.0), (r.left_top() + Vec2::new(rad, rad), 180.0)];
    for (c, from) in corners {
        for k in 0..=4 {
            let a = (from + 22.5 * k as f32).to_radians();
            pts.push(c + Vec2::new(a.cos(), a.sin()) * rad);
        }
    }
    pts.push(pts[0]);
    painter.extend(egui::Shape::dashed_line(&pts, Stroke::new(3.0, Color32::from_black_alpha(70).gamma_multiply(t)), 6.0, 4.0));
    painter.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.5, Color32::WHITE.gamma_multiply(t)), 6.0, 4.0));
}

/// A bin (as on the other delete buttons).
fn trash_icon(p: &egui::Painter, c: Pos2, col: Color32) {
    let stroke = Stroke::new(1.4, col);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    p.line_segment([at(-6.0, -4.0), at(6.0, -4.0)], stroke);
    p.add(egui::Shape::line(vec![at(-2.4, -4.0), at(-2.4, -6.3), at(2.4, -6.3), at(2.4, -4.0)], stroke));
    p.add(egui::Shape::line(vec![at(-4.7, -4.0), at(-4.0, 6.3), at(4.0, 6.3), at(4.7, -4.0)], stroke));
    for x in [-1.5, 1.5] {
        p.line_segment([at(x, -1.2), at(x, 3.6)], stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: ItemId, x: f64, y: f64, w: f64, h: f64) -> Item {
        Item { id, media: 7, pos: DVec2::new(x, y), size: DVec2::new(w, h), color: [1.0; 3], note: None, crop: None, stroke: None, comment: None, links: None }
    }

    #[test]
    fn owner_is_what_the_box_covers_most() {
        let frame = item(1, 0.0, 0.0, 1920.0, 1080.0);
        let photo = item(2, 100.0, 100.0, 300.0, 200.0);
        let beside = item(3, 2000.0, 0.0, 300.0, 300.0);
        let all = [&frame, &photo, &beside];
        // Around the photo on the frame: both covered all over -> the one on top.
        assert_eq!(owner_of(&all, DVec2::new(120.0, 120.0), DVec2::new(380.0, 280.0)), Some(2));
        // A bigger box on the frame: the frame.
        assert_eq!(owner_of(&all, DVec2::new(50.0, 50.0), DVec2::new(900.0, 600.0)), Some(1));
        // Mostly on the photo beside it.
        assert_eq!(owner_of(&all, DVec2::new(1900.0, 0.0), DVec2::new(2200.0, 100.0)), Some(3));
        // Nothing there.
        assert_eq!(owner_of(&all, DVec2::new(5000.0, 0.0), DVec2::new(5100.0, 100.0)), None);
    }

    #[test]
    fn area_follows_its_owner() {
        let mut owner = item(1, 100.0, 100.0, 200.0, 100.0);
        let rel = relative(&owner, DVec2::new(150.0, 120.0), DVec2::new(250.0, 180.0));
        assert_eq!(rel, [0.25, 0.2, 0.75, 0.8]);
        let c = Comment { text: "x".into(), name: "a".into(), color: [0; 3], owner: Some(1), area: rel };
        let it = item(9, 150.0, 120.0, 100.0, 60.0);
        // Moved and twice as big.
        owner.pos = DVec2::new(1000.0, 0.0);
        owner.size *= 2.0;
        assert_eq!(area_of(&it, &c, Some(&owner)), (DVec2::new(1100.0, 40.0), DVec2::new(1300.0, 160.0)));
        // Owner gone: where it was made.
        assert_eq!(area_of(&it, &c, None), (DVec2::new(150.0, 120.0), DVec2::new(250.0, 180.0)));
    }

    #[test]
    fn deleting_a_thing_deletes_its_comments() {
        let mut board = Board::new();
        let photo = board.push_item(item_at(0.0));
        let other = board.push_item(item_at(500.0));
        let c = |owner| Comment { text: "x".into(), name: "a".into(), color: [0; 3], owner: Some(owner), area: [0.0, 0.0, 1.0, 1.0] };
        let on_photo = board.push_item(super::item(0, DVec2::ZERO, DVec2::ONE, c(photo)));
        let on_other = board.push_item(super::item(0, DVec2::ZERO, DVec2::ONE, c(other)));
        board.checkpoint();
        board.remove(&HashSet::from([photo]));
        assert!(board.get(on_photo).is_none() && board.get(on_other).is_some());
        // Comments are never hit or picked by a box.
        assert_eq!(board.query_rect(DVec2::splat(-10.0), DVec2::splat(1000.0)), vec![other]);
        board.undo();
        assert!(board.get(photo).is_some() && board.get(on_photo).is_some());
    }

    fn item_at(x: f64) -> Item {
        item(0, x, 0.0, 100.0, 100.0)
    }

    #[test]
    fn cards_shrink_when_zoomed_out() {
        assert_eq!(card_scale(1000.0), 1.0);
        assert_eq!(card_scale(FULL_PT), 1.0);
        assert_eq!(card_scale(SHOW_PT), MIN_SCALE);
        let mid = card_scale((SHOW_PT + FULL_PT) / 2.0);
        assert!(mid > MIN_SCALE && mid < 1.0);
    }

    #[test]
    fn limits_hold() {
        let c = Comment { text: "é".repeat(MAX_TEXT), name: "n".repeat(500), color: [0; 3], owner: None, area: [f64::NAN; 4] }.checked();
        assert!(c.text.len() <= MAX_TEXT && c.name.len() == MAX_NAME);
        assert_eq!(c.area, [0.0, 0.0, 1.0, 1.0]);
    }
}
