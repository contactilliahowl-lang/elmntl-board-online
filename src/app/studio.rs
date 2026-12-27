//! Studios: board servers this PC knows (its own, and joined ones). The app keeps one light
//! connection to each (the "lobby") for the list of shared boards and who is on them; the
//! boards themselves are in `sync.rs`.

use super::sync::{Link, retry_delay};
use super::*;
use crate::online::client::{Conn, Event, Target};
use crate::online::config::{self, Joined, ServerConfig};
use crate::online::proto::{self, BoardInfo, Msg, RefuseKind};

/// How often the app looks whether this PC has a board server now.
const LOOK_EVERY: Duration = Duration::from_secs(2);

pub struct Studio {
    pub addr: String,
    pub code: String,
    /// The server on this PC.
    pub local: bool,
    pub link: Link,
    pub boards: Vec<BoardInfo>,
    /// It said no for good (link was reset, versions don't match).
    pub refused: bool,
    /// Invited to one board (its own code): the list has just that board.
    pub guest: bool,
    /// Just invited: open the board when the list comes.
    open_first: bool,
    /// This app's key for the studio, and whether the server knows it (`config::Joined`).
    key: Option<String>,
    member: bool,
    conn: Option<Conn>,
    retry_at: Option<Instant>,
    tries: u32,
}

impl Studio {
    /// The code for the handshake, and the key to hand over: a member comes in with its own key; before
    /// that (or on a server from before members), with the link, handing its key over.
    pub(super) fn hello_codes(&self) -> (String, Option<String>) {
        match &self.key {
            Some(k) if !self.guest && !self.local && self.member => (k.clone(), None),
            Some(k) if !self.guest && !self.local => (self.code.clone(), Some(k.clone())),
            _ => (self.code.clone(), None),
        }
    }

    fn new(addr: String, code: String, local: bool) -> Studio {
        Studio {
            addr,
            code,
            local,
            link: Link::Connecting,
            boards: Vec::new(),
            refused: false,
            guest: false,
            open_first: false,
            key: None,
            member: false,
            conn: None,
            retry_at: Some(Instant::now()),
            tries: 0,
        }
    }

    pub fn live(&self) -> bool {
        self.link == Link::Live
    }
}

/// File > Share online, until the board is on the server.
pub struct Share {
    doc: u64,
    pub name: String,
    size: u64,
    /// The server was asked to make the board.
    asked: bool,
    since: Instant,
}

/// Join dialog state (File > Join studio, or Ctrl+V of a studio link).
pub struct JoinDialog {
    pub link: String,
    pub name: String,
    pub error: Option<String>,
    /// Copies on this PC that don't connect by themselves.
    pub copies: Vec<sync::TeamCopy>,
}

/// Opened an .elmb that was shared: "Open the live version?"
pub struct LivePrompt {
    pub name: String,
    pub board: String,
}

/// Where to connect for this studio, and the token when its server is on this PC.
pub(super) fn target(addr: &str, code: &str) -> (Target, Option<String>) {
    match ServerConfig::load().filter(|c| c.code.eq_ignore_ascii_case(code)) {
        Some(c) => (Target { addr: format!("127.0.0.1:{}", proto::port()), find: false, lan: None }, Some(c.token)),
        None => (Target { addr: addr.to_string(), find: true, lan: None }, None),
    }
}

impl App {
    /// On launch.
    pub(super) fn load_studios(&mut self) {
        let mut list = config::load_joined();
        if config::give_keys(&mut list) {
            config::save_joined(&list);
        }
        self.studios = list
            .into_iter()
            .map(|j| {
                let mut s = Studio::new(j.addr, j.code, false);
                (s.guest, s.key, s.member) = (j.guest, j.key, j.member);
                s
            })
            .collect();
        self.look_for_local();
    }

    /// The server on this PC, if it was ever set up, is a studio without joining it.
    fn look_for_local(&mut self) {
        self.looked_local = Instant::now();
        let cfg = ServerConfig::load();
        let same = |s: &Studio| cfg.as_ref().is_some_and(|c| c.code.eq_ignore_ascii_case(&s.code));
        self.studios.retain(|s| !s.local || same(s)); // (its link was reset)
        let Some(cfg) = &cfg else { return };
        if !self.studios.iter().any(|s| s.local) {
            self.studios.retain(|s| !s.code.eq_ignore_ascii_case(&cfg.code)); // joined through the link
            let addr = cfg.web_name.clone().or(cfg.public_ip.clone()).unwrap_or_else(|| "127.0.0.1".into());
            self.studios.insert(0, Studio::new(format!("{addr}:{}", proto::port()), cfg.code.clone(), true));
        }
    }

    /// The board server on this PC was set up: only then boards can be shared and people invited.
    pub fn studio_host(&self) -> bool {
        self.studios.iter().any(|s| s.local)
    }

    /// The link of the studio a board is on (to copy).
    pub fn studio_link(&self, addr: &str, code: &str) -> String {
        match ServerConfig::load().filter(|c| c.code.eq_ignore_ascii_case(code)).and_then(|c| c.link()) {
            Some(link) => link,
            None => proto::link(addr, code),
        }
    }

    pub(super) fn pump_studios(&mut self) {
        self.test_hooks();
        if self.looked_local.elapsed() > LOOK_EVERY {
            self.look_for_local();
        }
        for i in 0..self.studios.len() {
            let s = &self.studios[i];
            if s.conn.is_none() && !s.refused && s.retry_at.is_some_and(|t| Instant::now() >= t) {
                let (mut target, token) = target(&s.addr, &s.code);
                target.lan = Some(s.code.clone());
                let (code, member) = s.hello_codes();
                let hello = Msg::Hello {
                    version: proto::VERSION,
                    code,
                    name: self.profile.name.clone(),
                    local_token: token,
                    open: None,
                    feats: proto::FEATS,
                    look: self.profile.look(),
                    member,
                };
                let conn = Conn::connect(target, hello, self.waker());
                let s = &mut self.studios[i];
                s.conn = Some(conn);
                s.retry_at = None;
            }
            while let Some(ev) = self.studios.get(i).and_then(|s| s.conn.as_ref()).and_then(|c| c.events.try_recv().ok()) {
                self.on_lobby_event(i, ev);
            }
        }
        self.pump_share();
    }

    fn on_lobby_event(&mut self, i: usize, ev: Event) {
        let s = &mut self.studios[i];
        match ev {
            Event::Msg(Msg::Boards { boards }) => {
                if !s.live() {
                    log::info!("online: {} {} has {} boards", if s.guest { "invite to" } else { "studio" }, if s.local { "on this PC" } else { &s.addr }, boards.len());
                }
                s.link = Link::Live;
                s.tries = 0;
                let first = boards.first().map(|b| b.id.clone()).filter(|_| std::mem::take(&mut s.open_first));
                s.boards = boards;
                self.wake_boards(i);
                if let Some(id) = first {
                    self.open_live(&id);
                }
            }
            Event::Msg(Msg::Created { id, name }) => self.shared(i, id, name),
            Event::Msg(Msg::CreateFailed { reason }) => {
                self.share = None;
                self.set_status(format!("Couldn't share: {reason}"));
            }
            Event::Msg(Msg::Member { code }) => self.member_ok(i, code),
            Event::Refused { mut reason, kind } => {
                log::info!("online: the studio said no ({kind:?}): {reason}");
                // Its own key isn't known there (any more): once more with the studio link (and the key).
                if kind == RefuseKind::Code && std::mem::take(&mut s.member) {
                    s.conn = None;
                    s.retry_at = Some(Instant::now());
                    self.save_member(i);
                    return;
                }
                if s.guest && kind == RefuseKind::Code {
                    reason = "This board's invite link doesn't work any more: ask for a new one.".into();
                }
                s.conn = None;
                s.boards.clear();
                s.refused = matches!(kind, RefuseKind::Code | RefuseKind::AppOld);
                if !s.refused {
                    s.retry_at = Some(Instant::now() + Duration::from_secs(60));
                }
                s.link = Link::Offline(reason.clone());
                if kind == RefuseKind::AppOld {
                    self.updater.check_now();
                }
                self.set_status(reason);
            }
            Event::Closed(reason) => {
                if s.live() {
                    log::info!("online: studio connection lost: {reason}");
                }
                s.conn = None;
                s.boards.clear();
                s.tries += 1;
                let d = retry_delay(s.tries, s.local);
                s.retry_at = Some(Instant::now() + d);
                s.link = Link::Offline(sync::plain(&reason).to_string());
                self.wake_in(d);
            }
            _ => {}
        }
    }

    /// The server knows this app's key: in with it from now on. `code`: the studio link's code now (members
    /// learn a new link by themselves).
    fn member_ok(&mut self, i: usize, code: String) {
        let s = &mut self.studios[i];
        if s.key.is_none() || s.guest || s.local {
            return;
        }
        let new_code = (8..=32).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphanumeric()) && !code.eq_ignore_ascii_case(&s.code);
        if s.member && !new_code {
            return;
        }
        if new_code {
            log::info!("online: the studio has a new link (this app is a member: it knows it)");
            s.code = code;
        }
        s.member = true;
        self.save_member(i);
    }

    /// Write a studio's key state (and its link's code) to studios.json.
    fn save_member(&self, i: usize) {
        let s = &self.studios[i];
        let mut list = config::load_joined();
        if let Some(j) = list.iter_mut().find(|j| j.key.is_some() && j.key == s.key) {
            (j.member, j.code) = (s.member, s.code.clone());
            config::save_joined(&list);
        }
    }

    /// The studio's list came: tabs of its boards that are waiting connect right away, also
    /// ones that were refused before (shared again, or the studio has a new link).
    fn wake_boards(&mut self, i: usize) {
        let s = &self.studios[i];
        let (addr, code) = (s.addr.clone(), s.code.clone());
        let ids: HashSet<String> = s.boards.iter().map(|b| b.id.clone()).collect();
        let waiting = |o: &sync::Online| !o.connected() && !o.by_choice && ids.contains(&o.board_id);
        let mut docs: Vec<u64> = self.tabs.iter().flatten().filter(|d| d.online.as_ref().is_some_and(waiting)).map(|d| d.id).collect();
        if self.online.as_ref().is_some_and(waiting) {
            docs.push(self.media.owner);
        }
        for id in docs {
            let (addr, code) = (addr.clone(), code.clone());
            self.in_tab(id, |app| {
                if let Some(mut on) = app.online.take() {
                    (on.addr, on.code) = (addr, code);
                    app.connect_board(&mut on);
                    app.online = Some(on);
                }
            });
        }
    }

    // -----------------------------------------------------------------------
    // Joining a studio, opening its boards
    // -----------------------------------------------------------------------

    pub fn open_join_dialog(&mut self, link: String) {
        self.file_menu_open = false;
        let copies = sync::team_copies().into_iter().filter(|c| c.offline).collect();
        self.join = Some(JoinDialog { link, name: self.profile.name.clone(), error: None, copies });
    }

    pub fn open_prefs(&mut self) {
        self.file_menu_open = false;
        self.commit_edit();
        self.prefs_dialog = Some(crate::prefs::Dialog::new(&self.profile.name));
    }

    /// Join dialog, preferences: remember a changed name.
    pub fn set_profile_name(&mut self, name: &str) {
        let name = name.trim();
        if !name.is_empty() && name != self.profile.name {
            self.profile.name = name.chars().take(40).collect();
            self.profile.save();
        }
    }

    /// Join dialog's Join: remember the studio; its boards show up in the File menu.
    pub fn join_studio(&mut self, link: &str) {
        if let Some((addr, code)) = proto::parse_invite(link) {
            self.add_invited(addr, code);
            return;
        }
        let Some((addr, code)) = proto::parse_link(link) else {
            if let Some(d) = self.join.as_mut() {
                let old = link.trim().starts_with("elmntl://") && link.contains(',');
                d.error = Some(if old {
                    "That's an invite from an older version. Ask the host for the studio link.".into()
                } else {
                    "That doesn't look like a studio link: copy it from the host's server window".into()
                });
            }
            return;
        };
        self.join = None;
        if self.studios.iter().any(|s| s.local && s.code.eq_ignore_ascii_case(&code)) {
            self.set_status("That's the server on this PC: its boards are in the File menu");
            self.file_menu_open = true;
            return;
        }
        let mut list = config::load_joined();
        config::join(&mut list, Joined::new(addr.clone(), code.clone(), false));
        config::give_keys(&mut list);
        config::save_joined(&list);
        self.studios.retain(|s| s.local || list.iter().any(|j| j.addr == s.addr && j.code == s.code && (j.addr != addr || j.code != code)));
        let mut s = Studio::new(addr, code, false);
        if let Some(j) = list.last() {
            (s.key, s.member) = (j.key.clone(), j.member);
        }
        self.studios.push(s);
        self.file_menu_open = true;
        self.set_status("Connecting to the studio...");
    }

    /// An invite to one board: it joins the list (and opens), the studio doesn't.
    fn add_invited(&mut self, addr: String, code: String) {
        self.join = None;
        if self.studios.iter().any(|s| s.code.eq_ignore_ascii_case(&code)) {
            if let Some(id) = self.studios.iter().find(|s| s.code.eq_ignore_ascii_case(&code)).and_then(|s| s.boards.first()).map(|b| b.id.clone()) {
                self.open_live(&id);
            } else {
                self.set_status("That board is in your list already");
            }
            return;
        }
        let mut list = config::load_joined();
        config::join(&mut list, Joined::new(addr.clone(), code.clone(), true));
        config::save_joined(&list);
        self.studios.retain(|s| s.local || list.iter().any(|j| j.addr == s.addr && j.code == s.code));
        let mut s = Studio::new(addr, code, false);
        s.guest = true;
        s.open_first = true;
        self.studios.push(s);
        self.set_status("Adding the shared board...");
    }

    /// The Invite button: copy the link that opens just the showing board (`new`: a new one,
    /// the old one stops working).
    pub fn invite(&mut self, new: bool) {
        let Some(on) = self.online.as_mut().filter(|o| o.can_invite()) else {
            self.set_status("Invite links work while the board is live");
            return;
        };
        if !new && on.invite.is_some() {
            let mut on = self.online.take().unwrap();
            self.copy_invite(&mut on);
            self.online = Some(on);
            return;
        }
        on.invite_wanted = true;
        on.send(&Msg::MakeInvite { new });
        self.set_status(if new { "Making a new invite link..." } else { "Making an invite link..." });
    }

    /// The board's invite code is known: its link goes to the clipboard.
    pub(super) fn copy_invite(&mut self, on: &mut sync::Online) {
        let Some(code) = on.invite.clone() else { return };
        // (The host's own app may know the studio by this PC's address: the link has the public one.)
        let addr = proto::parse_link(&self.studio_link(&on.addr, &on.code)).map_or(on.addr.clone(), |(a, _)| a);
        let link = proto::invite_link(&addr, &code);
        let ok = !testing() && arboard::Clipboard::new().and_then(|mut c| c.set_text(link)).is_ok();
        let name = if on.board_name.is_empty() { "this board".to_string() } else { format!("\"{}\"", on.board_name) };
        self.set_status(if ok { format!("Invite link copied: it opens only {name}") } else { format!("Invite link ready: it opens only {name}") });
    }

    /// The showing board is someone else's, opened with an invite (no invites from there).
    pub fn guest_here(&self) -> bool {
        self.online.as_ref().is_some_and(|on| self.studios.iter().any(|s| s.guest && s.code.eq_ignore_ascii_case(&on.code)))
    }

    /// Forget a studio (its boards' copies stay on this PC).
    pub fn forget_studio(&mut self, i: usize) {
        let Some(s) = self.studios.get(i).filter(|s| !s.local) else { return };
        let mut list = config::load_joined();
        list.retain(|j| j.addr != s.addr || j.code != s.code);
        config::save_joined(&list);
        self.studios.remove(i);
    }

    /// The tab that shows this board.
    fn tab_with_live(&self, board: &str) -> Option<usize> {
        if self.online.as_ref().is_some_and(|o| o.board_id == board) {
            return Some(self.active_tab);
        }
        self.tabs.iter().position(|d| d.as_ref().and_then(|d| d.online.as_ref()).is_some_and(|o| o.board_id == board))
    }

    /// Open a studio's board in a tab (or go to its tab).
    pub fn open_live(&mut self, board: &str) {
        if let Some(i) = self.tab_with_live(board) {
            self.switch_tab_animated(i);
            return;
        }
        if self.is_untitled_with_content() {
            self.ask_unsaved(AfterAsk::OpenLive(board.to_string()));
            return;
        }
        let known = self.studios.iter().find_map(|s| {
            let b = s.boards.iter().find(|b| b.id == board)?;
            Some((s.addr.clone(), s.code.clone(), b.name.clone()))
        });
        // A copy on this PC opens at once, and catches up.
        if let Some(c) = sync::team_copies().into_iter().find(|c| c.board_id == board) {
            let (offline, changes) = (c.offline, c.changes);
            if self.open_team_copy(&c.path) && offline {
                if changes == 0 {
                    self.push_online(); // nothing of ours could surprise the others
                } else {
                    self.set_status("This is your offline copy: \"Push update to main\" adds your changes to the live board");
                }
            }
            return;
        }
        let Some((addr, code, name)) = known else {
            self.set_status("That board isn't shared right now");
            return;
        };
        self.open_team_tab(&name);
        let mut on = sync::Online::new(board.to_string(), addr, code, self.waker());
        self.connect_board(&mut on);
        self.online = Some(on);
        self.set_status(format!("Opening \"{name}\"..."));
    }

    // -----------------------------------------------------------------------
    // Sharing
    // -----------------------------------------------------------------------

    /// File > Share online: put the showing board on this PC's server; the tab becomes the
    /// live board. Starts the server if it isn't running.
    pub fn share_online(&mut self) {
        self.look_for_local();
        if !self.studio_host() {
            self.set_status("Create a studio space first (menu, Studio)");
            return;
        }
        if self.team {
            let old = self.online.as_ref().is_none_or(|o| o.old_copy());
            self.set_status(if old { "Save this copy as a board file first, then share that" } else { "This board is already online" });
            return;
        }
        if let Some(s) = &self.share {
            self.set_status(format!("\"{}\" is being shared: one moment", s.name));
            return;
        }
        self.commit_edit();
        let owner = self.media.owner;
        let used: HashSet<MediaId> = self.board.items().iter().map(|it| it.media).collect();
        let size = self
            .media
            .map
            .iter()
            .filter(|(id, m)| m.owner == owner && used.contains(id))
            .map(|(_, m)| match &m.origin {
                Origin::File(p) => std::fs::metadata(p).map_or(0, |m| m.len()),
                Origin::Elmb { len, .. } => *len,
                Origin::Memory(b) => b.len() as u64,
                Origin::Pending => 0,
            })
            .sum();
        self.share = Some(Share { doc: owner, name: self.file_name(), size, asked: false, since: Instant::now() });
        if !self.studios.iter().any(|s| s.local && s.live()) {
            self.start_server();
        }
    }

    /// Start this PC's board server (it keeps running when the app is closed).
    pub fn start_server(&mut self) {
        match crate::server_app::launch() {
            Ok(()) if ServerConfig::load().is_some() => self.set_status("Starting the board server..."),
            Ok(()) => self.set_status("Choose a folder in the board server's window"),
            Err(e) => {
                self.share = None;
                self.set_status(format!("Couldn't start the board server: {e}"));
            }
        }
        for s in self.studios.iter_mut().filter(|s| s.local && s.conn.is_none()) {
            s.retry_at = Some(Instant::now());
        }
    }

    fn pump_share(&mut self) {
        let Some(share) = &mut self.share else { return };
        self.anim_why |= why::WORK; // (keeps looking for the server)
        let doc = share.doc;
        if let Some(s) = self.studios.iter().find(|s| s.local && s.live()) {
            if !share.asked
                && let Some(c) = &s.conn
            {
                share.asked = true;
                c.send(&Msg::CreateBoard { name: share.name.clone(), size: share.size });
            }
        } else if share.asked || (ServerConfig::load().is_some() && share.since.elapsed() > Duration::from_secs(60)) {
            self.share = None;
            self.set_status("Couldn't share: the board server doesn't answer");
            return;
        }
        if doc != self.media.owner && self.slot_of(doc).is_none() {
            self.share = None; // its tab was closed
        }
    }

    /// The server made the board: our tab becomes it, and everything on it is sent.
    fn shared(&mut self, studio: usize, id: String, name: String) {
        let Some(share) = self.share.take() else { return };
        let s = &self.studios[studio];
        let (addr, code) = (s.addr.clone(), s.code.clone());
        let link = self.studio_link(&addr, &code);
        self.in_tab(share.doc, |app| {
            if let Some(p) = app.current_file.take() {
                crate::recent::add(&mut app.recent, &p);
                config::remember_shared(&p, &id);
            }
            app.team = true;
            app.untitled = name.clone();
            let mut on = sync::Online::new(id, addr, code, app.waker());
            on.board_name = name.clone();
            app.connect_board(&mut on);
            app.online = Some(on);
        });
        let copied = !testing() && arboard::Clipboard::new().and_then(|mut c| c.set_text(link)).is_ok();
        self.set_status(format!("\"{name}\" is online{}", if copied { " - studio link copied" } else { "" }));
    }

    pub fn copy_link(&mut self, link: String) {
        let ok = arboard::Clipboard::new().and_then(|mut c| c.set_text(link.clone())).is_ok();
        self.set_status(if ok { "Studio link copied".to_string() } else { link });
    }

    /// An .elmb was opened: was it shared? Then its live version is the current one.
    pub(super) fn check_shared_file(&mut self, path: &Path) {
        let Some(board) = config::shared_as(path) else { return };
        // Only while that board still exists on a studio we can ask (or whose server is off).
        let listed = self.studios.iter().any(|s| s.boards.iter().any(|b| b.id == board));
        let unknown = self.studios.iter().any(|s| s.local && !s.live());
        if listed || unknown {
            self.live_prompt = Some(LivePrompt { name: self.file_name(), board });
        }
    }

    /// "Open live version": instead of the file that was just opened.
    pub fn open_live_version(&mut self) {
        let Some(p) = self.live_prompt.take() else { return };
        if !self.is_dirty() {
            self.remove_active_tab();
        }
        self.open_live(&p.board);
    }

    // -----------------------------------------------------------------------
    // Checks without clicking
    // -----------------------------------------------------------------------

    /// ELMNTL_TEST_JOIN=<link>, ELMNTL_TEST_SHARE=1 (the board from the command line),
    /// ELMNTL_TEST_OPEN=<board name>[;<name>...] (as soon as a studio lists them),
    /// ELMNTL_TEST_MENU=file|join|update (open that / click Check for updates, 3 s after the start),
    /// ELMNTL_TEST_ADD=<file> (put it on the showing live board),
    /// ELMNTL_TEST_GRAB=<link> (download it onto the showing live board),
    /// ELMNTL_TEST_VIEW=<x>,<y>,<zoom>[;<x>,<y>,<zoom>...] (look there, 3 s after the start, then
    /// glide to the next one every 3 s),
    /// ELMNTL_TEST_GOTO=<name> (click that person's picture, 6 s after the start),
    /// ELMNTL_TEST_DO=<step>;<step>... (a step every second, from 6 s on): sel:<n> (the item with
    /// the n-th smallest id), delete, undo, save, ctrl:1|0, press:<u>,<v> / move:<u>,<v> (the mouse, in parts of
    /// the selected item as it was at the last press), up, edit (the selected note), note:<text, | = new line>, finish,
    /// ctrlclick:<u>,<v> (opens the browser for real!), dblclick:<u>,<v>,
    /// ELMNTL_TEST_NOTES=<ms> (a new note on the showing live board every <ms>).
    fn test_hooks(&mut self) {
        if !testing() {
            return;
        }
        let t = self.test.get_or_insert_with(|| {
            let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
            TestPlan {
                join: var("ELMNTL_TEST_JOIN"),
                share: var("ELMNTL_TEST_SHARE").is_some(),
                open: var("ELMNTL_TEST_OPEN").map(|v| v.split(';').map(str::to_string).collect()).unwrap_or_default(),
                menu: var("ELMNTL_TEST_MENU"),
                add: var("ELMNTL_TEST_ADD").map(PathBuf::from),
                grab: var("ELMNTL_TEST_GRAB"),
                notes: var("ELMNTL_TEST_NOTES").and_then(|v| v.parse().ok()).map(Duration::from_millis),
                view: var("ELMNTL_TEST_VIEW")
                    .map(|v| v.split(';').map(|v| v.split(',').filter_map(|n| n.parse().ok()).collect()).collect())
                    .unwrap_or_default(),
                views_shown: 0,
                goto: var("ELMNTL_TEST_GOTO"),
                steps: var("ELMNTL_TEST_DO").map(|v| v.split(';').map(str::to_string).collect()).unwrap_or_default(),
                frame: None,
                last_step: Instant::now(),
                started: Instant::now(),
                last: Instant::now(),
                count: 0,
                wake_at: None,
            }
        });
        // Frames only when the next thing is due (it used to draw nonstop: a test copy cost more than
        // the real app, and `stats` couldn't be measured). (Woken from a thread: covered by other
        // windows too.)
        let now = Instant::now();
        let soon = now + Duration::from_millis(50);
        let busy = t.join.is_some() || t.share || !t.open.is_empty() || t.add.is_some() || t.grab.is_some();
        let next = [
            busy.then_some(soon),
            t.menu.as_ref().map(|_| t.last + Duration::from_secs(3)),
            (!t.steps.is_empty()).then(|| (t.started + Duration::from_secs(6)).max(t.last_step + Duration::from_millis(1001))),
            (!t.view.is_empty()).then(|| t.started + Duration::from_secs(3) * (t.views_shown + 1)),
            t.goto.as_ref().map(|_| t.started + Duration::from_secs(6)),
            t.notes.map(|every| t.last + every),
        ]
        .into_iter()
        .flatten()
        .min();
        if let Some(at) = next
            && t.wake_at.is_none_or(|w| w <= now || at < w)
        {
            t.wake_at = Some(at.max(soon));
            let d = at.max(soon) - now;
            self.wake_in(d);
        }
        let Some(t) = self.test.as_mut() else { return };
        if let Some(link) = t.join.take() {
            self.join_studio(&link);
            self.file_menu_open = false;
            return;
        }
        if t.share && self.current_file.is_some() && self.unsaved_dialog.is_none() {
            t.share = false;
            self.live_prompt = None;
            self.share_online();
            return;
        }
        if let Some(name) = t.open.first() {
            let id = self.studios.iter().flat_map(|s| &s.boards).find(|b| b.name == *name).map(|b| b.id.clone());
            if let Some(id) = id {
                t.open.remove(0);
                self.open_live(&id);
            }
            return;
        }
        if t.last.elapsed() > Duration::from_secs(3)
            && let Some(m) = t.menu.take()
        {
            self.save_prompt = None;
            self.file_menu_open = m == "file" || m == "update";
            if m == "update" {
                self.updater.ask();
            }
            if m == "join" {
                self.open_join_dialog(String::new());
            }
            return;
        }
        if t.started.elapsed() > Duration::from_secs(6) && t.last_step.elapsed() > Duration::from_secs(1) && !t.steps.is_empty() {
            t.last_step = Instant::now();
            let step = t.steps.remove(0);
            log::info!("test: {step}");
            self.why_next |= why::TEST;
            self.save_prompt = None;
            let (what, arg) = step.split_once(':').unwrap_or((&step, ""));
            let uv = arg.split_once(',').and_then(|(u, v)| Some(DVec2::new(u.parse().ok()?, v.parse().ok()?))).unwrap_or_default();
            use winit::event::{ElementState::*, MouseButton::Left};
            match what {
                "sel" => {
                    let mut ids: Vec<ItemId> = self.board.items().iter().map(|it| it.id).collect();
                    ids.sort();
                    // ("0,2": several)
                    self.selection = arg.split(',').filter_map(|n| ids.get(n.parse::<usize>().ok()?)).copied().collect();
                }
                "delete" => self.delete_selection(),
                "undo" => {
                    self.board.undo();
                }
                "save" => self.save(),
                "ctrl" => self.mods = if arg == "1" { winit::keyboard::ModifiersState::CONTROL } else { Default::default() },
                "alt" => self.mods = if arg == "1" { winit::keyboard::ModifiersState::ALT } else { Default::default() },
                "add" => {
                    self.import_files_beside(vec![PathBuf::from(arg)], None);
                }
                // A pretend download from socials: <seconds>|<file>|<file>... (nothing is fetched).
                "fakegrab" => {
                    let mut parts = arg.split('|');
                    let secs = parts.next().and_then(|s| s.parse().ok()).unwrap_or(4.0);
                    let files = parts.map(PathBuf::from).collect();
                    let (owner, anchor) = (self.media.owner, self.camera.center);
                    self.grab.fake(files, secs, owner, anchor);
                }
                // Files as if dropped; the answer to "Image sequence" (its frame rate, or "images");
                // Refresh on the selected clip, and another frame rate for it.
                "drop" => self.handle_dropped(arg.split('|').map(PathBuf::from).collect()),
                "seq" => {
                    self.prefs.seq_fps = arg.parse().unwrap_or(self.prefs.seq_fps);
                    self.answer_sequences(arg != "images");
                }
                // Opens Crop on the selected clip and plays it there.
                "crop" => {
                    if let Some((item, mid)) = self.selected_video() {
                        self.open_crop(item, mid);
                        if let Some(c) = &mut self.crop {
                            c.set_playing(true);
                        }
                    }
                }
                "export" => {
                    if let Some((_, mid)) = self.selected_video().or_else(|| self.selected_gif()) {
                        self.export_clip(mid, false);
                    }
                }
                "refresh" => {
                    if let Some((_, mid)) = self.selected_video() {
                        self.refresh_sequence(mid);
                    }
                }
                "fps" => {
                    if let Some((_, mid)) = self.selected_video() {
                        self.sequence_fps(mid, arg.parse().unwrap_or(30));
                    }
                }
                // Play or pause the selected clips; the playback bar at a time.
                "play" => self.toggle_pause_selected(),
                "seek" => {
                    if let Some((_, mid)) = self.selected_video() {
                        self.video_seek(mid, uv.x, true);
                    }
                }
                // The left button at a point of the window.
                "click" | "down" => {
                    self.on_cursor_moved(self.camera.viewport * uv);
                    self.on_mouse_button(Left, Pressed);
                    if what == "click" {
                        self.on_mouse_button(Left, Released);
                    }
                }
                "to" => self.on_cursor_moved(self.camera.viewport * uv),
                "frame" => self.set_frame_tool(arg == "1"),
                "format" => self.prefs.frame = arg.parse().unwrap_or(crate::frames::WIDE),
                // Outside the top right corner of a drawing's box (turns it), on it ("scale"), or on an
                // arrow's end ("tip", "from"): the mouse goes down there. "hover": only goes there.
                "handle" => {
                    let a = self.editing_arrow();
                    let at = match arg {
                        "tip" => a.map(|a| self.camera.world_to_screen(a.tip)),
                        "from" => a.map(|a| self.camera.world_to_screen(a.from)),
                        "scale" => self.selection_corners_screen().map(|c| c[1]),
                        _ => self.selection_corners_screen().map(|c| c[1] + (c[1] - c[3]).normalize_or_zero() * 14.0 * self.egui_ctx.pixels_per_point() as f64),
                    };
                    let Some(at) = at else { return log::warn!("test: no such handle") };
                    self.on_cursor_moved(at);
                    if arg != "hover" {
                        self.on_mouse_button(Left, Pressed);
                    }
                }
                "awheel" => self.arrow_wheel(arg.parse().unwrap_or(1.0)),
                // Pen: "draw", "erase" or "off"; its size (px) and colour (hex).
                "pen" => self.set_pen(match arg {
                    "draw" => Some(crate::draw::Pen::Draw),
                    "erase" => Some(crate::draw::Pen::Erase),
                    "rect" => Some(crate::draw::Pen::Rect),
                    "ellipse" => Some(crate::draw::Pen::Ellipse),
                    "arrow" => Some(crate::draw::Pen::Arrow),
                    _ => None,
                }),
                "size" => self.prefs.pen_size = arg.parse().unwrap_or(4.0),
                "round" => self.prefs.shape_round = arg.parse().unwrap_or(0.0),
                "ssize" => self.prefs.shape_size = arg.parse().unwrap_or(4.0),
                "penwheel" => self.pen_wheel(arg.parse().unwrap_or(1.0)),
                "ink" => {
                    if let Ok(c) = u32::from_str_radix(arg, 16) {
                        self.prefs.pen_color = [(c >> 16) as u8, (c >> 8) as u8, c as u8];
                    }
                }
                // Many long wavy lines over the view, to see how fast it stays.
                "scribble" => {
                    let (min, max) = self.camera.visible_world();
                    let n: usize = arg.parse().unwrap_or(300);
                    let zoom = self.camera.zoom;
                    for k in 0..n {
                        let f = k as f64 / n as f64;
                        let pts: Vec<DVec2> = (0..400)
                            .map(|i| {
                                let t = i as f64 / 399.0;
                                let x = min.x + (max.x - min.x) * (0.05 + 0.9 * t);
                                let y = min.y + (max.y - min.y) * (f + 0.04 * (t * 40.0 + k as f64).sin());
                                DVec2::new(x, y)
                            })
                            .collect();
                        self.tool.drag = crate::tools::Drag::Draw { points: pts, width: 3.0 / zoom };
                        self.finish_stroke();
                    }
                }
                "shift" => self.mods = if arg == "1" { winit::keyboard::ModifiersState::SHIFT } else { Default::default() },
                "look" => {} // (time for a picture)
                // What it costs (`stats`): the F3 overlay; all clips paused or playing; as if another app
                // were in front (1) or not; minimized and back.
                "overlay" => self.stats.overlay = arg != "0",
                "pauseall" => self.set_all_paused(arg != "0"),
                // "Always play when out of view" for the selected clips (as the clip menu does it); the
                // clip menu at the selected item (as a right click there).
                "always" => {
                    let clips: Vec<MediaId> = self.board.items().iter().filter(|it| self.selection.contains(&it.id)).map(|it| it.media).collect();
                    let mut a = crate::ui::UiActions { always_play: Some((clips, arg != "0")), ..Default::default() };
                    a.always_play_done = true;
                    self.run_actions(a);
                }
                "clipmenu" => {
                    if let Some((a, b)) = self.board.bounds(Some(&self.selection)) {
                        let at = self.camera.world_to_screen((a + b) * 0.5);
                        self.on_cursor_moved(at);
                        self.on_mouse_button(winit::event::MouseButton::Right, Pressed);
                        self.on_mouse_button(winit::event::MouseButton::Right, Released);
                    }
                }
                "focus" => self.set_focused(arg != "0"),
                "minimize" => self.window.set_minimized(true),
                "restore" => {
                    self.window.set_minimized(false);
                    self.window.request_redraw();
                }
                "tools" => {} // (they always show now; old test scripts still say it)
                "dup" => self.duplicate_selection(),
                "align" => {
                    if let Some(k) = crate::align::Align::from_name(arg) {
                        self.align(k);
                    }
                }
                "pick" => {
                    self.on_cursor_moved(self.camera.viewport * uv);
                    self.mods = winit::keyboard::ModifiersState::ALT;
                    if self.picking() {
                        self.pick_click();
                    }
                }
                "press" => {
                    let frame = self.board.bounds(Some(&self.selection)).map(|(a, b)| (a, b - a));
                    if let Some(t) = &mut self.test {
                        t.frame = frame;
                    }
                    let Some((pos, size)) = frame else { return };
                    self.on_cursor_moved(self.camera.world_to_screen(pos + size * uv));
                    self.on_mouse_button(Left, Pressed);
                }
                "move" => {
                    let Some((pos, size)) = t.frame else { return };
                    self.on_cursor_moved(self.camera.world_to_screen(pos + size * uv));
                }
                "up" => self.on_mouse_button(Left, Released),
                "note" => {
                    self.start_new_note(self.camera.center);
                    if let Some(ed) = &mut self.editing {
                        ed.text = arg.replace('|', "\n");
                    }
                }
                "finish" => self.commit_edit(),
                // Copy between boards without the system clipboard: everything, a new board, paste.
                "selall" => self.selection = self.board.items().iter().filter(|it| !it.is_comment()).map(|it| it.id).collect(),
                "clip" => {
                    let ids = crate::frames::with_contents(self.board.items(), &self.selection);
                    self.clip = Some((String::new(), self.board.items().iter().filter(|it| ids.contains(&it.id)).cloned().collect()));
                }
                "newboard" => self.new_board(),
                // Timeout for the first teammate in the online bar.
                "timeout" => {
                    if let Some(id) = self.online.as_ref().and_then(|o| o.peers.keys().next().copied()) {
                        self.timeout_peer(id);
                    }
                }
                "pasteclip" => {
                    if let Some((_, items)) = self.clip.clone() {
                        self.paste_items(items);
                    }
                }
                // Comments: the tool, done typing (text: "type"), edit the n-th, its delete button.
                "comment" => self.set_comment_tool(arg == "1"),
                "sendc" => self.finish_comment(),
                "editc" => {
                    let ids: Vec<_> = self.board.items().iter().filter(|it| it.is_comment()).map(|it| it.id).collect();
                    if let Some(id) = ids.get(arg.parse::<usize>().unwrap_or(0)) {
                        self.edit_comment(*id);
                    }
                }
                "delc" => match self.comment_edit.as_ref().and_then(|e| e.id) {
                    Some(id) => self.delete_comment(id),
                    None => self.comment_edit = None,
                },
                "prefs" => {
                    self.open_prefs();
                    if let Some(d) = self.prefs_dialog.as_mut() {
                        match arg {
                            "profile" => d.tab = crate::prefs::Tab::Profile,
                            "hotkeys" => d.tab = crate::prefs::Tab::Hotkeys,
                            _ => {}
                        }
                    }
                }
                // Preferences > Hotkeys: "rec:pen,0" = that shortcut waits for keys.
                "rec" => {
                    let (id, slot) = arg.split_once(',').unwrap_or((arg, "0"));
                    if let Some(d) = self.prefs_dialog.as_mut() {
                        crate::prefs::test_record(d, id, slot.parse().unwrap_or(0));
                    }
                }
                // Keys as if pressed ("key:Ctrl+Shift+Z"); while a shortcut waits, they're the new one.
                "key" => {
                    if let Some(c) = crate::hotkeys::Combo::parse(arg) {
                        use winit::keyboard::ModifiersState as M;
                        let mut m = M::empty();
                        for (on, f) in [(c.ctrl, M::CONTROL), (c.shift, M::SHIFT), (c.alt, M::ALT)] {
                            if on {
                                m |= f;
                            }
                        }
                        let was = std::mem::replace(&mut self.mods, m);
                        if self.prefs_dialog.as_ref().is_some_and(|d| d.recording()) {
                            crate::prefs::record_key(self, c.key);
                        } else {
                            self.key(c.key, true, false);
                            self.key(c.key, false, false);
                        }
                        self.mods = was;
                    }
                }
                // The update button, as if a new version were there (nothing to download behind it).
                "pill" => self.updater.state = crate::update::State::Available { version: arg.into(), url: String::new(), size: 0 },
                // That many more boards in the menu (the file of recent ones stays as it is).
                "recents" => self.recent.extend((0..arg.parse().unwrap_or(0)).map(|i| PathBuf::from(format!("Another board {i}.elmb")))),
                // A message, one about saving, and a download going on (nothing behind it).
                "say" => self.set_status(arg),
                "alert" => self.set_alert(arg.into()),
                "glow" => {
                    let job = crate::grab::Job { id: "test".into(), platform: "a test".into(), percent: Some(40.0), text: String::new(), owner: 0, anchor: DVec2::ZERO, shapes: Vec::new() };
                    self.grab.jobs.push(job);
                    self.grab.busy_since = Some(Instant::now());
                }
                "hud" => self.prefs.hud = arg.parse().unwrap_or(100),
                "closeprefs" => self.prefs_dialog = None,
                "name" => self.set_profile_name(arg),
                "skin" => self.profile.skin = Some(arg.into()),
                "pet" => self.profile.pet = (arg != "none").then(|| arg.into()),
                "ownskin" => self.profile.own_skin = arg == "1",
                "color" => self.profile.color = u32::from_str_radix(arg, 16).ok().map(|c| [(c >> 16) as u8, (c >> 8) as u8, c as u8]),
                "point" => {
                    self.on_cursor_moved(self.camera.viewport * uv);
                    self.cursor_in_window = true;
                }
                // A click in the HUD or a popup (x,y in points).
                // ("tapat:u,v,dx,dy": that many points from a place of the window; "ctrltapat" with Ctrl.)
                "tap" | "tapat" | "ctrltapat" => {
                    let n: Vec<f32> = arg.split(',').filter_map(|n| n.parse().ok()).collect();
                    let pos = match n[..] {
                        [u, v, dx, dy] => {
                            let screen = self.egui_ctx.content_rect();
                            screen.min + screen.size() * egui::vec2(u, v) + egui::vec2(dx, dy)
                        }
                        _ => egui::pos2(uv.x as f32, uv.y as f32),
                    };
                    let modifiers = if what == "ctrltapat" { egui::Modifiers::COMMAND } else { Default::default() };
                    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
                    self.egui_state.egui_input_mut().events.extend([egui::Event::PointerMoved(pos), button(true), button(false)]);
                }
                "type" => self.egui_state.egui_input_mut().events.push(egui::Event::Text(arg.into())),
                "all" => {
                    let key = egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
                    self.egui_state.egui_input_mut().events.push(key);
                }
                "wheel" => {
                    self.refresh_zoom_floor();
                    self.motion.zoom_to(uv.x, self.camera.viewport * 0.5);
                }
                // (In one go, so a hand on the real mouse doesn't get in between.)
                "ctrlclick" | "dblclick" => {
                    let Some((pos, size)) = self.board.bounds(Some(&self.selection)).map(|(a, b)| (a, b - a)) else { return };
                    let ctrl = what == "ctrlclick";
                    let was = std::mem::replace(&mut self.mods, if ctrl { winit::keyboard::ModifiersState::CONTROL } else { Default::default() });
                    self.on_cursor_moved(self.camera.world_to_screen(pos + size * uv));
                    for _ in 0..if ctrl { 1 } else { 2 } {
                        self.on_mouse_button(Left, Pressed);
                        self.on_mouse_button(Left, Released);
                    }
                    self.mods = was;
                    log::info!("test: done, editing: {}", self.editing.is_some());
                }
                "edit" => {
                    if let Some(id) = self.selection.iter().next().copied() {
                        self.start_edit(id);
                    }
                }
                _ => log::warn!("test: what's that?"),
            }
            return;
        }
        if !t.view.is_empty() && t.started.elapsed() > Duration::from_secs(3) * (t.views_shown + 1) {
            let (v, first) = (t.view.remove(0), t.views_shown == 0);
            t.views_shown += 1;
            let [x, y, zoom] = v[..] else { return };
            self.save_prompt = None;
            self.motion.stop();
            if first {
                (self.camera.center, self.camera.zoom) = (DVec2::new(x, y), zoom);
            } else {
                self.motion.fly_to(&self.camera, DVec2::new(x, y), zoom);
            }
            return;
        }
        if t.started.elapsed() > Duration::from_secs(6)
            && let Some(who) = t.goto.take()
        {
            self.save_prompt = None;
            if let Some(id) = self.online.as_ref().and_then(|o| o.peers.iter().find(|(_, p)| p.name == who)).map(|(id, _)| *id) {
                self.follow_peer(id);
            }
            return;
        }
        if self.online.as_ref().is_some_and(|o| o.ever_live)
            && let Some(f) = t.add.take()
        {
            self.import_files_beside(vec![f], None);
            return;
        }
        if self.online.as_ref().is_some_and(|o| o.ever_live)
            && let Some(url) = t.grab.take()
        {
            self.start_grab(url);
            return;
        }
        if let Some(every) = t.notes
            && t.last.elapsed() >= every
            && self.online.as_ref().is_some_and(|o| o.ever_live)
        {
            t.last = Instant::now();
            t.count += 1;
            let text = format!("{} {}", self.profile.name, t.count);
            let pos = DVec2::new((t.count % 20) as f64 * 220.0, (t.count / 20) as f64 * 80.0);
            let note = Some(Arc::new(Note::new(text)));
            self.board.push_item(Item { id: 0, media: NOTE_MEDIA, pos, size: DVec2::new(200.0, 40.0), color: [1.0; 3], note, crop: None, stroke: None, comment: None, links: None });
        }
    }
}

pub struct TestPlan {
    join: Option<String>,
    share: bool,
    open: Vec<String>,
    menu: Option<String>,
    add: Option<PathBuf>,
    grab: Option<String>,
    notes: Option<Duration>,
    view: Vec<Vec<f64>>,
    views_shown: u32,
    goto: Option<String>,
    steps: Vec<String>,
    frame: Option<(DVec2, DVec2)>,
    last_step: Instant,
    started: Instant,
    last: Instant,
    count: u64,
    /// A frame is asked for then (from a thread).
    wake_at: Option<Instant>,
}

impl App {
    /// A link in a note was clicked.
    pub fn open_link(&mut self, url: &str) {
        log::info!("link: {url}");
        match crate::grab::open_in_browser(url) {
            Ok(()) => self.set_status("Opening the link in your browser"),
            Err(e) => self.set_status(format!("Couldn't open the link: {e}")),
        }
    }
}

fn testing() -> bool {
    (cfg!(any(debug_assertions, test)) || crate::ffmpeg::test_copy())
        && ["ELMNTL_TEST_JOIN", "ELMNTL_TEST_SHARE", "ELMNTL_TEST_OPEN", "ELMNTL_TEST_NOTES", "ELMNTL_TEST_ADD", "ELMNTL_TEST_GRAB", "ELMNTL_TEST_MENU", "ELMNTL_TEST_DO"]
            .iter()
            .any(|v| std::env::var_os(v).is_some())
}
