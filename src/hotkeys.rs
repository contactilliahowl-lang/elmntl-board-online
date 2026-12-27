//! Changeable shortcuts: Preferences > Hotkeys (27 Dec, Illia: "changable hotkeys in settings", he
//! picked design B in Figma, "make sure it supports ctrl+x shift+x alt+x like binds").
//!
//! Every action has two places for a shortcut. A shortcut is one key with any of Ctrl (Cmd on a
//! Mac), Shift and Alt. Keys are physical key codes, so they work with the Ukrainian layout too.
//! Only what differs from the defaults is saved (settings.json, `Prefs::hotkeys`), so new defaults
//! in a later version reach everyone who didn't change that action.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use winit::keyboard::KeyCode as K;

/// One key with its modifiers. `ctrl` is Cmd on a Mac (`App::cmd`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Combo {
    pub key: K,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// The keys a shortcut can use, with the names shown and saved. No name has a '+' in it.
const KEYS: &[(K, &str)] = &[
    (K::KeyA, "A"), (K::KeyB, "B"), (K::KeyC, "C"), (K::KeyD, "D"), (K::KeyE, "E"), (K::KeyF, "F"),
    (K::KeyG, "G"), (K::KeyH, "H"), (K::KeyI, "I"), (K::KeyJ, "J"), (K::KeyK, "K"), (K::KeyL, "L"),
    (K::KeyM, "M"), (K::KeyN, "N"), (K::KeyO, "O"), (K::KeyP, "P"), (K::KeyQ, "Q"), (K::KeyR, "R"),
    (K::KeyS, "S"), (K::KeyT, "T"), (K::KeyU, "U"), (K::KeyV, "V"), (K::KeyW, "W"), (K::KeyX, "X"),
    (K::KeyY, "Y"), (K::KeyZ, "Z"),
    (K::Digit0, "0"), (K::Digit1, "1"), (K::Digit2, "2"), (K::Digit3, "3"), (K::Digit4, "4"),
    (K::Digit5, "5"), (K::Digit6, "6"), (K::Digit7, "7"), (K::Digit8, "8"), (K::Digit9, "9"),
    (K::F1, "F1"), (K::F2, "F2"), (K::F3, "F3"), (K::F4, "F4"), (K::F5, "F5"), (K::F6, "F6"),
    (K::F7, "F7"), (K::F8, "F8"), (K::F9, "F9"), (K::F10, "F10"), (K::F11, "F11"), (K::F12, "F12"),
    (K::ArrowLeft, "Left"), (K::ArrowRight, "Right"), (K::ArrowUp, "Up"), (K::ArrowDown, "Down"),
    (K::Home, "Home"), (K::End, "End"), (K::PageUp, "PgUp"), (K::PageDown, "PgDn"),
    (K::Insert, "Ins"), (K::Delete, "Delete"), (K::Backspace, "Backspace"), (K::Enter, "Enter"),
    (K::Tab, "Tab"), (K::Space, "Space"), (K::Escape, "Esc"),
    (K::BracketLeft, "["), (K::BracketRight, "]"), (K::Semicolon, ";"), (K::Quote, "'"),
    (K::Comma, ","), (K::Period, "."), (K::Slash, "/"), (K::Backslash, "\\"), (K::Minus, "-"),
    (K::Equal, "="), (K::Backquote, "`"),
    (K::Numpad0, "Num 0"), (K::Numpad1, "Num 1"), (K::Numpad2, "Num 2"), (K::Numpad3, "Num 3"),
    (K::Numpad4, "Num 4"), (K::Numpad5, "Num 5"), (K::Numpad6, "Num 6"), (K::Numpad7, "Num 7"),
    (K::Numpad8, "Num 8"), (K::Numpad9, "Num 9"), (K::NumpadEnter, "Num Enter"),
    (K::NumpadAdd, "Num plus"), (K::NumpadSubtract, "Num minus"), (K::NumpadMultiply, "Num *"),
    (K::NumpadDivide, "Num /"), (K::NumpadDecimal, "Num ."),
];

pub fn key_name(k: K) -> Option<&'static str> {
    KEYS.iter().find(|(c, _)| *c == k).map(|(_, n)| *n)
}

/// Ctrl, Shift, Alt and Win on their own: never a shortcut, they wait for a key.
pub fn is_modifier(k: K) -> bool {
    matches!(
        k,
        K::ControlLeft | K::ControlRight | K::ShiftLeft | K::ShiftRight | K::AltLeft | K::AltRight | K::SuperLeft | K::SuperRight | K::Meta | K::Hyper | K::Fn | K::CapsLock
    )
}

impl Combo {
    pub fn new(key: K, ctrl: bool, shift: bool, alt: bool) -> Combo {
        Combo { key, ctrl, shift, alt }
    }

    /// "Ctrl+Shift+Z", "Alt+X", "Space". Saved like that ("Ctrl" also on a Mac).
    pub fn parse(s: &str) -> Option<Combo> {
        let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let name = parts.pop()?;
        let key = KEYS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name))?.0;
        let mut c = Combo::new(key, false, false, false);
        for m in parts {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "cmd" => c.ctrl = true,
                "shift" => c.shift = true,
                "alt" => c.alt = true,
                _ => return None,
            }
        }
        Some(c)
    }

    /// Modifiers first, then the key, each one a cap on screen.
    pub fn parts(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.ctrl {
            v.push(crate::ui::cmd_label());
        }
        if self.shift {
            v.push("Shift");
        }
        if self.alt {
            v.push("Alt");
        }
        v.push(key_name(self.key).unwrap_or("?"));
        v
    }

    pub fn label(&self) -> String {
        self.parts().join("+")
    }

    fn saved(&self) -> String {
        let mut s = String::new();
        for (on, m) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            if on {
                s.push_str(m);
            }
        }
        s.push_str(key_name(self.key).unwrap_or("?"));
        s
    }

    fn bare(self) -> Combo {
        Combo::new(self.key, false, false, false)
    }
}

/// Why a shortcut can't be used (None: it can).
pub fn refused(c: Combo) -> Option<&'static str> {
    if c.key == K::Escape {
        return Some("Esc always cancels, it can't be a shortcut");
    }
    if key_name(c.key).is_none() {
        return Some("This key can't be a shortcut");
    }
    if c.ctrl && c.alt {
        return Some("Ctrl+Alt types letters on some keyboards (AltGr): pick another");
    }
    if c.alt && matches!(c.key, K::F4 | K::Tab | K::Space) {
        return Some("Windows uses this one");
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Tools,
    Edit,
    View,
    Videos,
    Files,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::Tools, Group::Edit, Group::View, Group::Videos, Group::Files];

    pub fn name(self) -> &'static str {
        match self {
            Group::Tools => "Tools",
            Group::Edit => "Edit",
            Group::View => "View",
            Group::Videos => "Videos",
            Group::Files => "Files and tabs",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Select,
    Frame,
    Pen,
    Eraser,
    Rect,
    Ellipse,
    Arrow,
    Comment,
    Note,
    Undo,
    Redo,
    SelectAll,
    Duplicate,
    Copy,
    CopyItems,
    Paste,
    Delete,
    Edit,
    Front,
    Back,
    Fit,
    RealSize,
    Pan,
    Help,
    Stats,
    Play,
    PlayAll,
    PrevFrame,
    NextFrame,
    Back1s,
    Fwd1s,
    Start,
    NewBoard,
    Open,
    Save,
    SaveCopy,
    CloseTab,
    NextTab,
    PrevTab,
}

pub struct Info {
    pub action: Action,
    /// Saved in settings.json: never change one.
    pub id: &'static str,
    pub name: &'static str,
    pub group: Group,
    defaults: [&'static str; 2],
}

const fn info(action: Action, id: &'static str, name: &'static str, group: Group, defaults: [&'static str; 2]) -> Info {
    Info { action, id, name, group, defaults }
}

/// In the order they're listed. The defaults are the keys the app had before they could change.
pub static ACTIONS: [Info; 39] = {
    use Action as A;
    use Group as G;
    [
        info(A::Select, "select", "Select", G::Tools, ["V", ""]),
        info(A::Frame, "frame", "Frame", G::Tools, ["R", ""]),
        info(A::Pen, "pen", "Pen", G::Tools, ["B", ""]),
        info(A::Eraser, "eraser", "Eraser", G::Tools, ["E", ""]),
        info(A::Rect, "rect", "Rectangle", G::Tools, ["Shift+R", ""]),
        info(A::Ellipse, "ellipse", "Circle", G::Tools, ["O", ""]),
        info(A::Arrow, "arrow", "Arrow", G::Tools, ["L", ""]),
        info(A::Comment, "comment", "Comment", G::Tools, ["C", ""]),
        info(A::Note, "note", "Text note", G::Tools, ["T", ""]),
        info(A::Undo, "undo", "Undo", G::Edit, ["Ctrl+Z", ""]),
        info(A::Redo, "redo", "Redo", G::Edit, ["Ctrl+Shift+Z", "Ctrl+Y"]),
        info(A::SelectAll, "select_all", "Select all", G::Edit, ["Ctrl+A", ""]),
        info(A::Duplicate, "duplicate", "Duplicate", G::Edit, ["Ctrl+D", ""]),
        info(A::Copy, "copy", "Copy", G::Edit, ["Ctrl+C", ""]),
        info(A::CopyItems, "copy_items", "Copy for another board", G::Edit, ["Ctrl+Shift+C", ""]),
        info(A::Paste, "paste", "Paste", G::Edit, ["Ctrl+V", ""]),
        info(A::Delete, "delete", "Delete", G::Edit, ["Delete", "Backspace"]),
        info(A::Edit, "edit", "Edit note or arrow", G::Edit, ["Enter", "Num Enter"]),
        info(A::Front, "front", "Bring to front", G::Edit, ["]", ""]),
        info(A::Back, "back", "Send to back", G::Edit, ["[", ""]),
        info(A::Fit, "fit", "Fit all in view", G::View, ["F", ""]),
        info(A::RealSize, "real_size", "Zoom to 100%", G::View, ["0", "Num 0"]),
        info(A::Pan, "pan", "Pan (hold, drag)", G::View, ["Space", ""]),
        info(A::Help, "help", "Help", G::View, ["F1", ""]),
        info(A::Stats, "stats", "Numbers overlay", G::View, ["F3", ""]),
        info(A::Play, "play", "Play / pause selected", G::Videos, ["P", ""]),
        info(A::PlayAll, "play_all", "Play / pause all", G::Videos, ["Shift+P", ""]),
        info(A::PrevFrame, "prev_frame", "Previous frame", G::Videos, ["Left", ""]),
        info(A::NextFrame, "next_frame", "Next frame", G::Videos, ["Right", ""]),
        info(A::Back1s, "back_1s", "Back 1 second", G::Videos, ["Shift+Left", ""]),
        info(A::Fwd1s, "forward_1s", "Forward 1 second", G::Videos, ["Shift+Right", ""]),
        info(A::Start, "start", "Back to the start", G::Videos, ["Home", ""]),
        info(A::NewBoard, "new_board", "New board", G::Files, ["Ctrl+N", ""]),
        info(A::Open, "open", "Open board or media", G::Files, ["Ctrl+O", ""]),
        info(A::Save, "save", "Save", G::Files, ["Ctrl+S", ""]),
        info(A::SaveCopy, "save_copy", "Save a copy", G::Files, ["Ctrl+Shift+S", ""]),
        info(A::CloseTab, "close_tab", "Close tab", G::Files, ["Ctrl+W", ""]),
        info(A::NextTab, "next_tab", "Next tab", G::Files, ["Ctrl+Tab", "Ctrl+PgDn"]),
        info(A::PrevTab, "prev_tab", "Previous tab", G::Files, ["Ctrl+Shift+Tab", "Ctrl+PgUp"]),
    ]
};

pub fn info_of(a: Action) -> &'static Info {
    ACTIONS.iter().find(|i| i.action == a).expect("every action is listed")
}

/// Held down, these go on (stepping through frames, undoing many).
pub fn repeats(a: Action) -> bool {
    matches!(a, Action::Undo | Action::Redo | Action::PrevFrame | Action::NextFrame | Action::Back1s | Action::Fwd1s)
}

/// What can't be changed (mouse moves and Esc), shown with a lock: (what, how).
pub const FIXED: [(&str, &str); 10] = [
    ("Zoom", "Scroll / pinch"),
    ("Pan", "Middle or right drag"),
    ("Size of the pen, eraser, arrow, corners", "Ctrl+scroll"),
    ("Crop a photo", "Ctrl+drag a side or corner"),
    ("Select frames only", "Ctrl+drag a box"),
    ("Pick a colour", "Alt+click"),
    ("Open a link in a note", "Ctrl+click"),
    ("Straight line, several frames", "Shift"),
    ("Timeout (who runs the studio)", "Right Alt+click"),
    ("Back to the mouse, cancel", "Esc"),
];

pub type Slots = [Option<Combo>; 2];

/// The changed ones: action id -> its two shortcuts ("" = none). The rest are the defaults.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(transparent)]
pub struct Hotkeys {
    changed: BTreeMap<String, [String; 2]>,
}

fn defaults(i: &Info) -> Slots {
    i.defaults.map(Combo::parse)
}

impl Hotkeys {
    pub fn get(&self, a: Action) -> Slots {
        let i = info_of(a);
        match self.changed.get(i.id) {
            Some(s) => [Combo::parse(&s[0]), Combo::parse(&s[1])],
            None => defaults(i),
        }
    }

    pub fn defaults(a: Action) -> Slots {
        defaults(info_of(a))
    }

    pub fn is_changed(&self, a: Action) -> bool {
        self.get(a) != Self::defaults(a)
    }

    pub fn changed_count(&self) -> usize {
        ACTIONS.iter().filter(|i| self.is_changed(i.action)).count()
    }

    pub fn set(&mut self, a: Action, slots: Slots) {
        let i = info_of(a);
        // Pan: only the key (it's held while dragging, whatever else is down).
        let slots = if a == Action::Pan { slots.map(|s| s.map(Combo::bare)) } else { slots };
        // The same twice: once is enough.
        let slots = if slots[0].is_some() && slots[0] == slots[1] { [slots[0], None] } else { slots };
        if slots == defaults(i) {
            self.changed.remove(i.id);
        } else {
            self.changed.insert(i.id.to_string(), slots.map(|s| s.map_or(String::new(), |c| c.saved())));
        }
    }

    pub fn reset(&mut self, a: Action) {
        self.changed.remove(info_of(a).id);
    }

    pub fn reset_all(&mut self) {
        self.changed.clear();
    }

    /// Who has this shortcut, and in which place. Pan answers to its key with anything held.
    pub fn owner(&self, c: Combo) -> Option<(Action, usize)> {
        let mut pan = None;
        for i in &ACTIONS {
            for (n, s) in self.get(i.action).into_iter().enumerate() {
                let Some(s) = s else { continue };
                if s == c {
                    return Some((i.action, n));
                }
                if i.action == Action::Pan && s.key == c.key {
                    pan = Some((i.action, n));
                }
            }
        }
        pan
    }

    /// The pressed shortcut's action (Pan is `is_pan_key`).
    pub fn action_for(&self, c: Combo) -> Option<Action> {
        ACTIONS.iter().map(|i| i.action).filter(|a| *a != Action::Pan).find(|a| self.get(*a).contains(&Some(c)))
    }

    pub fn is_pan_key(&self, k: K) -> bool {
        self.get(Action::Pan).iter().flatten().any(|c| c.key == k)
    }

    /// `c` goes to `a`'s place `slot`. Whoever had it gets `a`'s old shortcut there (`swap`) or none.
    pub fn assign(&mut self, a: Action, slot: usize, c: Combo, swap: bool) {
        let c = if a == Action::Pan { c.bare() } else { c };
        let old = self.get(a)[slot];
        if let Some((b, bs)) = self.owner(c).filter(|o| *o != (a, slot)) {
            let mut theirs = self.get(b);
            theirs[bs] = if swap { old } else { None };
            self.set(b, theirs);
        }
        let mut mine = self.get(a);
        mine[slot] = Some(c);
        self.set(a, mine);
    }

    pub fn clear(&mut self, a: Action, slot: usize) {
        let mut s = self.get(a);
        s[slot] = None;
        self.set(a, s);
    }

    /// For tips: "Ctrl+Shift+Z / Ctrl+Y" ("" with none).
    pub fn label(&self, a: Action) -> String {
        self.get(a).iter().flatten().map(Combo::label).collect::<Vec<_>>().join(" / ")
    }

    /// "Name (Key)", or just the name with no key.
    pub fn tip(&self, name: &str, a: Action) -> String {
        match self.get(a)[0] {
            Some(c) => format!("{name} ({})", c.label()),
            None => name.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> Combo {
        Combo::parse(s).unwrap()
    }

    #[test]
    fn defaults_parse_and_never_clash() {
        let h = Hotkeys::default();
        let mut seen = std::collections::HashSet::new();
        for i in &ACTIONS {
            for (n, d) in i.defaults.iter().enumerate() {
                if d.is_empty() {
                    continue;
                }
                let combo = Combo::parse(d).unwrap_or_else(|| panic!("{} can't be read", d));
                assert!(refused(combo).is_none(), "{d}");
                assert!(seen.insert(combo), "{d} twice");
                assert_eq!(h.owner(combo), Some((i.action, n)));
            }
        }
        let ids: std::collections::HashSet<_> = ACTIONS.iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), ACTIONS.len());
        assert_eq!(h.changed_count(), 0);
    }

    #[test]
    fn modifiers_are_exact() {
        let h = Hotkeys::default();
        assert_eq!(h.action_for(c("P")), Some(Action::Play));
        assert_eq!(h.action_for(c("Shift+P")), Some(Action::PlayAll));
        assert_eq!(h.action_for(c("Alt+P")), None);
        assert_eq!(h.action_for(c("Ctrl+P")), None);
        assert_eq!(h.action_for(c("Ctrl+Shift+Z")), Some(Action::Redo));
        assert_eq!(h.action_for(c("Ctrl+Y")), Some(Action::Redo));
        assert!(h.is_pan_key(K::Space));
    }

    #[test]
    fn ctrl_shift_alt_round_trip() {
        for s in ["Ctrl+X", "Shift+X", "Alt+X", "Ctrl+Shift+X", "Shift+Alt+F5", "Num plus", "\\", "Ctrl+Num 0"] {
            assert_eq!(c(s).saved(), s);
        }
        assert_eq!(Combo::parse("ctrl+shift+x"), Some(Combo::new(K::KeyX, true, true, false)));
        assert_eq!(Combo::parse("Hyper+X"), None);
        assert_eq!(Combo::parse("Nope"), None);
        let mut h = Hotkeys::default();
        h.assign(Action::Pen, 1, c("Alt+X"), false);
        h.assign(Action::Eraser, 0, c("Shift+X"), false);
        h.assign(Action::Comment, 1, c("Ctrl+X"), false);
        let json = serde_json::to_string(&h).unwrap();
        let back: Hotkeys = serde_json::from_str(&json).unwrap();
        assert_eq!(back, h);
        assert_eq!(back.action_for(c("Alt+X")), Some(Action::Pen));
        assert_eq!(back.action_for(c("Shift+X")), Some(Action::Eraser));
        assert_eq!(back.action_for(c("Ctrl+X")), Some(Action::Comment));
        assert_eq!(back.action_for(c("X")), None);
    }

    #[test]
    fn swap_and_replace() {
        let mut h = Hotkeys::default();
        // P for the pen: Play gets B (swap) ...
        h.assign(Action::Pen, 0, c("P"), true);
        assert_eq!(h.get(Action::Pen)[0], Some(c("P")));
        assert_eq!(h.get(Action::Play)[0], Some(c("B")));
        assert_eq!(h.changed_count(), 2);
        // ... or nothing (replace).
        h.reset_all();
        h.assign(Action::Pen, 0, c("P"), false);
        assert_eq!(h.get(Action::Play)[0], None);
        assert_eq!(h.action_for(c("P")), Some(Action::Pen));
        h.reset(Action::Play);
        h.reset(Action::Pen);
        assert_eq!(h, Hotkeys::default());
    }

    #[test]
    fn back_to_default_saves_nothing() {
        let mut h = Hotkeys::default();
        h.assign(Action::Rect, 0, c("U"), false);
        assert!(h.is_changed(Action::Rect));
        h.assign(Action::Rect, 0, c("Shift+R"), false);
        assert_eq!(h, Hotkeys::default());
        assert_eq!(serde_json::to_string(&h).unwrap(), "{}");
    }

    #[test]
    fn pan_is_only_a_key() {
        let mut h = Hotkeys::default();
        // Shift+Space would also pan: it's Pan's.
        assert_eq!(h.owner(c("Shift+Space")), Some((Action::Pan, 0)));
        h.assign(Action::Pan, 0, c("Ctrl+G"), false);
        assert_eq!(h.get(Action::Pan)[0], Some(c("G")));
        assert!(h.is_pan_key(K::KeyG) && !h.is_pan_key(K::Space));
        // Swapping a pan key onto another action: it was only a key there too.
        h.assign(Action::Fit, 0, c("G"), true);
        assert_eq!(h.get(Action::Pan)[0], Some(c("F")));
    }

    #[test]
    fn refused_ones() {
        assert!(refused(c("Esc")).is_some());
        assert!(refused(c("Ctrl+Alt+X")).is_some());
        assert!(refused(c("Alt+F4")).is_some());
        assert!(refused(c("Alt+X")).is_none());
        assert!(refused(c("Ctrl+Shift+Alt+X")).is_some());
    }

    #[test]
    fn unknown_saved_keys_are_none() {
        let h: Hotkeys = serde_json::from_str(r#"{"pen":["Wat",""],"nope":["X",""]}"#).unwrap();
        assert_eq!(h.get(Action::Pen), [None, None]);
        assert_eq!(h.action_for(c("X")), None);
    }
}
