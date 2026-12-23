//! ELMNTL Board Server: the program that keeps the shared boards online (`online::server`),
//! with a small window and an icon by the clock. It's this same exe started with `--server`,
//! but running from its own copy (<app folder>\server\ELMNTL Board Server.exe), so updating,
//! rebuilding or closing the board app never touches it. Closing the window leaves it
//! running; the window and everything on the graphics card are freed then.
//!
//! One server per user: it holds `server.lock`. Others reach it through two files next to
//! that: `show` (open the window) and `quit` (the uninstaller).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use egui::{Color32, RichText, Stroke, Vec2};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::gpu::Gpu;
use crate::online::config::ServerConfig;
use crate::online::server::{self, Server, Status};
use crate::online::{net, proto};
use crate::theme;
use crate::ui::{bar_button, danger_button, size_text, trash_button};
use crate::update::{self, State, Updater};

const TITLE: &str = "ELMNTL Board Server";
const EXE: &str = "ELMNTL Board Server.exe";
const TICK: Duration = Duration::from_secs(1);
/// The port or the folder isn't available: look again this often.
const RETRY: Duration = Duration::from_secs(5);
const CHECK_PUBLIC_EVERY: Duration = Duration::from_secs(30 * 60);
const UPDATE_RETRY: Duration = Duration::from_secs(30 * 60);
const WARN: Color32 = Color32::from_rgb(0xff, 0x9f, 0x6e);

// ---------------------------------------------------------------------------
// Starting it
// ---------------------------------------------------------------------------

fn folder() -> PathBuf {
    crate::ffmpeg::app_dir().join("server")
}

/// The server's own copy of the program.
pub fn exe() -> PathBuf {
    folder().join(EXE)
}

/// This process is (or is asked to be) the server.
pub fn wanted() -> bool {
    std::env::args().any(|a| a == "--server") || is_server_copy()
}

fn is_server_copy() -> bool {
    std::env::current_exe().is_ok_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(EXE)))
}

/// The lock a running server holds (None: one is running).
fn lock() -> Option<File> {
    let _ = std::fs::create_dir_all(folder());
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(folder().join("server.lock")).ok()?;
    f.try_lock().ok().map(|_| f)
}

fn ask_running(what: &str) {
    let _ = std::fs::write(folder().join(what), b"");
}

/// Start the server, or show its window if it's running. It stays when the app closes.
pub fn launch() -> Result<(), String> {
    let Some(held) = lock() else {
        ask_running("show");
        return Ok(());
    };
    drop(held);
    let program = refresh_copy()?;
    let mut c = std::process::Command::new(&program);
    c.arg("--server").current_dir(program.parent().unwrap_or(Path::new(".")));
    c.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Bring the server's copy of the program up to this version (never back to an older one).
fn refresh_copy() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !cfg!(windows) || is_server_copy() {
        return Ok(me);
    }
    let (exe, noted) = (exe(), folder().join("version.txt"));
    let mine = env!("CARGO_PKG_VERSION");
    let has = std::fs::read_to_string(&noted).ok().and_then(|v| update::parse_version(&v));
    if exe.is_file() && has > update::parse_version(mine) {
        return Ok(exe);
    }
    match std::fs::copy(&me, &exe) {
        Ok(_) => {
            let _ = std::fs::write(&noted, mine);
        }
        Err(e) if exe.is_file() => log::warn!("server: kept its older program: {e}"),
        Err(e) => return Err(e.to_string()),
    }
    Ok(exe)
}

/// The uninstaller: stop the server, wait until it has saved everything, and remove its
/// copy of the program (its boards and link stay).
pub fn stop_running() {
    for _ in 0..40 {
        if lock().is_some() {
            std::thread::sleep(Duration::from_millis(500)); // (the process is just ending)
            let _ = std::fs::remove_file(exe());
            return;
        }
        ask_running("quit");
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// `--server`.
pub fn run() {
    // Started through the app's exe (Start menu): hand over to the server's own copy.
    if cfg!(windows) && !is_server_copy() {
        if let Err(e) = launch() {
            rfd::MessageDialog::new().set_title(TITLE).set_description(format!("Couldn't start the server: {e}")).show();
        }
        return;
    }
    let tray_only = std::env::args().any(|a| a == "--tray");
    let Some(held) = lock() else {
        if !tray_only {
            ask_running("show");
        }
        return;
    };
    crate::logfile::init("server");
    for f in ["show", "quit"] {
        let _ = std::fs::remove_file(folder().join(f));
    }
    let _ = std::fs::write(folder().join("version.txt"), env!("CARGO_PKG_VERSION"));

    let event_loop = EventLoop::<Ev>::with_user_event().build().expect("failed to create event loop");
    let mut app = ServerApp::new(event_loop.create_proxy(), tray_only);
    event_loop.run_app(&mut app).expect("event loop error");
    drop(app); // saves every board, frees the port ...
    log::info!("server: stopped");
    drop(held); // ... then an update may start
    update::restart_if_asked();
}

// ---------------------------------------------------------------------------
// The program
// ---------------------------------------------------------------------------

enum Ev {
    /// The server's status changed, or a background job is done.
    Wake,
    Show,
    Menu(MenuEvent),
}

enum Run {
    /// First launch: where should the boards be kept?
    Setup,
    /// Can't run right now (why); tries again by itself.
    Down(String),
    Up(Server),
}

enum Confirm {
    StopSharing { id: String, name: String, people: usize },
    Delete { id: String, name: String, bytes: u64 },
    /// `empty`: nothing is on the board, so all its files go.
    Clean { id: String, name: String, bytes: u64, empty: bool },
    ResetLink,
    /// Someone in the Members list (`server::MemberStatus`).
    Remove { id: String, name: String, kind: server::MemberKind, board: Option<String> },
    Quit,
}

struct ServerApp {
    proxy: EventLoopProxy<Ev>,
    cfg: Option<ServerConfig>,
    run: Run,
    status: Status,
    retry_at: Instant,
    view: Option<View>,
    show: bool,
    quit: bool,
    tray: Option<TrayIcon>,
    tip: String,
    open_id: Option<tray_icon::menu::MenuId>,
    quit_id: Option<tray_icon::menu::MenuId>,
    updater: Updater,
    update_tried: Option<Instant>,
    /// First launch: the folder that's suggested / was picked.
    root: PathBuf,
    picking: Option<Receiver<Option<PathBuf>>>,
    public: Option<Receiver<(Option<String>, Option<bool>)>>,
    public_at: Option<Instant>,
    /// Reachable from the internet (None = not known).
    reach: Option<bool>,
    autostart: bool,
    confirm: Option<Confirm>,
    /// Typing a web name.
    web_name: Option<String>,
    copied: Option<Instant>,
    /// The archived boards are unfolded.
    archive_open: bool,
    /// The Members list is showing (not the boards).
    members_open: bool,
    /// Removing someone also makes a new studio link.
    remove_new_link: bool,
}

impl ServerApp {
    fn new(proxy: EventLoopProxy<Ev>, tray_only: bool) -> ServerApp {
        let cfg = ServerConfig::load();
        let first = cfg.is_none();
        ServerApp {
            proxy,
            run: if first { Run::Setup } else { Run::Down("Starting...".into()) },
            cfg,
            status: Status::default(),
            retry_at: Instant::now(),
            view: None,
            show: !tray_only || first,
            quit: false,
            tray: None,
            tip: String::new(),
            open_id: None,
            quit_id: None,
            updater: Updater::new(),
            update_tried: None,
            root: crate::ffmpeg::documents_dir().join("ELMNTL Board Server"),
            picking: None,
            public: None,
            public_at: None,
            reach: None,
            autostart: crate::install::autostart(),
            confirm: None,
            web_name: None,
            copied: None,
            archive_open: false,
            members_open: false,
            remove_new_link: true,
        }
    }

    fn wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        let p = self.proxy.clone();
        Arc::new(move || {
            let _ = p.send_event(Ev::Wake);
        })
    }

    /// First launch: the folder was chosen.
    fn set_up(&mut self) {
        if let Err(e) = std::fs::create_dir_all(&self.root) {
            self.run = Run::Down(format!("Can't use {}: {e}", self.root.display()));
            return;
        }
        let cfg = ServerConfig::adopt(self.root.clone());
        cfg.save();
        self.cfg = Some(cfg);
        self.start();
        if cfg!(windows) && !crate::ffmpeg::test_copy() {
            std::thread::spawn(|| {
                let icon = folder().join("icon.ico");
                let _ = std::fs::write(&icon, include_bytes!("../assets/icon.ico"));
                if let Err(e) = crate::install::server_shortcut(&exe(), &icon) {
                    log::warn!("server: no Start menu shortcut: {e}");
                }
            });
        }
    }

    fn start(&mut self) {
        self.retry_at = Instant::now() + RETRY;
        let Some(cfg) = &self.cfg else { return };
        let port = proto::port();
        // (A missing folder must never turn into a new, empty one.)
        let why = if !cfg.root.is_dir() {
            format!("The boards folder {} isn't there. Is its drive connected?", cfg.root.display())
        } else {
            let o = server::Options {
                root: cfg.root.clone(),
                code: cfg.code.clone(),
                port,
                token: cfg.token.clone(),
                // (ELMNTL_DELETED_AFTER=<seconds>: for test copies.)
                keep_deleted: std::env::var("ELMNTL_DELETED_AFTER")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .map_or(server::KEEP_DELETED, std::time::Duration::from_secs),
                changed: self.wake(),
            };
            match server::start(o) {
                Ok(s) => {
                    log::info!("server: running on port {port}, {} boards", s.status().boards.len());
                    self.run = Run::Up(s);
                    self.public_at = None;
                    return;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => match net::port_owner(port) {
                    Some(who) => format!("Port {port} is used by {who}. Close it and the server starts by itself."),
                    None => format!("Port {port} is used by another program. Close it and the server starts by itself."),
                },
                Err(e) => format!("Couldn't start: {e}"),
            }
        };
        if !matches!(&self.run, Run::Down(w) if *w == why) {
            log::warn!("server: {why}");
        }
        self.run = Run::Down(why);
    }

    fn tick(&mut self) {
        if std::fs::remove_file(folder().join("show")).is_ok() {
            self.show = true;
        }
        if std::fs::remove_file(folder().join("quit")).is_ok() {
            self.quit = true;
        }
        if matches!(self.run, Run::Down(_)) && Instant::now() >= self.retry_at {
            self.start();
        }
        if let Run::Up(s) = &self.run {
            self.status = s.status();
        }
        if let Some(rx) = &self.picking
            && let Ok(p) = rx.try_recv()
        {
            self.root = p.unwrap_or_else(|| self.root.clone());
            self.picking = None;
        }
        // ELMNTL_TEST_SERVER=archive|delete|update|clean|clean-now (test copies): show that, to look at it.
        if crate::ffmpeg::test_copy()
            && let Ok(what) = std::env::var("ELMNTL_TEST_SERVER")
        {
            self.archive_open = true;
            if what == "update" && self.updater.ask_label() == "Check for updates" {
                self.updater.ask();
            }
            if let (Some(b), None) = (self.status.boards.iter().find(|b| b.unused > 0), &self.confirm)
                && what.starts_with("clean")
            {
                match &self.run {
                    Run::Up(s) if what == "clean-now" => s.clean(&b.id),
                    _ => self.confirm = Some(Confirm::Clean { id: b.id.clone(), name: b.name.clone(), bytes: b.unused, empty: b.files == 0 }),
                }
            }
            // (members|remove: the Members list, and asking to remove the first one that can be.)
            self.members_open |= what == "members" || what == "remove";
            if what == "remove"
                && self.confirm.is_none()
                && let Some(m) = self.status.members.iter().find(|m| m.kind != server::MemberKind::ThisPc)
            {
                self.confirm = Some(Confirm::Remove { id: m.id.clone(), name: m.name.clone(), kind: m.kind, board: m.board.clone() });
            }
            if what == "delete"
                && self.confirm.is_none()
                && let Some(b) = self.status.boards.iter().find(|b| !b.shared)
            {
                self.confirm = Some(Confirm::Delete { id: b.id.clone(), name: b.name.clone(), bytes: b.bytes });
            }
        }
        self.check_address();
        self.update();

        let people = self.status.open;
        let shared = self.status.boards.iter().filter(|b| b.shared).count();
        let tip = match &self.run {
            Run::Up(_) => format!("{TITLE}: {shared} board{}, {people} connected", if shared == 1 { "" } else { "s" }),
            _ => format!("{TITLE}: not running"),
        };
        if tip != self.tip {
            if let Some(t) = &self.tray {
                let _ = t.set_tooltip(Some(&tip));
            }
            self.tip = tip;
        }
    }

    /// Our public address (it's in the link), and whether the port is open from outside.
    fn check_address(&mut self) {
        if let Some(rx) = &self.public
            && let Ok((ip, reach)) = rx.try_recv()
        {
            self.public = None;
            self.reach = reach;
            log::info!("server: reachable from the internet: {reach:?}");
            if let (Some(ip), Some(cfg)) = (ip, &mut self.cfg)
                && cfg.public_ip.as_ref() != Some(&ip)
            {
                cfg.address_changed = cfg.public_ip.is_some();
                cfg.public_ip = Some(ip);
                cfg.save();
                log::info!("server: the public address is new");
            }
        }
        let due = self.public_at.is_none_or(|t| t.elapsed() > CHECK_PUBLIC_EVERY);
        if due && self.public.is_none() && matches!(self.run, Run::Up(_)) && !crate::ffmpeg::test_copy() {
            self.public_at = Some(Instant::now());
            let (tx, rx) = crossbeam_channel::bounded(1);
            let wake = self.wake();
            std::thread::spawn(move || {
                let _ = tx.send(net::check_public(proto::port()));
                wake();
            });
            self.public = Some(rx);
        }
    }

    /// New versions go in by themselves while nobody is on a board.
    fn update(&mut self) {
        if let Some(msg) = self.updater.poll() {
            log::info!("server: {msg}");
        }
        match self.updater.state {
            State::Available { .. } => {
                let idle = self.status.open == 0 && self.status.boards.iter().all(|b| b.arriving == 0);
                if idle && self.update_tried.is_none_or(|t| t.elapsed() > UPDATE_RETRY) {
                    self.update_tried = Some(Instant::now());
                    self.updater.start_install();
                }
            }
            State::Installed if !self.quit => {
                update::RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
                self.quit = true;
            }
            _ => {}
        }
    }

    fn ask_quit(&mut self) {
        if self.status.open > 0 {
            self.confirm = Some(Confirm::Quit);
            self.show = true;
        } else {
            self.quit = true;
        }
    }

    fn make_tray(&mut self) {
        let menu = Menu::new();
        let open = MenuItem::new("Open", true, None);
        let quit = MenuItem::new("Quit server", true, None);
        let _ = menu.append_items(&[&open, &quit]);
        self.open_id = Some(open.id().clone());
        self.quit_id = Some(quit.id().clone());
        let img = image::load_from_memory(include_bytes!("../assets/icon-256.png"))
            .map(|i| image::imageops::resize(&i.to_rgba8(), 32, 32, image::imageops::FilterType::Lanczos3));
        let icon = img.ok().and_then(|i| tray_icon::Icon::from_rgba(i.into_raw(), 32, 32).ok());
        let mut b = TrayIconBuilder::new().with_tooltip(TITLE).with_menu(Box::new(menu)).with_menu_on_left_click(false);
        if let Some(i) = icon {
            b = b.with_icon(i);
        }
        match b.build() {
            Ok(t) => self.tray = Some(t),
            Err(e) => {
                log::warn!("server: no icon by the clock: {e}");
                self.show = true; // or there'd be no way to reach it
            }
        }
        let p = self.proxy.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e| {
            let _ = p.send_event(Ev::Menu(e));
        })));
        let p = self.proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e| {
            let clicked = matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. });
            if clicked || matches!(e, TrayIconEvent::DoubleClick { .. }) {
                let _ = p.send_event(Ev::Show);
            }
        }));
    }

    // -----------------------------------------------------------------------
    // The window
    // -----------------------------------------------------------------------

    fn draw(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::NONE.fill(theme::BG32).inner_margin(egui::Margin::same(24));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);
            match &self.run {
                Run::Setup => self.draw_setup(ui),
                _ => self.draw_main(ui),
            }
        });
        let ctx = ui.ctx().clone();
        self.draw_confirm(&ctx);
        self.draw_web_name(&ctx);
    }

    fn draw_setup(&mut self, ui: &mut egui::Ui) {
        ui.label(text("Keep your boards online", 20.0, theme::WHITE));
        ui.label(text(
            "This program shares your boards with teammates while this PC is on, also when the board app is closed. \
             They need one link, and it stays the same.",
            14.0,
            theme::GREY,
        ));
        ui.add_space(10.0);
        ui.label(text("Shared boards and their media are kept in", 13.0, theme::GREY));
        ui.label(text(self.root.display().to_string(), 15.0, theme::WHITE));
        ui.horizontal(|ui| {
            if bar_button(ui, "Change folder", false).clicked() && self.picking.is_none() {
                let (tx, rx) = crossbeam_channel::bounded(1);
                let wake = self.wake();
                // (On its own thread: a dialog can't open on one that keeps drawing.)
                std::thread::spawn(move || {
                    let _ = tx.send(rfd::FileDialog::new().set_title("Folder for shared boards").pick_folder());
                    wake();
                });
                self.picking = Some(rx);
            }
        });
        if let Some(free) = net::free_space(self.root.ancestors().find(|p| p.is_dir()).unwrap_or(&self.root)) {
            ui.label(text(format!("{} GB free there", free / 1_000_000_000), 13.0, theme::GREY));
        }
        ui.add_space(10.0);
        if bar_button(ui, "Start server", true).clicked() {
            self.set_up();
        }
        ui.add_space(6.0);
        ui.label(text("Windows may ask whether it may use the network: choose Allow.", 13.0, theme::GREY));
    }

    fn draw_main(&mut self, ui: &mut egui::Ui) {
        let port = proto::port();
        let (color, title, hint) = match &self.run {
            Run::Up(_) => match (self.reach, self.public.is_some()) {
                (Some(true), _) => (theme::LILAC, "Online: reachable from the internet".to_string(), None),
                (Some(false), _) => (
                    WARN,
                    "Running, but not reachable from the internet".to_string(),
                    Some(format!("The router has to forward port {port} to this PC, and Windows Firewall has to allow {TITLE}.")),
                ),
                (None, true) => (theme::LILAC, "Running: checking the internet connection...".to_string(), None),
                (None, false) => (theme::LILAC, "Running".to_string(), None),
            },
            Run::Down(why) => (WARN, "Not running".to_string(), Some(why.clone())),
            Run::Setup => return,
        };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 28.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, color);
            ui.label(text(title, 17.0, theme::WHITE));
            let checked = matches!(self.run, Run::Up(_)) && self.public.is_none() && self.reach != Some(true);
            if checked && bar_button(ui, "Check again", false).clicked() {
                self.public_at = None;
            }
        });
        if let Some(h) = hint {
            ui.label(text(h, 13.0, WARN));
        }
        for e in [&self.status.error, &self.status.problem].into_iter().flatten() {
            ui.label(text(e.as_str(), 13.0, WARN));
        }

        // The link.
        let link = self.cfg.as_ref().and_then(|c| c.link());
        ui.add_space(4.0);
        ui.label(text("Studio link (teammates open it once; the address isn't readable in it)", 13.0, theme::GREY));
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            match &link {
                Some(l) => {
                    // (Short on screen: the page part and a bit of the rest.)
                    let short = l.strip_prefix(proto::JOIN_PAGE).map_or(l.clone(), |r| format!("elmntl-board-online/join/{}...", &r[..r.len().min(14)]));
                    ui.add(egui::Label::new(text(short, 15.0, theme::WHITE)).truncate()).on_hover_text("Copy it and send it to your teammates: it opens the app and joins this studio");
                    let just = self.copied.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                    if bar_button(ui, if just { "Copied" } else { "Copy" }, true).clicked() {
                        ui.ctx().copy_text(l.clone());
                        self.copied = Some(Instant::now());
                        if let Some(c) = self.cfg.as_mut().filter(|c| c.address_changed) {
                            c.address_changed = false;
                            c.save();
                        }
                    }
                }
                None => {
                    ui.label(text("Looking for this PC's address...", 15.0, theme::GREY));
                }
            }
        });
        if self.cfg.as_ref().is_some_and(|c| c.address_changed) {
            let named = self.cfg.as_ref().is_some_and(|c| c.web_name.is_some());
            let t = if named {
                "This PC's public address changed: point your web name at the new one."
            } else {
                "This PC's public address changed, so the link did too: send it to your teammates again."
            };
            ui.label(text(t, 13.0, WARN));
        }

        ui.add_space(6.0);
        // Boards | Members: one list at a time.
        ui.horizontal(|ui| {
            let shared = self.status.boards.iter().filter(|b| !b.archived).count();
            if tab_button(ui, &format!("Boards ({shared})"), !self.members_open).clicked() {
                self.members_open = false;
            }
            let on = self.status.members.iter().filter(|m| m.online).count();
            if tab_button(ui, &format!("Members ({on} online)"), self.members_open).on_hover_text("Who's in the studio, and who's connected now").clicked() {
                self.members_open = true;
            }
        });
        let list_h = (ui.available_height() - 104.0).max(60.0);
        if self.members_open {
            egui::ScrollArea::vertical().id_salt("members").max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                if self.status.members.is_empty() {
                    ui.label(text("Nobody yet. Teammates show up here once their app (V0.8.15 or newer) connects.", 14.0, theme::WHITE));
                }
                for m in self.status.members.clone() {
                    self.draw_member(ui, &m);
                }
            });
        } else {
        egui::ScrollArea::vertical().max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if self.status.boards.is_empty() && matches!(self.run, Run::Up(_)) {
                ui.label(text("None yet. In ELMNTL Board Online, open a board and choose File > Share online.", 14.0, theme::WHITE));
            }
            let (archived, boards): (Vec<_>, Vec<_>) = self.status.boards.clone().into_iter().partition(|b| b.archived);
            for b in &boards {
                self.draw_board(ui, b);
            }
            if archived.is_empty() {
                return;
            }
            ui.add_space(4.0);
            let arrow = if self.archive_open { "Hide archived" } else { "Archived" };
            if bar_button(ui, &format!("{arrow} ({})", archived.len()), false).clicked() {
                self.archive_open = !self.archive_open;
            }
            if self.archive_open {
                for b in &archived {
                    self.draw_board(ui, b);
                }
            }
        });
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            ui.label(text("Closing this window keeps the server running: its icon is by the clock.", 13.0, theme::GREY));
            ui.horizontal(|ui| {
                if bar_button(ui, "Open folder", false).clicked()
                    && let Some(c) = &self.cfg
                {
                    reveal(&c.root);
                }
                if bar_button(ui, "Log", false).clicked() {
                    reveal(&crate::logfile::dir());
                }
                if bar_button(ui, "Web name", false).on_hover_text("Use a name like board.example.com in the link").clicked() {
                    self.web_name = Some(self.cfg.as_ref().and_then(|c| c.web_name.clone()).unwrap_or_default());
                }
                if bar_button(ui, "Reset link", false).clicked() {
                    self.confirm = Some(Confirm::ResetLink);
                }
                if bar_button(ui, "Quit server", false).clicked() {
                    self.ask_quit();
                }
            });
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                let mut on = self.autostart;
                if ui.checkbox(&mut on, text("Start with Windows", 14.0, theme::WHITE)).changed() {
                    match crate::install::set_autostart(on.then(exe).as_deref()) {
                        Ok(()) => self.autostart = on,
                        Err(e) => log::warn!("server: couldn't change Start with Windows: {e}"),
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match &self.updater.state {
                        State::Available { version, .. } => {
                            if bar_button(ui, &format!("Update to V{version}"), true)
                                .on_hover_text("Takes a few seconds; everyone reconnects by themselves")
                                .clicked()
                            {
                                self.update_tried = Some(Instant::now());
                                self.updater.start_install();
                            }
                        }
                        State::Downloading { .. } => {
                            let p = self.updater.progress().unwrap_or(0.0) * 100.0;
                            ui.label(text(format!("Updating {p:.0}%"), 13.0, theme::LILAC));
                        }
                        _ => {
                            if bar_button(ui, self.updater.ask_label(), false).clicked() {
                                self.updater.ask();
                            }
                        }
                    }
                    ui.label(text(concat!("V", env!("CARGO_PKG_VERSION")), 13.0, theme::GREY));
                });
            });
        });
    }

    /// One line of the Members list: who, where or when last, and Remove.
    fn draw_member(&mut self, ui: &mut egui::Ui, m: &server::MemberStatus) {
        use server::MemberKind::*;
        let size = Vec2::new(ui.available_width(), 30.0);
        ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.set_min_height(30.0);
            ui.add_space(10.0);
            if m.kind != ThisPc && matches!(self.run, Run::Up(_)) {
                let tip = match m.kind {
                    Guest => "Stop this board's invite link (everyone who came with it leaves)",
                    _ => "Disconnect them, and they can't come in again",
                };
                if bar_button(ui, "Remove", false).on_hover_text(tip).clicked() {
                    self.remove_new_link = m.kind != Guest;
                    self.confirm = Some(Confirm::Remove { id: m.id.clone(), name: m.name.clone(), kind: m.kind, board: m.board.clone() });
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, 28.0), egui::Sense::hover());
                let dot = if m.online { theme::LILAC } else { theme::GREY.gamma_multiply(0.5) };
                ui.painter().circle_filled(r.center(), 4.0, dot);
                let color = if m.online { theme::WHITE } else { theme::GREY };
                ui.add(egui::Label::new(text(m.name.as_str(), 15.0, color)).truncate());
                let place = match m.board.as_deref() {
                    Some("") => "online".to_string(),
                    Some(b) => format!("on \"{b}\""),
                    None => format!("last here {}", ago(m.last)),
                };
                let what = match m.kind {
                    Member => place,
                    ThisPc => format!("this PC, {place}"),
                    Guest => format!("guest, invited to {}", m.board.as_deref().map_or("a board".to_string(), |b| format!("\"{b}\""))),
                    Older => format!("{place}, older app"),
                };
                let tip = match m.kind {
                    Older => "Their app is from before the members list: it shows only while it's connected. Once it's updated it's a member",
                    Guest => "Came with one board's invite link: sees only that board",
                    _ => "",
                };
                let l = ui.add(egui::Label::new(text(what, 13.0, if m.online { theme::LILAC } else { theme::GREY })).truncate());
                if !tip.is_empty() {
                    l.on_hover_text(tip);
                }
            });
        });
    }

    /// The studio gets a new link (the old one stops working).
    fn reset_link(&mut self) {
        if let Some(cfg) = &mut self.cfg {
            cfg.code = crate::online::random_code();
            cfg.save();
            if let Run::Up(s) = &self.run {
                s.set_code(cfg.code.clone());
            }
            log::info!("server: the link was reset");
        }
    }

    /// One line of the list: the buttons on the right, the rest gets the space that's left.
    fn draw_board(&mut self, ui: &mut egui::Ui, b: &server::BoardStatus) {
        let size = Vec2::new(ui.available_width(), 30.0);
        ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.set_min_height(30.0);
            ui.add_space(10.0);
            if b.shared {
                if bar_button(ui, "Stop sharing", false).clicked() {
                    self.confirm = Some(Confirm::StopSharing { id: b.id.clone(), name: b.name.clone(), people: b.people.len() });
                }
            } else if let Run::Up(s) = &self.run {
                if b.archived {
                    if bar_button(ui, "Restore", false).on_hover_text("Back to the list above").clicked() {
                        s.set_archived(&b.id, false);
                    }
                } else {
                    if bar_button(ui, "Share again", false).clicked() {
                        s.set_shared(&b.id, true);
                    }
                    if bar_button(ui, "Archive", false).on_hover_text("Put it away under \"Archived\". Nothing is deleted").clicked() {
                        s.set_archived(&b.id, true);
                    }
                }
                if trash_button(ui).on_hover_text("Delete: removes it and its files from this PC").clicked() {
                    self.confirm = Some(Confirm::Delete { id: b.id.clone(), name: b.name.clone(), bytes: b.bytes });
                }
            }
            if folder_button(ui).on_hover_text("Open its folder").clicked() {
                reveal(&b.dir);
            }
            if b.unused > 0 && matches!(self.run, Run::Up(_)) {
                let tip = format!("Frees {}: files of items that were deleted from the board", size_text(b.unused));
                if bar_button(ui, "Quick clean", false).on_hover_text(tip).clicked() {
                    self.confirm = Some(Confirm::Clean { id: b.id.clone(), name: b.name.clone(), bytes: b.unused, empty: b.files == 0 });
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let mut files = format!("{} file{}, {}", b.files, if b.files == 1 { "" } else { "s" }, size_text(b.bytes));
                if b.arriving > 0 {
                    files += &format!(", {} on the way", b.arriving);
                }
                // A long name is cut, so the rest of the line stays readable.
                let color = if b.shared { theme::WHITE } else { theme::GREY };
                let name = egui::Label::new(text(b.name.as_str(), 15.0, color)).truncate();
                let wide = ui.painter().layout_no_wrap(b.name.clone(), theme::rubik(15.0), color).size().x + 2.0;
                let room = (ui.available_width() - 130.0).max(60.0);
                ui.scope(|ui| {
                    ui.set_max_width(wide.min(room));
                    ui.add(name);
                });
                ui.add(egui::Label::new(text(files, 13.0, theme::GREY)).truncate())
                    .on_hover_text("Files on the board, and the space its folder takes (files of deleted items go a minute after them)");
                if !b.people.is_empty() {
                    ui.add(egui::Label::new(text(b.people.join(", "), 13.0, theme::LILAC)).truncate());
                }
            });
        });
    }

    fn draw_confirm(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.confirm else { return };
        let (title, body, yes) = match c {
            Confirm::StopSharing { name, people, .. } => (
                format!("Stop sharing \"{name}\"?"),
                match people {
                    0 => "It disappears from everyone's list. Nothing is deleted, and you can share it again.".to_string(),
                    n => format!("{n} connected now: they keep an offline copy. Nothing is deleted, and you can share it again."),
                },
                "Stop sharing",
            ),
            Confirm::Delete { name, bytes, .. } => (
                format!("Delete \"{name}\" for good?"),
                format!(
                    "Its folder with all pictures, videos and backups ({}) is removed from this PC. This can't be undone.\n\n\
                     If you may need it again, use Archive instead.",
                    size_text(*bytes)
                ),
                "Delete",
            ),
            Confirm::Clean { name, bytes, empty, .. } => (
                format!("Clean \"{name}\"?"),
                format!(
                    "Frees {}: files of items that were deleted from the board. Undo can't bring those back afterwards.{}",
                    size_text(*bytes),
                    if *empty { "\n\nNothing is on this board right now, so all of its files go." } else { " What's on the board stays." }
                ),
                "Quick clean",
            ),
            Confirm::ResetLink => (
                "Make a new studio link?".to_string(),
                "The old link stops working. Members stay in and get the new one by themselves; apps older than \
                 V0.8.15 and anyone new need the new link."
                    .to_string(),
                "Reset link",
            ),
            Confirm::Remove { name, kind, board, .. } => (
                format!("Remove {name}?"),
                match kind {
                    server::MemberKind::Guest => format!(
                        "The invite link to {} stops working, and everyone who came with it is disconnected.",
                        board.as_deref().map_or("their board".to_string(), |b| format!("\"{b}\""))
                    ),
                    server::MemberKind::Older => {
                        "They're disconnected. Their app is older than V0.8.15, so only a new studio link keeps them out.".to_string()
                    }
                    _ => "They're disconnected, and their app can't come in again.".to_string(),
                },
                "Remove",
            ),
            Confirm::Quit => (
                "Quit the server?".to_string(),
                format!("{} connected now. They keep working on their copies and reconnect when it runs again.", self.status.open),
                "Quit server",
            ),
        };
        let mut answer = None;
        let resp = modal("confirm").show(ctx, |ui| {
            ui.set_width(380.0);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);
            ui.label(text(title, 17.0, theme::WHITE));
            ui.label(text(body, 14.0, theme::GREY));
            if matches!(c, Confirm::Remove { kind: server::MemberKind::Member | server::MemberKind::Older, .. }) {
                ui.checkbox(&mut self.remove_new_link, text("Also make a new studio link", 14.0, theme::WHITE));
                ui.label(text(
                    "Then nobody can join with the old link, not even on another PC. Members stay in and get the new link by themselves.",
                    13.0,
                    theme::GREY,
                ));
            }
            ui.horizontal(|ui| {
                let delete = matches!(c, Confirm::Delete { .. } | Confirm::Clean { empty: true, .. } | Confirm::Remove { .. });
                if (if delete { danger_button(ui, yes) } else { bar_button(ui, yes, true) }).clicked() {
                    answer = Some(true);
                }
                if bar_button(ui, "Cancel", false).clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && !resp.should_close() {
            return;
        }
        let Some(c) = self.confirm.take().filter(|_| answer == Some(true)) else { return };
        match (c, &self.run) {
            (Confirm::StopSharing { id, .. }, Run::Up(s)) => s.set_shared(&id, false),
            (Confirm::Delete { id, .. }, Run::Up(s)) => s.delete(&id),
            (Confirm::Clean { id, .. }, Run::Up(s)) => s.clean(&id),
            (Confirm::ResetLink, _) => self.reset_link(),
            (Confirm::Remove { id, kind, .. }, Run::Up(s)) => {
                s.remove_member(&id);
                if self.remove_new_link && kind != server::MemberKind::Guest {
                    self.reset_link();
                }
            }
            (Confirm::Quit, _) => self.quit = true,
            _ => {}
        }
    }

    fn draw_web_name(&mut self, ctx: &egui::Context) {
        let Some(name) = &mut self.web_name else { return };
        let ip = self.cfg.as_ref().and_then(|c| c.public_ip.clone()).unwrap_or_else(|| "this PC's public address".into());
        let (mut save, mut close) = (false, false);
        let resp = modal("web-name").show(ctx, |ui| {
            ui.set_width(400.0);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);
            ui.label(text("Web name", 17.0, theme::WHITE));
            ui.label(text(
                format!("If you have a domain, point a name at {ip} and type it here. The link then survives a change of address. Empty = use the address."),
                14.0,
                theme::GREY,
            ));
            let f = ui.add(
                egui::TextEdit::singleline(name)
                    .hint_text("board.example.com")
                    .font(theme::rubik(15.0))
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(10, 8)),
            );
            let ok = clean_web_name(name).is_some();
            if !ok {
                ui.label(text("Just the name: letters, digits, dots and dashes.", 13.0, WARN));
            }
            ui.horizontal(|ui| {
                let enter = f.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                save = ok && (bar_button(ui, "Save", true).clicked() || enter);
                close = bar_button(ui, "Cancel", false).clicked();
            });
        });
        if save
            && let (Some(n), Some(cfg)) = (clean_web_name(name), &mut self.cfg)
        {
            cfg.web_name = Some(n).filter(|n| !n.is_empty());
            cfg.address_changed = false;
            cfg.save();
        }
        if save || close || resp.should_close() {
            self.web_name = None;
        }
    }
}

/// What was typed as a web name, tidied up (empty = none). None: not a name.
fn clean_web_name(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_ascii_lowercase();
    let ok = s.len() <= 253
        && !s.starts_with(['.', '-'])
        && !s.ends_with(['.', '-'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    ok.then_some(s)
}

/// "3 days ago" (`secs`: since 1970).
fn ago(secs: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let s = now.saturating_sub(secs);
    match s {
        _ if secs == 0 => "a while ago".into(),
        0..120 => "just now".into(),
        120..7200 => format!("{} minutes ago", s / 60),
        7200..86_400 => format!("{} hours ago", s / 3600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// A tab over the list: lilac underline when it's the one showing.
fn tab_button(ui: &mut egui::Ui, label: &str, on: bool) -> egui::Response {
    let g = ui.painter().layout_no_wrap(label.to_string(), theme::rubik(13.0), if on { theme::WHITE } else { theme::GREY });
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 16.0, 24.0), egui::Sense::click());
    let color = if on || resp.hovered() { theme::WHITE } else { theme::GREY };
    let g = ui.painter().layout_no_wrap(label.to_string(), theme::rubik(13.0), color);
    ui.painter().galley(egui::Pos2::new(r.left() + 8.0, r.center().y - g.size().y * 0.5 - 2.0), g, color);
    if on {
        ui.painter().hline(r.left() + 8.0..=r.right() - 8.0, r.bottom() - 2.0, Stroke::new(2.0, theme::LILAC));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn text(s: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(s).font(theme::rubik(size)).color(color)
}

fn modal(id: &str) -> egui::Modal {
    let frame = egui::Frame::NONE
        .fill(Color32::from_rgb(0x12, 0x13, 0x16))
        .stroke(Stroke::new(1.0, theme::ZOOM_BORDER))
        .corner_radius(20.0)
        .inner_margin(egui::Margin::same(24));
    egui::Modal::new(egui::Id::unique(id)).backdrop_color(Color32::from_black_alpha(150)).frame(frame)
}

/// A folder outline, like the trash button beside it.
fn folder_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
    let t = crate::ui::hover_t(ui.ctx(), &resp);
    let p = ui.painter();
    p.rect_filled(rect, 8.0, theme::BUTTON_FILL.gamma_multiply(0.6 + 0.4 * t));
    let stroke = Stroke::new(1.3, theme::lerp_color(theme::WHITE, theme::LILAC, t));
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x, y);
    p.add(egui::Shape::closed_line(
        vec![at(-6.5, -4.5), at(-2.0, -4.5), at(-0.5, -3.0), at(6.5, -3.0), at(6.5, 5.0), at(-6.5, 5.0)],
        stroke,
    ));
    p.line_segment([at(-6.5, -1.0), at(6.5, -1.0)], stroke);
    resp
}

fn reveal(dir: &Path) {
    let program = if cfg!(windows) { crate::install::system_program("explorer.exe") } else { PathBuf::from("open") };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

impl ApplicationHandler<Ev> for ServerApp {
    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {
        if self.tray.is_none() {
            self.make_tray();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: Ev) {
        match event {
            Ev::Wake => {}
            Ev::Show => self.show = true,
            Ev::Menu(m) if Some(&m.id) == self.open_id.as_ref() => self.show = true,
            Ev::Menu(m) if Some(&m.id) == self.quit_id.as_ref() => self.ask_quit(),
            Ev::Menu(_) => {}
        }
        if let Some(v) = &self.view {
            v.window.request_redraw();
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(mut view) = self.view.take() else { return };
        if view.egui_state.on_window_event(&view.window, &event).repaint {
            view.window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => {
                (self.confirm, self.web_name) = (None, None);
                if self.tray.is_none() || matches!(self.run, Run::Setup) {
                    self.quit = true; // nothing to keep running / no way back to it
                }
                return; // the view is dropped here; the server goes on
            }
            WindowEvent::Resized(s) => {
                view.gpu.resize(s.width, s.height);
                view.window.request_redraw();
            }
            WindowEvent::RedrawRequested => view.frame(|ui| self.draw(ui)),
            _ => {}
        }
        self.view = Some(view);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.tick();
        if self.quit {
            self.view = None;
            self.tray = None;
            event_loop.exit();
            return;
        }
        if std::mem::take(&mut self.show) {
            match &self.view {
                Some(v) => {
                    v.window.set_minimized(false);
                    v.window.focus_window();
                }
                None => self.view = Some(View::new(event_loop)),
            }
        }
        let mut next = Instant::now() + TICK;
        if let Some(v) = &mut self.view {
            // What's on screen can change every second; animations ask for more.
            if v.drawn.elapsed() >= TICK || v.repaint_at.is_some_and(|t| Instant::now() >= t) {
                v.repaint_at = None;
                v.drawn = Instant::now();
                v.window.request_redraw();
            }
            next = next.min(v.repaint_at.unwrap_or(next));
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

// ---------------------------------------------------------------------------
// Window + graphics card, only while the window is open
// ---------------------------------------------------------------------------

struct View {
    window: Arc<Window>,
    gpu: Gpu,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    pending: egui::TexturesDelta,
    drawn: Instant,
    repaint_at: Option<Instant>,
}

impl Drop for View {
    fn drop(&mut self) {
        self.pending.clear(); // (egui panics if updates are dropped)
    }
}

impl View {
    fn new(event_loop: &ActiveEventLoop) -> View {
        let attrs = Window::default_attributes()
            .with_title(TITLE)
            .with_active(!crate::ffmpeg::test_copy())
            .with_window_icon(crate::app::window_icon())
            .with_min_inner_size(winit::dpi::LogicalSize::new(600.0, 420.0))
            .with_inner_size(winit::dpi::LogicalSize::new(680.0, 540.0));
        let window = Arc::new(event_loop.create_window(attrs).expect("failed to create window"));
        let gpu = Gpu::new(event_loop, window.clone());
        let egui_ctx = egui::Context::default();
        theme::install_fonts(&egui_ctx);
        egui_ctx.set_visuals(theme::visuals());
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.max_texture_side as usize),
        );
        let egui_renderer =
            egui_wgpu::Renderer::new(&gpu.device, gpu.config.format, egui_wgpu::RendererOptions::default());
        window.request_redraw();
        View {
            window,
            gpu,
            egui_ctx,
            egui_state,
            egui_renderer,
            pending: Default::default(),
            drawn: Instant::now(),
            repaint_at: None,
        }
    }

    fn frame(&mut self, mut draw: impl FnMut(&mut egui::Ui)) {
        let input = self.egui_state.take_egui_input(&self.window);
        let ctx = self.egui_ctx.clone();
        let mut out = ctx.run_ui(input, |ui| draw(ui));
        self.pending.append(std::mem::take(&mut out.textures_delta));
        self.egui_state.handle_platform_output(&self.window, out.platform_output);
        let ppp = out.pixels_per_point;
        let primitives = ctx.tessellate(out.shapes, ppp);
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(TICK, |v| v.repaint_delay);
        self.repaint_at = (delay < TICK).then(|| Instant::now() + delay.max(Duration::from_millis(8)));

        let surface = match self.gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                self.gpu.reconfigure();
                t
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.gpu.reconfigure();
                self.window.request_redraw();
                return;
            }
            _ => return,
        };
        let view = surface.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let mut textures = std::mem::take(&mut self.pending);
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui_renderer.update_texture(device, queue, id, delta);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.gpu.config.width, self.gpu.config.height],
            pixels_per_point: ppp,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("server window") });
        let cmds = self.egui_renderer.update_buffers(device, queue, &mut encoder, &primitives, &screen);
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.egui_renderer.render(&mut pass, &primitives, &screen);
        }
        queue.submit(cmds.into_iter().chain(std::iter::once(encoder.finish())));
        self.window.pre_present_notify();
        queue.present(surface);
        for id in textures.free.drain() {
            self.egui_renderer.free_texture(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_names() {
        assert_eq!(clean_web_name(" https://Board.Example.com/ ").as_deref(), Some("board.example.com"));
        assert_eq!(clean_web_name("").as_deref(), Some(""));
        assert_eq!(clean_web_name("1.2.3.4").as_deref(), Some("1.2.3.4"));
        for bad in ["a b", "a/b", "name:47800", ".x", "x-"] {
            assert_eq!(clean_web_name(bad), None, "{bad}");
        }
    }
}
