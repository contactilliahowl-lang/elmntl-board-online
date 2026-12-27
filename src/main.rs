// Release builds on Windows: no console window behind the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! ELMNTL Board — infinite canvas for teams.
//!
//! Module map:
//! - `app`    — app state, window events, the per-frame loop
//! - `tools`  — mouse/keyboard interaction (pan, zoom, select, move, scale)
//! - `board`  — items on the board, spatial index (R-tree), undo/redo
//! - `camera` — world <-> screen math (f64 so the board is effectively infinite)
//! - `media`  — background image/GIF decoding, mipmaps, animation state
//! - `render` — wgpu pipelines: dot grid + instanced media quads
//! - `ui`     — egui HUD and selection overlay
//! - `video`  — video tiers, decode sessions, background prep/proxies
//! - `ffmpeg` — locating/downloading ffmpeg and running it
//! - `project`— the .elmb single-file board format
//! - `online` — live boards: server, connections, protocol; `server_app` — the server program

mod align;
mod app;
mod blur;
mod board;
mod camera;
mod comments;
mod crop;
mod draw;
mod export;
mod ffmpeg;
mod frames;
mod gpu;
mod grab;
mod hotkeys;
mod hud;
mod grab_setup;
mod inbox;
mod logfile;
mod media;
mod notes;
mod picker;
mod online;
mod pdf;
mod pets;
mod project;
mod recent;
mod sequence;
mod session;
mod shape_edit;
mod theme;
mod render;
mod server_app;
mod tools;
mod topbar;
mod prefs;
mod priority;
mod snap;
mod stats;
mod splash;
mod ui;
mod install;
mod update;
mod video;

use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

fn main() {
    // Opened by an elmntl:// link (a browser): only the window, whatever the link says.
    let by_link = std::env::args_os().nth(1).is_some_and(|a| inbox::is_link(&a));
    // Settings > Apps > Uninstall.
    if !by_link && std::env::args().any(|a| a == "--uninstall") {
        install::run_uninstall(server_app::stop_running);
        return;
    }
    // ELMNTL Board Server (Start menu, Start with Windows, File > Share online).
    if !by_link && server_app::wanted() {
        server_app::run();
        return;
    }
    // The helper that reads a dropped PDF (`pdf`): its own process, so a bad file can't hurt the app.
    if let Some(code) = pdf::helper().filter(|_| !by_link) {
        std::process::exit(code);
    }
    if install::running_installed() {
        std::thread::spawn(|| {
            install::set_version(env!("CARGO_PKG_VERSION"));
            if let Ok(exe) = std::env::current_exe() {
                install::register_links(&exe);
            }
        });
    }
    logfile::init("app");
    // "Several windows at once" off (Settings) and a window is open: it comes forward instead.
    if inbox::hand_to_open_window() {
        return;
    }
    if !ffmpeg::test_copy() || std::env::var_os("ELMNTL_GRAB_DIR").is_some() {
        std::thread::spawn(grab::update_helper);
    }
    // Have the download tools ready before the first link is pasted.
    if !ffmpeg::test_copy() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(8));
            grab_setup::start();
        });
    }

    let event_loop = EventLoop::new().expect("failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut handler = Handler { app: None };
    event_loop.run_app(&mut handler).expect("event loop error");
    drop(handler); // the app is closed (boards saved) ...
    inbox::let_go(); // (so the new version isn't sent to this closing one)
    update::restart_if_asked(); // ... then an installed update starts
}

struct Handler {
    app: Option<app::App>,
}

impl ApplicationHandler for Handler {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.app.is_none() {
            project::clear_aside();
            grab::tidy_grabs();
            self.app = Some(app::App::new(event_loop));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(app) = self.app.as_mut() {
            app.on_window_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(app) = self.app.as_mut() {
            if app.exit_requested {
                event_loop.exit(); // closing was confirmed (saved, or "Don't Save")
                return;
            }
            app.about_to_wait(event_loop);
        }
    }
}
