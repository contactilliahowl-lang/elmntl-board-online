use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use glam::DVec2;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::board::{Board, Item, ItemId, MediaId, NOTE_MEDIA, SOLID_MEDIA};
use crate::camera::Camera;
use crate::ffmpeg;
use crate::gpu::Gpu;
use crate::media::{self, Animation, Decoded, Loader, MediaKind, MediaState, MediaStore, Origin, Source};
use crate::notes::{self, Note, RasterJob, Rasterizer};
use crate::project::{self, CameraRec, NoteRec, SaveItem, SaveJob, SaveMedia, SaveOutcome};
use crate::stats::{self, why};
use crate::render::{Batch, GpuTexture, Globals, Instance, NO_FX, Renderer, Seg, rgb_hex};
use crate::tools::ToolState;
use crate::ui;
use crate::video::{self, DecodeSession, JobResult, Tier, VideoJobs, VideoSource};

mod arrivals;
mod follow;
mod sequences;
mod studio;
mod sync;
mod timeout;
pub use follow::Follow;
pub use sequences::SeqPrompt;
pub use studio::{JoinDialog, LivePrompt, Studio};
pub use sync::Link;

/// Videos, GIFs, live cursors: at most this often (the view moving: the frame cap).
const SLOW_FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// Background work (loading, proxies, saving) is looked after this often.
const WORK_EVERY: Duration = Duration::from_millis(100);
/// A message shows this long.
const STATUS_FOR: Duration = Duration::from_secs(5);
/// Reasons that draw at the frame cap.
const FAST: u16 = why::INPUT | why::UI | why::MOTION;
/// Max bytes of texture data uploaded per frame, so big drops don't cause a hitch.
const UPLOAD_BUDGET_PER_FRAME: usize = 96 * 1024 * 1024;
/// Boards that have a file are saved on their own this long after their last save
/// (untitled boards never are).
const AUTOSAVE_EVERY: Duration = Duration::from_secs(5 * 60);

const BG_COLOR: u32 = crate::theme::BG;
const DOT_COLOR: u32 = 0x262626;
const LOADING_COLOR: u32 = 0x262626;
const FAILED_COLOR: u32 = 0x4a1f1f;

#[derive(Default, Clone, Copy)]
pub struct VideoStats {
    pub videos: usize,
    /// Clips currently decoding, by tier (index = Tier as usize).
    pub playing: [usize; 6],
}

/// Which texture a run of instances uses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchKey {
    White,
    Media(MediaId),
    Note(ItemId),
    /// Pen strokes (the range is in the strokes' list).
    Segs,
}

struct NoteTexture {
    key: u64,
    scale: f32,
    /// How much of the picture the note fills (to the right and down).
    part: [f32; 2],
    texture: GpuTexture,
}

/// What to do once the "unsaved changes" question is answered.
pub enum AfterAsk {
    /// Quitting the app: go on to the next board with unsaved changes, then exit.
    Quit,
    /// Same, for a tab that isn't showing (asked without switching to it).
    QuitParked(u64),
    /// Close the showing tab.
    CloseTab,
    /// Close a tab that isn't showing.
    CloseParked(u64),
    /// Leaving the untitled board (it has no tab): then show this tab ...
    SwitchTo(u64),
    /// ... or start a new board ...
    NewBoard,
    /// ... or open this board.
    Open(PathBuf),
    /// ... or open this live board (its id on the server).
    OpenLive(String),
}

/// A board tab that isn't showing. The showing tab's state lives directly in `App`
/// (`board`, `camera`, `selection`, ...) so all the drawing/tool code works on it; switching
/// tabs swaps those fields with a `Doc` (`App::swap_active`). Media of every tab lives in
/// the one shared `MediaStore` (ids are unique), tagged with the tab's id (`Media::owner`).
pub struct Doc {
    pub id: u64,
    pub board: Board,
    pub camera: Camera,
    pub selection: HashSet<ItemId>,
    tool: ToolState,
    pub current_file: Option<PathBuf>,
    pub untitled: String,
    saved_revision: u64,
    save_rx: Option<Receiver<Result<SaveOutcome, String>>>,
    last_autosave: Instant,
    note_tex: HashMap<ItemId, NoteTexture>,
    /// A live board (or a copy of one): its own tab, saved as a team copy, not an .elmb.
    team: bool,
    /// Its connection to the board server (hidden tabs stay in sync).
    online: Option<sync::Online>,
}

impl Doc {
    fn new(id: u64, untitled: String, viewport: DVec2) -> Self {
        Self {
            id,
            board: Board::new(),
            camera: Camera::new(viewport),
            selection: HashSet::new(),
            tool: ToolState::new(),
            current_file: None,
            untitled,
            saved_revision: 0,
            save_rx: None,
            last_autosave: Instant::now(),
            note_tex: HashMap::new(),
            team: false,
            online: None,
        }
    }

    fn name(&self) -> String {
        self.current_file
            .as_ref()
            .and_then(|p| p.file_stem())
            .map_or(self.untitled.clone(), |s| s.to_string_lossy().into_owned())
    }

    fn is_dirty(&self) -> bool {
        !self.team
            && self.board.revision != self.saved_revision && !(self.board.is_empty() && self.current_file.is_none())
    }
}

/// Notes are drawn with the exact pixels once the view has been still this long.
const NOTES_REST: Duration = Duration::from_millis(120);


/// What the tab bar shows for one tab.
pub struct TabInfo {
    /// Index in `App::tabs`.
    pub slot: usize,
    /// Stays the same wherever the tab is (`MediaStore::owner`).
    pub id: u64,
    pub name: String,
    pub dirty: bool,
    pub active: bool,
    pub saving: bool,
    pub path: Option<PathBuf>,
    /// A teammate's online board (shown as a tab although it has no file).
    pub team: bool,
    /// Its board is connected live right now.
    pub live: bool,
}

/// Tab switch: darken for TAB_FADE_OUT, switch, lighten for TAB_FADE_IN (to TAB_FADE_DARK black).
const TAB_FADE_OUT: Duration = Duration::from_millis(120);
const TAB_FADE_IN: Duration = Duration::from_millis(220);
const TAB_FADE_DARK: f32 = 0.55;

#[derive(Clone, Copy)]
struct TabFade {
    start: Instant,
    /// Tab to switch to once it's dark (None = already switched, lightening).
    target: Option<usize>,
}

/// Downloaded media fade in over this long, each starting this much after the previous.
const FADE_TIME: Duration = Duration::from_millis(350);
const FADE_STAGGER: Duration = Duration::from_millis(120);

/// Frame-rate cap (120 fps).

const DIALOG_SAVE: &str = "Save";
const DIALOG_DONT_SAVE: &str = "Don't Save";

/// A note being typed (new, or an existing one being edited).
pub struct NoteEdit {
    /// None = a new note that's added to the board when you finish typing.
    pub item: Option<ItemId>,
    /// Top-left in world space.
    pub pos: DVec2,
    /// World units per note unit (how much the note box is scaled).
    pub scale: f64,
    pub text: String,
    pub size: f32,
    pub color: [u8; 4],
    /// Frames left in which the editor keeps (re)taking keyboard focus. Covers the
    /// frames right after opening, when a mouse release from the click that opened it
    /// could otherwise count as a click outside the box and close it.
    pub focus_frames: u8,
}

pub struct App {
    pub window: Arc<Window>,
    pub gpu: Gpu,
    pub renderer: Renderer,
    pub(crate) egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    /// Frosted glass behind HUD panels (None if the GPU surface can't be sampled).
    blur: Option<crate::blur::Blur>,
    /// The blurred canvas as egui textures (light / heavy blur), for `ui::glass`.
    pub glass_tex: Option<egui::TextureId>,
    pub glass_heavy: Option<egui::TextureId>,
    /// The bottom darkening strip this frame (rect + gradient layers). The blur is taken
    /// before egui draws it, so glass panels inside the strip lay it over their backdrop.
    pub strip: (egui::Rect, Vec<Vec<(f32, egui::Color32)>>),
    /// "Download media from socials" (ELMNTL Grab helper).
    pub grab: crate::grab::Grabber,
    inbox: crossbeam_channel::Receiver<serde_json::Value>,

    pub board: Board,
    pub camera: Camera,
    pub media: MediaStore,
    pub loader: Loader,
    pub video_jobs: VideoJobs,
    pub video_stats: VideoStats,
    play_log: PlayLog,
    pub selection: HashSet<ItemId>,
    pub tool: ToolState,
    /// Eased wheel zoom and pan glide (for whichever board is showing).
    pub motion: crate::tools::Motion,

    pub mods: ModifiersState,
    /// Right Alt is held (with a click on a teammate's picture: timeout).
    pub right_alt: bool,
    pub picker: crate::picker::Picker,
    pub cursor: DVec2,
    pub cursor_in_window: bool,
    pub space_down: bool,
    pub hovering_files: bool,
    pending_drops: Vec<PathBuf>,

    pub current_file: Option<PathBuf>,
    /// Name of the showing tab while it has no file ("Untitled", "Untitled 2", ...).
    untitled: String,
    /// All tabs, in order. The showing one is `None` (its state is in the fields above).
    tabs: Vec<Option<Doc>>,
    pub active_tab: usize,
    next_doc_id: u64,
    /// While quitting: tabs whose Save / Don't Save question is already answered.
    quit_answered: HashSet<u64>,
    /// The tabs in the top bar: how far they're scrolled, and the one that's being dragged.
    pub tab_row: crate::topbar::TabRow,
    /// Open files + active tab last written to session.json (rewritten when it changes).
    session_sig: String,
    /// Menu and toolbar: what's open (`hud.rs`).
    pub hud: crate::hud::Hud,
    /// The colour circles above a note (nothing: not there).
    pub note_colors: egui::Rect,
    /// Recently opened/saved boards, newest first ("Recent" menu).
    pub recent: Vec<PathBuf>,
    /// Open "Save / Don't Save / Cancel" dialog: what to do after, and its answer.
    unsaved_dialog: Option<(AfterAsk, Receiver<rfd::MessageDialogResult>)>,
    /// Set when it's OK to quit; main.rs ends the event loop.
    pub exit_requested: bool,
    /// A redraw was skipped by the frame cap and is still owed.
    redraw_deferred: bool,
    /// Why the next frame is drawn (`stats::why`), and why it keeps drawing at the frame cap (set
    /// during a frame: `animate`).
    why_next: u16,
    anim_why: u16,
    /// The F3 overlay's numbers.
    pub stats: stats::Stats,
    gpu_timer: Option<stats::GpuTimer>,
    /// When the next video frame / GIF frame is due (`about_to_wait` wakes then, one frame for all).
    video_due: Option<Instant>,
    gif_due: Option<Instant>,
    /// My cursor as a Windows pointer (Profile "for me too"): made for this skin, colour and
    /// size; and whether it's the one showing.
    own_cursor: Option<((&'static str, [u8; 3], u32), winit::window::CustomCursor)>,
    own_cursor_on: bool,
    /// egui wants a frame then (a tooltip after a delay, the text cursor blinking).
    ui_due: Option<Instant>,
    /// The window has the keyboard (another app is in front: false), is minimized.
    pub focused: bool,
    pub minimized: bool,
    saved_revision: u64,
    save_rx: Option<Receiver<Result<SaveOutcome, String>>>,
    last_autosave: Instant,
    title: String,

    pub show_help: bool,
    pub file_menu_open: bool,
    /// Logo and tab icons, rasterized for the current display scale.
    pub icons: Option<crate::theme::Icons>,
    note_raster: Rasterizer,
    note_tex: HashMap<ItemId, NoteTexture>,
    note_pending: HashMap<ItemId, (u64, f32)>,
    /// Where the notes were last drawn (centre, zoom), and since when.
    note_view: ((DVec2, f64), Instant),
    pub editing: Option<NoteEdit>,
    /// A comment being written (`comments`).
    pub comment_edit: Option<crate::comments::CommentEdit>,
    /// Where comment cards are on screen (points), and whether it's the one being typed in;
    /// the mouse is on a link in one with Ctrl held.
    pub comment_cards: Vec<(egui::Rect, bool)>,
    pub comment_link: bool,
    pub fps: f32,
    /// Slowest frame in the last second (ms) — shows stutters the fps average hides.
    pub worst_ms: f32,
    worst_window: (Instant, f32),
    pub status: Option<(String, Instant)>,
    /// It says that saving failed: shown even with the messages turned off.
    pub status_alert: bool,
    /// Downloaded items waiting for their first picture (hidden until then), with when they
    /// were added; then fading in (start time, may be in the future = staggered).
    fade_queue: Vec<(ItemId, Instant)>,
    /// The running save of the showing board was started by autosave (quieter message).
    autosaving: bool,
    /// Crop editor popup (one clip at a time) and running cuts.
    pub crop: Option<crate::crop::CropEditor>,
    /// Right-click on a clip (without moving): its menu, where (points), for which clips.
    pub clip_menu: Option<(egui::Pos2, Vec<MediaId>)>,
    /// Where the right button went down (a click opens the clip menu, a drag pans).
    pub right_press: Option<DVec2>,
    pub cut_jobs: Vec<crate::crop::CutJob>,
    /// Image sequences (`app/sequences.rs`): dropped frames that were asked about, clips being
    /// made, refreshed ones on their way to the board, and which clip came from which frames.
    pub seq_prompts: Vec<SeqPrompt>,
    pub sequences: crate::sequence::Maker,
    seq_swaps: Vec<sequences::Swap>,
    /// A clip being saved as a file ("Export").
    exporting: Option<(MediaId, Receiver<Result<PathBuf, String>>)>,
    seq_links: crate::sequence::Links,
    /// Tab switch transition in progress.
    tab_fade: Option<TabFade>,
    /// Ctrl+C of an image running in the background (message when done).
    copy_rx: Option<Receiver<Result<String, String>>>,
    /// Copied board things (pen lines, frames, several at once), and the text put on the
    /// clipboard for them: pasted while that text is still there.
    clip: Option<(String, Vec<Item>)>,
    crop_hook_done: bool,
    /// Downloaded grids still waiting for videos' real shapes.
    grids: Vec<GridBatch>,
    /// PDFs being read (`pdf`): their slides come in when done.
    pdf_jobs: Vec<PdfJob>,
    fade_start: HashMap<ItemId, Instant>,
    last_fade: Instant,
    /// Downloads on their way: a card with dot clouds where they'll land (`app/arrivals.rs`).
    waiting: Vec<arrivals::Waiting>,
    /// Downloaded items that come into focus from a blur (instead of the short fade).
    revealing: HashSet<ItemId>,
    /// A card under each arriving picture, in its shape.
    cards: Vec<arrivals::Card>,
    last_frame: Instant,
    start: Instant,
    linear_output: bool,
    /// egui texture updates not yet applied (kept if a frame is skipped).
    pending_textures: egui::TexturesDelta,
    stage_log: String,
    /// The showing board's live session (see `Doc::online`).
    pub online: Option<sync::Online>,
    /// The showing board is a live one, or a copy of one (see `Doc::team`).
    pub team: bool,
    /// Board servers this PC knows, and when it last looked for its own.
    pub studios: Vec<Studio>,
    looked_local: Instant,
    /// A board being put online.
    pub share: Option<studio::Share>,
    /// "Open the live version?" of the file that was just opened.
    pub live_prompt: Option<LivePrompt>,
    /// A hidden tab's board is swapped in for a moment (`in_tab`): no cursor, no prompts.
    in_background: bool,
    test: Option<studio::TestPlan>,
    pub join: Option<JoinDialog>,
    /// After joining a board: "Save it on this PC now?" (board name).
    pub save_prompt: Option<String>,
    /// Whose view we're following.
    pub follow: Option<Follow>,
    pub profile: crate::online::Profile,
    pub prefs: crate::prefs::Prefs,
    /// The preferences window, while it's open.
    pub prefs_dialog: Option<crate::prefs::Dialog>,
    /// App updates from GitHub Releases.
    pub updater: crate::update::Updater,
    /// The welcome screen, until it has dissolved.
    pub splash: Option<crate::splash::Splash>,
}

/// Tiny per-frame stage timer (only reported in the debug log for slow frames).
struct StageTimer {
    last: Instant,
    parts: Vec<(&'static str, f32)>,
}

impl StageTimer {
    fn new() -> Self {
        Self { last: Instant::now(), parts: Vec::new() }
    }
    fn mark(&mut self, name: &'static str) {
        let now = Instant::now();
        self.parts.push((name, (now - self.last).as_secs_f32() * 1000.0));
        self.last = now;
    }
    fn summary(&self) -> String {
        self.parts.iter().map(|(n, ms)| format!("{n} {ms:.0}")).collect::<Vec<_>>().join(", ")
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.pending_textures.clear();
    }
}

impl App {
    pub fn new(event_loop: &ActiveEventLoop) -> Self {
        ffmpeg::init();
        let profile = crate::online::Profile::load();
        let prefs = crate::prefs::Prefs::load();
        crate::board::set_id_tag(profile.tag); // before any board exists

        let attrs = Window::default_attributes()
            .with_title("ELMNTL Board Online")
            .with_active(!ffmpeg::test_copy())
            .with_window_icon(window_icon())
            .with_inner_size(winit::dpi::LogicalSize::new(1440.0, 900.0));
        let window = Arc::new(event_loop.create_window(attrs).expect("failed to create window"));

        let w = window.clone();
        let inbox = crate::inbox::watch(move || w.request_redraw());

        let gpu = Gpu::new(event_loop, window.clone());
        let renderer = Renderer::new(&gpu.device, &gpu.queue, gpu.canvas_format);

        let egui_ctx = egui::Context::default();
        crate::theme::install_fonts(&egui_ctx);
        egui_ctx.options_mut(|o| o.zoom_with_keyboard = false); // (`hud_zoom` says how big)
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.max_texture_side as usize),
        );
        let mut egui_renderer =
            egui_wgpu::Renderer::new(&gpu.device, gpu.config.format, egui_wgpu::RendererOptions::default());
        let blur = gpu.can_blur.then(|| {
            let mut b = crate::blur::Blur::new(&gpu.device);
            b.resize(&gpu.device, &mut egui_renderer, gpu.config.width, gpu.config.height);
            b
        });
        let glass_tex = blur.as_ref().and_then(|b| b.texture_id);
        let glass_heavy = blur.as_ref().and_then(|b| b.heavy_id);

        let size = window.inner_size();
        let camera = Camera::new(DVec2::new(size.width as f64, size.height as f64));
        let linear_output = gpu.canvas_format.is_srgb();

        let mut app = Self {
            window,
            gpu,
            renderer,
            egui_ctx,
            egui_state,
            egui_renderer,
            blur,
            glass_tex,
            glass_heavy,
            strip: (egui::Rect::NOTHING, Vec::new()),
            grab: crate::grab::Grabber::new(),
            inbox,
            board: Board::new(),
            camera,
            media: MediaStore::new(),
            loader: Loader::new(),
            video_jobs: VideoJobs::new(),
            video_stats: VideoStats::default(),
            play_log: PlayLog::new(),
            selection: HashSet::new(),
            tool: ToolState::new(),
            mods: ModifiersState::empty(),
            right_alt: false,
            picker: Default::default(),
            cursor: DVec2::ZERO,
            cursor_in_window: false,
            space_down: false,
            hovering_files: false,
            pending_drops: Vec::new(),
            current_file: None,
            untitled: "Untitled".into(),
            tabs: vec![None],
            active_tab: 0,
            next_doc_id: 1,
            quit_answered: HashSet::new(),
            tab_row: Default::default(),
            hud: crate::hud::Hud::new(),
            note_colors: egui::Rect::NOTHING,
            session_sig: String::new(),
            recent: crate::recent::load(),
            unsaved_dialog: None,
            exit_requested: false,
            redraw_deferred: false,
            why_next: 0,
            anim_why: 0,
            stats: stats::Stats::new(),
            gpu_timer: None,
            video_due: None,
            gif_due: None,
            own_cursor: None,
            own_cursor_on: false,
            ui_due: None,
            focused: true,
            minimized: false,
            saved_revision: 0,
            save_rx: None,
            last_autosave: Instant::now(),
            title: String::new(),
            show_help: false,
            file_menu_open: false,
            icons: None,
            note_raster: Rasterizer::new(),
            note_tex: HashMap::new(),
            note_pending: HashMap::new(),
            note_view: ((DVec2::ZERO, 0.0), Instant::now()),
            editing: None,
            comment_edit: None,
            comment_cards: Vec::new(),
            comment_link: false,
            fps: 60.0,
            worst_ms: 0.0,
            worst_window: (Instant::now(), 0.0),
            status: None,
            status_alert: false,
            fade_queue: Vec::new(),
            autosaving: false,
            grids: Vec::new(),
            pdf_jobs: Vec::new(),
            crop: None,
            clip_menu: None,
            right_press: None,
            crop_hook_done: false,
            cut_jobs: Vec::new(),
            seq_prompts: Vec::new(),
            sequences: Default::default(),
            seq_swaps: Vec::new(),
            exporting: None,
            seq_links: crate::sequence::Links::load(),
            tab_fade: None,
            motion: crate::tools::Motion::new(),
            copy_rx: None,
            clip: None,
            fade_start: HashMap::new(),
            last_fade: Instant::now(),
            waiting: Vec::new(),
            revealing: HashSet::new(),
            cards: Vec::new(),
            last_frame: Instant::now(),
            start: Instant::now(),
            linear_output,
            pending_textures: egui::TexturesDelta::default(),
            stage_log: String::new(),
            online: None,
            team: false,
            studios: Vec::new(),
            looked_local: Instant::now(),
            share: None,
            live_prompt: None,
            in_background: false,
            test: None,
            join: None,
            save_prompt: None,
            follow: None,
            profile,
            prefs_dialog: None,
            updater: crate::update::Updater::new(),
            splash: crate::splash::Splash::at_launch().filter(|_| prefs.splash),
            prefs,
        };
        app.motion.smooth = app.prefs.smooth;
        if app.splash.is_some() && app.blur.is_some() {
            let gpu = crate::splash::SplashGpu::new(&app.gpu.device, app.gpu.config.format);
            app.egui_renderer.callback_resources.insert(gpu);
        }

        // Reopen the boards that were open when the app was last closed.
        app.load_studios();
        app.restore_session();

        // Files passed on the command line: double-clicked .elmb, or media dragged onto the .exe.
        // Or an invite link (the browser hands elmntl:// links to the app).
        let (links, args): (Vec<PathBuf>, Vec<PathBuf>) = std::env::args_os().skip(1).map(PathBuf::from).partition(|a| crate::inbox::is_link(a.as_os_str()));
        if let Some(link) = links.first() {
            app.open_join_dialog(link.to_string_lossy().into_owned());
        } else if !args.is_empty() {
            app.pending_drops = args;
        }
        app.window.request_redraw();
        app
    }

    /// A popup (crop editor, join dialog) has the input: the board gets no clicks/keys.
    fn modal_open(&self) -> bool {
        self.crop.is_some()
            || !self.seq_prompts.is_empty()
            || self.join.is_some()
            || self.prefs_dialog.is_some()
            || self.save_prompt.is_some()
            || self.live_prompt.is_some()
            || self.updater.popup
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        log::info!("{msg}");
        // (One nobody sees doesn't take the place of one that matters.)
        if !self.prefs.messages && self.status_alert && self.status_visible() {
            return;
        }
        self.status = Some((msg, Instant::now()));
        self.status_alert = false;
    }

    /// Work could get lost: this shows even with the messages turned off (`Prefs::messages`).
    pub fn set_alert(&mut self, msg: String) {
        log::warn!("{msg}");
        self.status = Some((msg, Instant::now()));
        self.status_alert = true;
    }

    fn status_visible(&self) -> bool {
        self.status.as_ref().is_some_and(|(_, t)| t.elapsed() < STATUS_FOR)
    }

    pub fn is_dirty(&self) -> bool {
        !self.team
            && self.board.revision != self.saved_revision && !(self.board.is_empty() && self.current_file.is_none())
    }

    pub fn is_saving(&self) -> bool {
        self.save_rx.is_some()
    }

    pub fn file_name(&self) -> String {
        self.current_file
            .as_ref()
            .and_then(|p| p.file_stem())
            .map_or(self.untitled.clone(), |s| s.to_string_lossy().into_owned())
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------

    /// While the welcome screen is there, the first press only dissolves it.
    fn splash_takes(&mut self, event: &WindowEvent) -> bool {
        use winit::event::{ElementState::Pressed, TouchPhase};
        use winit::keyboard::{Key, NamedKey as N};
        let Some(s) = &mut self.splash else { return false };
        match event {
            // (Alt+Tab, Win, screenshots aren't meant for us. Synthetic: held down before we came.)
            WindowEvent::KeyboardInput { event: k, is_synthetic, .. } => {
                let modifier = matches!(
                    k.logical_key,
                    Key::Named(N::Alt | N::AltGraph | N::Control | N::Shift | N::Super | N::PrintScreen)
                );
                let other = modifier || self.mods.alt_key() || self.mods.super_key();
                k.state == Pressed && !k.repeat && !is_synthetic && !other && s.dismiss()
            }
            WindowEvent::MouseInput { state: Pressed, .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(winit::event::Touch { phase: TouchPhase::Started, .. }) => s.dismiss(),
            // Files were dropped, or there may be something to answer: get out of the way.
            WindowEvent::DroppedFile(_) | WindowEvent::CloseRequested => {
                s.dismiss();
                false
            }
            _ => false,
        }
    }

    pub fn on_window_event(&mut self, _event_loop: &ActiveEventLoop, event: WindowEvent) {
        // (A test copy plays its steps: a real mouse passing over it mustn't get in between.)
        let input = matches!(
            event,
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::KeyboardInput { .. }
        );
        if input && std::env::var_os("ELMNTL_TEST_DO").is_some() {
            return;
        }
        if self.stats.log {
            let name = format!("{event:?}");
            let name = name.split([' ', '(', '{']).next().unwrap_or("").to_string();
            *self.stats.events.entry(name).or_insert(0) += 1;
        }
        if input || matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(_) | WindowEvent::DroppedFile(_) | WindowEvent::ModifiersChanged(_)) {
            self.why_next |= why::INPUT;
        }
        match &event {
            WindowEvent::KeyboardInput { event: k, .. }
                if k.physical_key == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::AltRight) =>
            {
                self.right_alt = k.state == winit::event::ElementState::Pressed;
            }
            WindowEvent::Focused(false) => self.right_alt = false,
            _ => {}
        }
        if self.splash_takes(&event) {
            self.window.request_redraw();
            return;
        }
        // Eyedropper: Alt+click anywhere, also on panels and popups.
        if let WindowEvent::MouseInput { state, button: winit::event::MouseButton::Left, .. } = event {
            if state == winit::event::ElementState::Pressed && self.picking() {
                return self.pick_click();
            }
            if std::mem::take(&mut self.picker.pressed) {
                return;
            }
        }
        // Preferences > Hotkeys waiting for keys: they're the new shortcut. egui doesn't see them
        // (its Esc would close the window, its Tab would move the focus).
        if let WindowEvent::KeyboardInput { event: k, .. } = &event
            && self.prefs_dialog.as_ref().is_some_and(|d| d.recording())
        {
            if k.state == winit::event::ElementState::Pressed
                && !k.repeat
                && let winit::keyboard::PhysicalKey::Code(code) = k.physical_key
            {
                crate::prefs::record_key(self, code);
            }
            self.window.request_redraw();
            return;
        }
        let response = self.egui_state.on_window_event(&self.window, &event);
        // (egui says "repaint" for RedrawRequested too: asking again there drew nonstop, at the frame
        // cap, on every board, also an empty one. Found 25 Dec with the F3 overlay.)
        if response.repaint && !matches!(event, WindowEvent::RedrawRequested) {
            self.why_next |= why::INPUT;
            self.window.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => {
                self.request_quit();
            }
            // (Test copies: the steps say it, `focus:`.)
            WindowEvent::Focused(f) if std::env::var_os("ELMNTL_TEST_DO").is_none() => self.set_focused(f),
            WindowEvent::Resized(size) => {
                // (Minimized: Windows makes it 0 x 0. `is_minimized` said yes for test copies, which start
                // without taking the focus.)
                self.minimized = size.width == 0 || size.height == 0;
                self.gpu.resize(size.width, size.height);
                if let Some(b) = self.blur.as_mut() {
                    b.resize(&self.gpu.device, &mut self.egui_renderer, self.gpu.config.width, self.gpu.config.height);
                }
                self.camera.viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
                self.window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.frame(),
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                self.window.request_redraw(); // (the mouse cursor shows what Ctrl does here)
            }
            WindowEvent::CursorMoved { position, .. } => self.on_cursor_moved(DVec2::new(position.x, position.y)),
            WindowEvent::CursorLeft { .. } => self.cursor_in_window = false,
            WindowEvent::CursorEntered { .. } => self.cursor_in_window = true,
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == winit::event::ElementState::Pressed;
                if pressed && (response.consumed || self.modal_open()) {
                    return; // click landed on the HUD (or the crop popup is open)
                }
                self.on_mouse_button(button, state);
            }
            WindowEvent::MouseWheel { delta, .. } if !response.consumed && !self.modal_open() => self.on_wheel(delta),
            WindowEvent::PinchGesture { delta, .. } if !response.consumed && !self.modal_open() => self.on_pinch(delta),
            WindowEvent::KeyboardInput { event, .. } => {
                let blocked = self.timed_out().is_some()
                    && matches!(event.physical_key, winit::keyboard::PhysicalKey::Code(c) if !self.key_in_timeout(c));
                if !self.egui_ctx.egui_wants_keyboard_input() && !self.modal_open() && !blocked {
                    self.on_key(&event);
                }
            }
            WindowEvent::DroppedFile(_) if self.timed_out().is_some() => {
                self.hovering_files = false;
                self.set_status("You're in timeout: nothing can be added");
            }
            WindowEvent::DroppedFile(path) => {
                self.hovering_files = false;
                self.pending_drops.push(path);
                self.window.request_redraw();
            }
            WindowEvent::HoveredFile(_) => {
                self.hovering_files = true;
                self.window.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.hovering_files = false;
                self.window.request_redraw();
            }
            _ => {}
        }
    }

    /// Asleep until the next thing that needs a frame (Illia, 25 Dec: "the whole PC micro-freezes"
    /// with the app open; it drew nonstop). Each reason has its own pace, and all that's due goes into
    /// one frame: moving the view, dragging and the interface at the frame cap; videos, GIFs and live
    /// cursors at most 60 a second (`SLOW_FRAME`); background work looked at 10 times a second;
    /// another app in front: Settings "In the background" (30) for all of it; minimized: work only,
    /// nothing drawn. An empty or paused board draws nothing at all.
    pub fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.tick_stats();
        self.make_own_cursor(event_loop);
        let now = Instant::now();
        let work = self.loader.in_flight > 0
            || self.video_jobs.preparing > 0
            || self.video_jobs.proxies_pending > 0
            || self.is_saving()
            || matches!(ffmpeg::status(), ffmpeg::Status::Searching | ffmpeg::Status::Downloading)
            || self.anim_why & why::WORK != 0;
        let last = self.last_frame;
        let (fast, slow) = (last + self.frame_gap(true), last + self.frame_gap(false));
        let mut wants: Vec<(Instant, u16)> = Vec::new();
        if self.redraw_deferred {
            let fast_one = self.why_next & FAST != 0;
            wants.push((if fast_one { fast } else { slow }, self.why_next.max(why::OTHER)));
        }
        if !self.pending_drops.is_empty() {
            wants.push((now, why::INPUT));
        }
        if work {
            wants.push((last + WORK_EVERY, why::WORK));
        }
        if let Some((_, at)) = &self.status {
            let end = *at + STATUS_FOR;
            if end > last {
                wants.push((end, why::MESSAGE)); // (once more, to take it away)
            }
        }
        if let Some(t) = self.updater.due() {
            wants.push((t, why::WORK));
        }
        if !self.minimized {
            if self.anim_why & (why::MOTION | why::UI | why::TEST) != 0 {
                wants.push((fast, self.anim_why & (why::MOTION | why::UI | why::TEST)));
            }
            if self.anim_why & why::LIVE != 0 {
                wants.push((slow, why::LIVE));
            }
            if let Some(t) = self.video_due {
                wants.push((t.max(slow), why::VIDEO));
            }
            if let Some(t) = self.gif_due {
                wants.push((t.max(slow), why::MOTION));
            }
            if let Some(t) = self.ui_due {
                wants.push((t.max(fast), why::UI));
            }
        } else if self.anim_why & why::LIVE != 0 {
            wants.push((last + WORK_EVERY, why::LIVE));
        }
        let next = wants.iter().map(|w| w.0).min();
        let stats = self.stats.next_tick();
        match next {
            Some(t) if t <= now => {
                self.redraw_deferred = false;
                self.why_next |= wants.iter().filter(|w| w.0 <= now).fold(0, |a, w| a | w.1);
                self.window.request_redraw();
                event_loop.set_control_flow(stats.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
            }
            Some(t) => event_loop.set_control_flow(ControlFlow::WaitUntil(stats.map_or(t, |s| s.min(t)))),
            None => event_loop.set_control_flow(stats.map_or(ControlFlow::Wait, ControlFlow::WaitUntil)),
        }
    }

    /// Profile "for me too": my cursor picture as the Windows pointer, made again when the
    /// skin, colour or screen scale changes.
    fn make_own_cursor(&mut self, event_loop: &ActiveEventLoop) {
        if !self.profile.own_skin {
            return;
        }
        let skin = crate::prefs::skin(self.profile.skin.as_deref());
        let color = self.profile.color.unwrap_or(crate::prefs::MY_DEFAULT_COLOR);
        let px = (crate::prefs::SKIN_SIZE as f64 * self.window.scale_factor()).round().clamp(16.0, 256.0) as u32;
        let key = (skin.id, color, px);
        if self.own_cursor.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let (rgba, [x, y]) = skin.pointer_image(px, color);
        match winit::window::CustomCursor::from_rgba(rgba, px as u16, px as u16, x, y) {
            Ok(source) => {
                self.own_cursor = Some((key, event_loop.create_custom_cursor(source)));
                self.own_cursor_on = false;
                self.window.request_redraw();
            }
            Err(e) => log::warn!("own cursor: {e}"),
        }
    }

    /// After egui set its pointer: where it's the plain arrow, mine instead.
    fn show_own_cursor(&mut self, icon: egui::CursorIcon) {
        let mine = self.profile.own_skin && icon == egui::CursorIcon::Default;
        match &self.own_cursor {
            // (Every frame: egui puts the arrow back when the pointer comes back in.)
            Some((_, c)) if mine => {
                self.window.set_cursor(c.clone());
                self.own_cursor_on = true;
            }
            _ if self.own_cursor_on && icon == egui::CursorIcon::Default => {
                // Just switched off: egui thinks the arrow is still showing.
                self.window.set_cursor(winit::window::CursorIcon::Default);
                self.own_cursor_on = false;
            }
            _ => self.own_cursor_on = false,
        }
    }

    /// The least time between two frames: at the frame cap (`fast`: moving, dragging, the interface)
    /// or at most 60 a second; another app in front, Settings "In the background" too.
    fn frame_gap(&self, fast: bool) -> Duration {
        let mut gap = self.prefs.min_frame();
        if !fast {
            gap = gap.max(SLOW_FRAME);
        }
        if !self.focused
            && let Some(bg) = self.prefs.background_frame()
        {
            gap = gap.max(bg);
        }
        gap
    }

    /// Once a second, while the F3 overlay is on (or a test copy logs them): new numbers.
    fn tick_stats(&mut self) {
        let now = Instant::now();
        if !self.stats.due(now) {
            return;
        }
        let mut decoders = [0usize; 3];
        let mut hw_ok = 0;
        let mut clips = [0usize; 3];
        let owner = self.media.owner;
        for (_, m) in self.media.videos_mut() {
            let v = m.video.as_ref().expect("video");
            for s in [&v.session, &v.next].into_iter().flatten() {
                decoders[s.how() as usize] += 1;
                hw_ok += s.on_card() as usize;
            }
            if m.owner == owner {
                let i = if v.paused { 2 } else if v.session.is_some() || v.next.is_some() { 0 } else { 1 };
                clips[i] += 1;
            }
        }
        let (focused, minimized) = (self.focused, self.minimized);
        self.stats.tick(now, |s| {
            (s.decoders, s.hw_ok, s.clips, s.focused, s.minimized) = (decoders, hw_ok, clips, focused, minimized);
        });
        if self.stats.overlay {
            self.why_next |= why::OVERLAY;
            self.window.request_redraw();
        }
    }

    /// Another app came in front (false) or this one again.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        crate::priority::set_background(!focused);
        self.window.request_redraw();
    }


    // -----------------------------------------------------------------------
    // Frame
    // -----------------------------------------------------------------------

    fn frame(&mut self) {
        let now = Instant::now();
        // Frame cap (Settings, 120 fps at first): input (mouse moves etc.) can ask for redraws
        // far more often. Skip this one; about_to_wait schedules a redraw at the next allowed time.
        if now < self.last_frame + self.frame_gap(self.why_next & FAST != 0) {
            self.redraw_deferred = true;
            return;
        }
        // (What the last frame wanted to keep going counts too: it may have come by another way.)
        let reasons = match std::mem::take(&mut self.why_next) | self.anim_why {
            0 => why::OTHER,
            w => w,
        };
        let dt = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        if dt > 0.0 {
            self.fps = self.fps * 0.92 + (1.0 / dt) * 0.08;
        }
        let ms = dt * 1000.0;
        if self.worst_window.0.elapsed() > Duration::from_secs(1) {
            log::debug!("fps {:.0}, slowest frame {:.1} ms", self.fps, self.worst_window.1.max(ms));
            self.worst_ms = self.worst_window.1.max(ms);
            self.worst_window = (now, ms);
        } else {
            self.worst_window.1 = self.worst_window.1.max(ms);
        }
        if ms > 150.0 {
            log::debug!("slow frame: {ms:.0} ms (previous frame stages: {})", self.stage_log);
        }
        let mut stages = StageTimer::new();

        if !self.pending_drops.is_empty() {
            let paths = std::mem::take(&mut self.pending_drops);
            self.handle_dropped(paths);
        }
        self.pump_loader();
        self.pump_video_jobs();
        self.pump_save();
        self.update_tab_fade();
        let moving = self.tick_view();
        self.pump_inbox();
        self.pump_pdfs();
        self.pump_grab();
        self.pump_cuts();
        self.pump_sequences();
        self.pump_copy();
        self.pump_picker();
        self.pump_parked_saves(false);
        self.maybe_autosave();
        self.update_title();
        self.maybe_store_session();

        // What's on screen?
        let (vmin, vmax) = self.camera.visible_world();
        let visible_ids = self.board.query_rect(vmin, vmax);
        let visible: Vec<Item> = visible_ids.iter().filter_map(|id| self.board.get(*id).cloned()).collect();
        stages.mark("prep");

        self.anim_why = 0;
        if let Some(s) = &mut self.splash {
            s.tick(dt);
            if s.animating() {
                self.anim_why |= why::MOTION;
            }
            if s.done() {
                self.splash = None;
                self.egui_renderer.callback_resources.remove::<crate::splash::SplashGpu>();
            }
        }
        if moving || self.tab_fade.is_some() {
            self.anim_why |= why::MOTION;
        }
        if self.grab.busy()
            || !self.cut_jobs.is_empty()
            || self.sequences.busy()
            || self.exporting.is_some()
            || self.copy_rx.is_some()
            || self.picker.busy()
        {
            self.anim_why |= why::WORK; // keep polling the helper / cuts and moving the progress
        }
        self.pump_online();
        if let Some(msg) = self.updater.poll() {
            self.set_status(msg);
            if matches!(self.updater.state, crate::update::State::Installed) {
                crate::update::RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
                self.request_quit(); // Save questions first, then the new version starts
            }
        }
        if self.updater.busy() {
            self.anim_why |= why::WORK;
        }
        // ELMNTL_UPDATE_AUTO=1: install a found update without clicking, one try (for testing).
        static TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if matches!(self.updater.state, crate::update::State::Available { .. })
            && std::env::var("ELMNTL_UPDATE_AUTO").is_ok()
            && !TRIED.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            self.updater.start_install();
        }
        self.update_animations(&visible);
        self.update_videos(&visible);
        self.update_fades();
        self.update_waiting();
        self.update_crop();
        stages.mark("video");
        if self.minimized {
            // Nothing to see: the work above goes on (at `WORK_EVERY`), no drawing.
            self.poll_unsaved_dialog();
            self.stats.frame(reasons, now.elapsed().as_secs_f64() * 1000.0);
            return;
        }
        self.poll_unsaved_dialog();
        self.pump_notes();
        self.update_notes(&visible);
        let (instances, segs, batch_keys) = self.build_instances(&visible);
        stages.mark("build");

        // UI pass.
        self.egui_ctx.set_zoom_factor(self.hud_zoom());
        let raw_input = self.egui_state.take_egui_input(&self.window);
        let ctx = self.egui_ctx.clone();
        let mut actions = ui::UiActions::default();
        let mut full_output = ctx.run_ui(raw_input, |ui| actions = ui::build(self, ui, &visible));
        self.pending_textures.append(std::mem::take(&mut full_output.textures_delta));
        let icon = full_output.platform_output.cursor_icon;
        self.egui_state.handle_platform_output(&self.window, full_output.platform_output);
        self.show_own_cursor(icon);
        let ppp = full_output.pixels_per_point;
        let primitives = ctx.tessellate(full_output.shapes, ppp);
        stages.mark("ui");

        // Acquire the frame.
        let acquire_start = now.elapsed();
        // (F3 overlay: the card's own time for this frame.)
        let timing = self.stats.next_tick().is_some();
        if timing && self.gpu_timer.is_none() {
            self.gpu_timer = stats::GpuTimer::new(&self.gpu.device, &self.gpu.queue);
        }
        if timing {
            let _ = self.gpu.device.poll(wgpu::PollType::Poll);
            if let Some(ms) = self.gpu_timer.as_ref().and_then(|t| t.take()) {
                self.stats.gpu_frame(ms);
            }
        }
        let timer = self.gpu_timer.as_ref().filter(|_| timing);
        let timed = timer.is_some_and(|t| t.writes(0).is_some());
        let surface_texture = match self.gpu.surface.get_current_texture() {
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
        stages.mark("acquire");
        let acquire = now.elapsed();
        let view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let canvas_view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.gpu.canvas_format),
            ..Default::default()
        });
        let mut textures = std::mem::take(&mut self.pending_textures);

        let device = &self.gpu.device;
        let queue = &self.gpu.queue;
        let globals = self.globals();
        self.renderer.prepare(device, queue, &globals, &instances, &segs);

        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui_renderer.update_texture(device, queue, id, delta);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.gpu.config.width, self.gpu.config.height],
            pixels_per_point: ppp,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let egui_cmds = self.egui_renderer.update_buffers(device, queue, &mut encoder, &primitives, &screen);

        // Canvas pass: grid + media, into the sRGB view.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("canvas"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &canvas_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: if timed { timer.and_then(|t| t.writes(0)) } else { None },
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let white = &self.renderer.white.bind_group;
            let batches: Vec<Batch> = batch_keys
                .iter()
                .map(|(key, range)| {
                    let bg = match key {
                        BatchKey::White => white,
                        BatchKey::Media(id) => {
                            self.media.get(*id).and_then(|m| m.texture.as_ref()).map_or(white, |t| &t.bind_group)
                        }
                        BatchKey::Note(id) => self.note_tex.get(id).map_or(white, |t| &t.texture.bind_group),
                        BatchKey::Segs => return Batch::Segs(range.clone()),
                    };
                    Batch::Quads(bg, range.clone())
                })
                .collect();
            self.renderer.draw(&mut pass, &batches);
        }
        let mouse = self.mouse_pixel();
        let on_hud = self.modal_open() || ctx.is_pointer_over_egui();
        let mut pixel = None;
        if !on_hud {
            pixel = self.picker.read(device, &mut encoder, &surface_texture.texture, mouse);
        }
        // Frosted glass: blur this frame's canvas for the HUD panels.
        if let Some(blur) = &self.blur {
            blur.run(device, &mut encoder, &view);
        }
        if let Some(s) = &self.splash
            && let Some(g) = self.egui_renderer.callback_resources.get_mut::<crate::splash::SplashGpu>()
        {
            let size = (self.gpu.config.width, self.gpu.config.height);
            g.run(device, queue, &mut encoder, &view, size, s.look());
        }
        // UI pass: egui on top, into the plain view.
        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: if timed { timer.and_then(|t| t.writes(1)) } else { None },
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.egui_renderer.render(&mut pass, &primitives, &screen);
        }
        if on_hud {
            pixel = self.picker.read(device, &mut encoder, &surface_texture.texture, mouse);
        }

        if timed && let Some(t) = timer {
            t.resolve(&mut encoder);
        }
        queue.submit(egui_cmds.into_iter().chain(std::iter::once(encoder.finish())));
        if timed && let Some(t) = timer {
            t.submitted();
        }
        let cpu = now.elapsed().saturating_sub(acquire.saturating_sub(acquire_start));
        if let Some(b) = pixel {
            self.picker.sent(b);
        }
        stages.mark("submit");
        self.window.pre_present_notify();
        queue.present(surface_texture);
        stages.mark("present");
        self.stage_log = stages.summary();

        for id in textures.free.drain() {
            self.egui_renderer.free_texture(&id);
        }

        let had_action = actions.any();
        self.run_actions(actions);
        let delay = full_output.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay);
        let repaint_now = delay.is_some_and(|d| d.is_zero());
        // (Later: a tooltip that shows after a moment, the text cursor blinking.)
        self.ui_due = delay.filter(|d| !d.is_zero() && *d < Duration::from_secs(5)).map(|d| Instant::now() + d);
        if repaint_now || had_action {
            self.why_next |= why::UI;
            self.window.request_redraw();
        }
        self.stats.frame(reasons, cpu.as_secs_f64() * 1000.0);
    }

    fn run_actions(&mut self, a: ui::UiActions) {
        if a.check_updates {
            self.updater.ask();
            self.file_menu_open &= !self.updater.popup;
        }
        if a.new_board {
            self.new_board();
        }
        if a.open {
            self.open_dialog();
        }
        if a.save {
            self.save();
        }
        if a.save_as {
            self.save_as();
        }
        if a.fit {
            self.fit_view();
        }
        if a.normalize {
            self.normalize_board();
        }
        if a.commit_note {
            self.commit_edit();
        }
        if let Some(path) = a.open_recent {
            self.open_recent(path);
        }
        if a.clear_recent {
            crate::recent::clear(&mut self.recent);
        }
        if let Some(i) = a.close_tab {
            self.close_tab(i);
        }
        if let Some(i) = a.switch_tab {
            self.switch_tab_animated(i);
        }
        if let Some(p) = a.pause_all {
            self.set_all_paused(p);
        }
        if let Some((item, mid)) = a.open_crop {
            self.open_crop(item, mid);
        }
        if let Some(mid) = a.refresh {
            self.refresh_sequence(mid);
        }
        if let Some(mid) = a.export {
            self.export_clip(mid, self.mods.control_key() || self.mods.super_key());
        }
        if let Some((mid, fps)) = a.seq_fps {
            self.sequence_fps(mid, fps);
        }
        if let Some(clips) = a.sequences {
            self.answer_sequences(clips);
        }
        if a.crop_commit {
            self.commit_crop();
        }
        if a.crop_close {
            self.crop = None;
        }
        if a.share_online {
            self.share_online();
        }
        if a.prefs {
            self.open_prefs();
        }
        if a.join_dialog {
            self.open_join_dialog(String::new());
        }
        if a.get_extension {
            match crate::grab::open_download() {
                Ok(()) => self.set_status("Downloading in your browser: unzip it and open START HERE"),
                Err(e) => self.set_status(format!("Couldn't open the browser: {e}")),
            }
        }
        if let Some((link, name)) = a.join {
            self.set_profile_name(&name);
            self.join_studio(&link);
        }
        if let Some(board) = a.open_live {
            self.open_live(&board);
        }
        if a.open_live_version {
            self.open_live_version();
        }
        if let Some(i) = a.forget_studio {
            self.forget_studio(i);
        }
        if let Some(new) = a.invite {
            self.invite(new);
        }
        if a.start_server {
            self.start_server();
        }
        if let Some(p) = a.open_team_copy {
            self.open_team_copy(&p);
        }
        if a.push_online {
            self.push_online();
        }
        if a.save_local_copy {
            self.save_local_copy();
        }
        if a.update {
            self.updater.start_install();
        }
        if let Some((from, to)) = a.move_tab {
            self.move_tab(from, to);
        }
        if let Some((clips, on)) = a.always_play {
            for mid in clips {
                if let Some(v) = self.video_mut(mid) {
                    v.always_play = on;
                }
            }
            self.board.touch(); // (saved in the board file, like the speed)
        }
        if a.always_play_done {
            self.clip_menu = None;
        }
        if let Some(id) = a.timeout_peer {
            self.timeout_peer(id);
        }
        if let Some(id) = a.go_to_peer {
            self.follow_peer(id);
        }
        if a.stop_following {
            self.stop_following();
        }
        if let Some(link) = a.copy_link {
            self.copy_link(link);
        }
        for action in a.playback {
            match action {
                ui::PlayAction::Toggle(m) => self.video_toggle(m),
                ui::PlayAction::Seek(m, t, pause) => self.video_seek(m, t, pause),
                ui::PlayAction::ScrubStart(m) => self.scrub_start(m),
                ui::PlayAction::Step(m, n) => self.video_step(m, n),
                ui::PlayAction::Speed(m, s) => self.video_speed(m, s),
            }
        }
    }

    fn update_title(&mut self) {
        let title = format!("{}{} — ELMNTL Board Online", if self.is_dirty() { "• " } else { "" }, self.file_name());
        if title != self.title {
            self.window.set_title(&title);
            self.title = title;
        }
    }

    fn globals(&self) -> Globals {
        let lin = self.linear_output;
        let mut bg = rgb_hex(BG_COLOR, lin);
        let dot = rgb_hex(DOT_COLOR, lin);
        bg[3] = 1.0;
        let dpi = self.window.scale_factor() as f32;
        let (g0, g1) = self.grid_levels();
        Globals {
            viewport: [self.camera.viewport.x as f32, self.camera.viewport.y as f32],
            _pad: [0.0; 2],
            grid0: g0,
            grid1: g1,
            bg,
            dot: [dot[0], dot[1], dot[2], 1.1 * dpi],
        }
    }

    /// Two dot-grid levels (fine + coarse, 4x apart). Spacing and offset are computed
    /// here in f64 so the grid stays exact however far you scroll.
    fn grid_levels(&self) -> ([f32; 4], [f32; 4]) {
        const BASE: f64 = 32.0;
        const MIN_PX: f64 = 18.0;
        let zoom = self.camera.zoom;
        let k = ((MIN_PX / (BASE * zoom)).ln() / 4f64.ln()).ceil();
        let spacing0 = BASE * 4f64.powf(k); // world units
        let level = |spacing: f64, alpha: f64| -> [f32; 4] {
            let px = spacing * zoom;
            let off = |c: f64, half: f64| ((-c).rem_euclid(spacing) * zoom + half).rem_euclid(px);
            let ox = off(self.camera.center.x, self.camera.viewport.x * 0.5);
            let oy = off(self.camera.center.y, self.camera.viewport.y * 0.5);
            [px as f32, alpha as f32, ox as f32, oy as f32]
        };
        let px0 = spacing0 * zoom;
        let fade = ((px0 - MIN_PX) / (MIN_PX * 1.5)).clamp(0.0, 1.0);
        (level(spacing0, fade), level(spacing0 * 4.0, 1.0))
    }

    fn update_animations(&mut self, visible: &[Item]) {
        self.gif_due = None;
        if self.minimized {
            return;
        }
        let t_ms = self.start.elapsed().as_millis() as u64;
        let mut seen: HashSet<MediaId> = HashSet::new();
        for item in visible {
            if !seen.insert(item.media) {
                continue;
            }
            let Some(m) = self.media.map.get_mut(&item.media) else { continue };
            let media::Media { animation, texture, .. } = m;
            if let (Some(anim), Some(tex)) = (animation.as_mut(), texture.as_ref()) {
                if let Some(ms) = anim.next_change_ms(t_ms) {
                    let at = Instant::now() + Duration::from_millis(ms);
                    self.gif_due = Some(self.gif_due.map_or(at, |d| d.min(at)));
                }
                let f = anim.frame_at(t_ms);
                if f != anim.shown {
                    self.renderer.update_texture(&self.gpu.queue, tex, &anim.frames[f]);
                    anim.shown = f;
                }
            }
        }
    }

    /// Video level-of-detail: decide a tier per clip from its on-screen size, start/stop
    /// ffmpeg decoders accordingly, and upload the newest due frame of each.
    fn update_videos(&mut self, visible: &[Item]) {
        let now = Instant::now();
        let zoom = self.camera.zoom;
        // When the next frame of a playing clip is due (all clips: one frame, `about_to_wait`).
        let mut due: Option<Instant> = None;
        let mut due_at = |t: Instant| due = Some(due.map_or(t, |d: Instant| d.min(t)));
        let soon = now + Duration::from_millis(30);

        // (Clips just outside play too, small: moving or zooming out, they're there already.)
        // Minimized: none (the app plays no sound, so nothing is heard either).
        let mut heights: HashMap<MediaId, f64> = HashMap::new();
        let (vmin, vmax) = self.camera.visible_world();
        let margin = (vmax - vmin) * video::VIEW_MARGIN;
        let around = if self.minimized { Vec::new() } else { self.board.query_rect(vmin - margin, vmax + margin) };
        for id in around {
            let Some((media, h)) = self.board.get(id).map(|it| (it.media, it.size.y * zoom)) else { continue };
            if self.media.get(media).is_some_and(|m| m.video.is_some()) {
                let near = heights.entry(media).or_insert(0.0);
                *near = near.max(h.min(200.0));
            }
        }
        for it in visible.iter().filter(|_| !self.minimized) {
            if let Some(h) = heights.get_mut(&it.media) {
                *h = h.max(it.size.y * zoom);
            }
        }
        // "Always play when out of view" (right-click a clip): it goes on decoding, small, out of view
        // too (not on other tabs, not minimized).
        if !self.minimized {
            let owner = self.media.owner;
            let mut sizes: HashMap<MediaId, f64> = HashMap::new();
            for it in self.board.items() {
                let h = sizes.entry(it.media).or_insert(0.0);
                *h = h.max(it.size.y * zoom);
            }
            for (id, m) in self.media.videos_mut() {
                let v = m.video.as_ref().expect("video");
                if v.always_play && !v.paused && m.owner == owner && !heights.contains_key(&id) {
                    let h = sizes.get(&id).copied().unwrap_or(0.0);
                    if h > 0.0 {
                        heights.insert(id, h.clamp(Tier::UP[1] + 1.0, 200.0));
                    }
                }
            }
        }

        // Paused clips that play again at once: the last ones, and what's selected.
        let selected: HashSet<MediaId> = self.selection.iter().filter_map(|id| Some(self.board.get(*id)?.media)).collect();
        let mut held: Vec<(Instant, MediaId, usize)> = Vec::new();
        for (id, m) in self.media.videos_mut() {
            let v = m.video.as_ref().expect("video");
            if let Some(&h) = heights.get(&id)
                && v.paused
                && (v.session.is_some() || v.next.is_some() || selected.contains(&id))
            {
                held.push((v.paused_since, id, v.hold_cost(h)));
            }
        }
        held.sort_by(|a, b| b.cmp(a));
        let mut left = video::HOLD_BUDGET;
        held.retain(|(_, _, cost)| {
            let fits = *cost <= left;
            left -= if fits { *cost } else { 0 };
            fits
        });

        let mut desired: Vec<(MediaId, Tier, f64)> = Vec::new();
        let mut paused: HashSet<MediaId> = HashSet::new();
        for (id, m) in self.media.videos_mut() {
            let v = m.video.as_ref().expect("video");
            if v.paused {
                paused.insert(id);
            }
            let tier = match heights.get(&id) {
                Some(&h) if let Some(info) = v.info && (!v.paused || held.iter().any(|(_, k, _)| *k == id)) => {
                    Tier::for_height(h, v.tier).min(Tier::enough_for(info.height))
                }
                _ => Tier::Poster,
            };
            desired.push((id, tier, heights.get(&id).copied().unwrap_or(0.0)));
        }
        // The best qualities go to the biggest clips on screen, and what plays comes first; the rest
        // get the next one down.
        // (The same size: always in the same order, or they'd take turns.)
        desired.sort_by(|a, b| paused.contains(&a.0).cmp(&paused.contains(&b.0)).then(b.2.total_cmp(&a.2)).then(a.0.cmp(&b.0)));
        let (mut full, mut max, mut p720, mut playing) = (0, 0, 0, 0);
        for d in desired.iter_mut() {
            if d.1 != Tier::Poster {
                playing += 1;
                if playing > self.prefs.decoders() {
                    d.1 = Tier::Poster;
                }
            }
            if d.1 == Tier::Max {
                if max < video::MAX_BUDGET {
                    max += 1;
                } else {
                    d.1 = Tier::Full;
                }
            }
            if d.1 >= Tier::Full {
                if full < video::FULL_BUDGET {
                    full += 1;
                } else {
                    d.1 = Tier::P720;
                }
            }
            if d.1 == Tier::P720 {
                if p720 < video::P720_BUDGET {
                    p720 += 1;
                } else {
                    d.1 = Tier::P360;
                }
            }
        }

        // Clips without proxies decode the original: cap those (biggest first), rest wait on poster.
        let mut no_proxy = 0;
        for d in desired.iter_mut() {
            if matches!(d.1, Tier::P180 | Tier::P360 | Tier::P720) {
                let needs = self.media.get(d.0).and_then(|m| m.video.as_ref()).is_some_and(|v| v.needs_original(d.1));
                if needs {
                    if no_proxy < video::NO_PROXY_BUDGET {
                        no_proxy += 1;
                    } else {
                        d.1 = Tier::Poster;
                    }
                }
            }
        }

        let ff = match ffmpeg::status() {
            ffmpeg::Status::Ready(p) => Some(p),
            _ => None,
        };
        let mut spawns = 0;
        let owner = self.media.owner;
        let videos = desired.iter().filter(|d| self.media.get(d.0).is_some_and(|m| m.owner == owner)).count();
        let mut stats = VideoStats { videos, ..Default::default() };
        for (id, tier, on_screen_h) in desired {
            let Some(m) = self.media.map.get_mut(&id) else { continue };
            let media::Media { video, texture, .. } = m;
            let v = video.as_mut().expect("video");
            if v.tier != tier {
                (v.tier, v.tier_since) = (tier, now);
            }

            // Paused at a new time (scrub / frame step): grab that exact frame.
            if let Some(rx) = &v.seek_rx {
                if let Ok(result) = rx.try_recv() {
                    v.seek_rx = None;
                    match result {
                        Some(r) => {
                            upload_frame(&self.renderer, &self.gpu, texture, r.width, r.height, &r.data);
                            v.still_h = r.height;
                        }
                        None => v.still_h = u32::MAX, // (no sharper one from this file)
                    }
                }
            }

            // Paused while small and looked at closer since: once the size has stood still for a
            // moment, the same frame again, as sharp as it's shown now.
            // (Only when it's stretched now: not for every clip paused at overview.)
            let stretched = (v.still_h as f64) * 1.12 < on_screen_h;
            let want_h = if v.paused && stretched && v.next.is_none() && v.seek_rx.is_none() && !v.want_seek && ff.is_some() {
                v.seek_source(on_screen_h).map(|(_, _, h)| h).filter(|&h| h > v.still_h)
            } else {
                None
            };
            match (want_h, v.sharpen) {
                (None, _) => v.sharpen = None,
                (Some(h), Some((was, since))) if was == h => {
                    if now - since >= video::SETTLE && spawns < video::MAX_SPAWNS_PER_FRAME {
                        (v.want_seek, v.sharpen) = (true, None);
                        spawns += 1;
                    } else {
                        due_at(soon);
                    }
                }
                (Some(h), _) => {
                    v.sharpen = Some((h, now));
                    due_at(soon);
                }
            }
            if v.paused && v.want_seek && v.seek_rx.is_none() {
                if let (Some(ff), Some((path, w, h))) = (&ff, v.seek_source(on_screen_h)) {
                    let t = v.paused_at - 0.5 / v.fps();
                    v.seek_rx = Some(video::spawn_seek(ff, &path, t, w, h));
                    v.want_seek = false;
                }
            }
            if v.seek_rx.is_some() {
                due_at(soon); // keep polling until the frame arrives
            }

            // While zooming, what plays goes on as it is until the size has settled.
            let settled = now - v.tier_since >= video::SETTLE || (v.session.is_none() && v.next.is_none());
            // Out of view (paused by the view, never by the user): stops decoding after a moment, so
            // panning past doesn't stop and start it; the last picture stays. Minimized: at once.
            let gone = now - v.tier_since >= video::OUT_OF_VIEW_WAIT || self.minimized || (v.session.is_none() && v.next.is_none());
            if tier == Tier::Poster && (gone || v.paused) {
                v.stop(); // the last decoded frame stays on screen
                continue;
            }
            if v.paused {
                // It stands still, on the frame that was due then.
                if let Some(s) = v.session.as_mut()
                    && let Some(frame) = s.poll(now)
                {
                    upload_frame(&self.renderer, &self.gpu, texture, s.width, s.height, &frame.data);
                    v.still_h = s.height;
                }
                // Moved, or paused long ago: a decoder gets ready where it is now.
                if v.session.is_none() && v.next.is_none() && selected.contains(&id) && ff.is_some() {
                    if v.want_seek || v.seek_rx.is_some() || now - v.paused_since < video::SETTLE || spawns >= video::MAX_SPAWNS_PER_FRAME {
                        due_at(soon);
                    } else if v.retry_at.is_none_or(|t| now >= t)
                        && let (Some(ff), Some((path, w, h)), Some(info)) = (&ff, v.source_for(tier), v.info)
                    {
                        let reel = video::Reel { path: &path, width: w, height: h, fps: play_fps(info.fps, tier), speed: v.speed, how: v.decode(tier) };
                        v.next = Some(DecodeSession::held(ff, reel, v.paused_at, v.paused_since, v.round(), tier));
                        spawns += 1;
                        self.play_log.starts += 1;
                    }
                }
                continue;
            }

            // Start a new session when the tier changes, or when a proxy became available
            // for the tier we're already playing from the original.
            let source = v.source_for(tier);
            let matches = |s: &DecodeSession| !s.stale && s.tier == tier && source.as_ref().is_some_and(|(p, _, _)| *p == s.path);
            let moved = v.next.is_none() && v.session.as_ref().is_some_and(|s| s.stale);
            let wants_new = tier != Tier::Poster && (settled || moved) && !v.session.as_ref().is_some_and(matches) && !v.next.as_ref().is_some_and(matches);
            let may_retry = v.retry_at.is_none_or(|t| now >= t);
            if wants_new && may_retry && spawns < video::MAX_SPAWNS_PER_FRAME
                && let (Some(ff), Some((path, w, h)), Some(info)) = (&ff, source, v.info) {
                    let reel = video::Reel { path: &path, width: w, height: h, fps: play_fps(info.fps, tier), speed: v.speed, how: v.decode(tier) };
                    v.next = Some(DecodeSession::looping(ff, reel, v.media_time(now), now, v.round(), tier));
                    spawns += 1;
                    self.play_log.starts += 1;
                }

            // Swap in the warming-up session once it has produced a frame.
            let mut moves = false;
            if let Some(next) = v.next.as_mut() {
                if let Some(frame) = next.poll(now) {
                    moves = true;
                    let next = v.next.take().expect("next");
                    upload_frame(&self.renderer, &self.gpu, texture, next.width, next.height, &frame.data);
                    v.still_h = next.height;
                    v.session = Some(next);
                } else if next.dead {
                    v.next = None;
                    v.retry_at = Some(now + Duration::from_secs(3));
                }
            }
            if let Some(s) = v.session.as_mut() {
                if let Some(frame) = s.poll(now) {
                    moves = true;
                    upload_frame(&self.renderer, &self.gpu, texture, s.width, s.height, &frame.data);
                    v.still_h = s.height;
                }
                if let Some(at) = v.resumed.filter(|_| moves) {
                    log::debug!("plays again after {:.0} ms", (now - at).as_secs_f64() * 1000.0);
                    v.resumed = None;
                }
                if on_screen_h > 0.0 {
                    self.play_log.late = self.play_log.late.max(s.late(now));
                }
                if s.dead {
                    // (A broken file: not again at once.)
                    v.retry_at = (!s.worked()).then(|| now + Duration::from_secs(3));
                    v.session = None;
                }
            }
            if let Some(t) = v.active_tier() {
                stats.playing[t as usize] += 1;
            }
            for s in [&v.session, &v.next].into_iter().flatten() {
                match s.next_due() {
                    Some(t) => due_at(t),
                    None => due_at(soon), // (warming up: no clock yet)
                }
            }
        }
        // (A paused clip's decoder that hasn't shown its frame yet.)
        for (_, m) in self.media.videos_mut() {
            let v = m.video.as_ref().expect("video");
            if v.paused && [&v.session, &v.next].into_iter().flatten().any(|s| !s.worked()) {
                due_at(soon);
            }
        }
        self.video_due = due;
        self.video_stats = stats;
        if self.play_log.since.elapsed() > Duration::from_secs(1) {
            let PlayLog { late, starts, .. } = std::mem::replace(&mut self.play_log, PlayLog::new());
            if videos > 0 {
                log::debug!("clips {:?}, latest frame {:.0} ms late, {starts} decoders started", stats.playing, late * 1000.0);
            }
        }
    }

    /// Build one instance per visible item, grouped into runs that share a texture.
    /// Downloaded media appear one by one: each fades 0 -> 100 % once its picture is ready.
    fn update_fades(&mut self) {
        if self.fade_queue.is_empty() && self.fade_start.is_empty() {
            self.revealing.clear();
            return;
        }
        let now = Instant::now();
        let mut i = 0;
        while i < self.fade_queue.len() {
            let (id, added) = self.fade_queue[i];
            let ready = match self.board.get(id).and_then(|it| self.media.get(it.media)) {
                Some(m) => m.texture.is_some() || matches!(m.state, MediaState::Failed(_)),
                None => true, // deleted meanwhile
            };
            // Give up waiting after 20 s (shows normally, loading grey and all).
            let ready = ready && self.card_ready(id);
            if ready || now - added > Duration::from_secs(20) {
                let stagger = if self.revealing.contains(&id) { arrivals::REVEAL_STAGGER } else { FADE_STAGGER };
                let start = now.max(self.last_fade + stagger);
                self.last_fade = start;
                self.fade_start.insert(id, start);
                self.fade_queue.remove(i);
            } else {
                i += 1;
            }
        }
        let revealing = &mut self.revealing;
        self.fade_start.retain(|id, start| {
            let keep = now < *start + if revealing.contains(id) { arrivals::REVEAL } else { FADE_TIME };
            if !keep {
                revealing.remove(id);
            }
            keep
        });
        self.anim_why |= why::MOTION; // keep drawing until every fade is done
    }

    /// 0..1 opacity of an item that's fading in (1 = normal).
    fn fade_alpha(&self, id: ItemId) -> f32 {
        if self.fade_queue.iter().any(|(q, _)| *q == id) {
            return 0.0;
        }
        match self.fade_start.get(&id) {
            Some(start) => {
                let now = Instant::now();
                if now < *start {
                    return 0.0;
                }
                if self.revealing.contains(&id) {
                    return Self::reveal_look((now - *start).as_secs_f32(), 0.0).0;
                }
                let t = ((now - *start).as_secs_f32() / FADE_TIME.as_secs_f32()).clamp(0.0, 1.0);
                1.0 - (1.0 - t).powi(3) // ease-out
            }
            None => 1.0,
        }
    }

    fn build_instances(&self, visible: &[Item]) -> (Vec<Instance>, Vec<Seg>, Vec<(BatchKey, Range<u32>)>) {
        let lin = self.linear_output;
        let editing_item = self.editing.as_ref().and_then(|e| e.item);
        let mut instances = Vec::with_capacity(visible.len());
        let mut segs: Vec<Seg> = Vec::new();
        let mut batches: Vec<(BatchKey, Range<u32>)> = Vec::new();
        for it in visible {
            if let Some(s) = &it.stroke {
                let mut color = self.ink(it.color);
                if !self.fade_start.is_empty() || !self.fade_queue.is_empty() {
                    color[3] *= self.fade_alpha(it.id);
                }
                let fill = match s.turned(it.pos, it.size) {
                    Some(t) => Some((t.c - t.half(), t.c + t.half(), t.angle())),
                    None => s.fill_box(it.pos, it.size).map(|(min, max)| (min, max, 0.0)),
                };
                match fill {
                    Some((min, max, angle)) => self.add_fill(&mut segs, &mut batches, s.fill, min, max, angle, s.round(it.size), color),
                    None => self.add_stroke(&mut segs, &mut batches, s.world(it.pos, it.size).into_iter(), s.width(it.size), color),
                }
                continue;
            }
            let (key, color) = if it.is_note() {
                // The editor draws the note while it's being typed; skip until rendered once.
                if editing_item == Some(it.id) || !self.note_tex.contains_key(&it.id) {
                    continue;
                }
                (BatchKey::Note(it.id), [1.0; 4])
            } else if it.media == SOLID_MEDIA {
                (BatchKey::White, [it.color[0], it.color[1], it.color[2], 1.0])
            } else {
                match self.media.get(it.media) {
                    Some(m) if m.texture.is_some() => (BatchKey::Media(it.media), [1.0; 4]),
                    Some(m) if matches!(m.state, MediaState::Failed(_)) => (BatchKey::White, rgb_hex(FAILED_COLOR, lin)),
                    _ => (BatchKey::White, rgb_hex(LOADING_COLOR, lin)),
                }
            };
            let rect = |pos: DVec2, size: DVec2| {
                let (p, s) = (self.camera.world_to_screen(pos), size * self.camera.zoom);
                [p.x as f32, p.y as f32, s.x as f32, s.y as f32]
            };
            // Just downloaded: its card (dot clouds) under it, in its shape.
            if !self.cards.is_empty()
                && let Some(card) = self.arrival_card(it.id, rect(it.pos, it.size))
            {
                instances.push(card);
                let end = instances.len() as u32;
                batches.push((BatchKey::White, end - 1..end));
            }
            let mut color = color;
            if !self.fade_start.is_empty() || !self.fade_queue.is_empty() {
                let a = self.fade_alpha(it.id);
                if a <= 0.0 {
                    continue;
                }
                color[3] *= a;
            }
            let i = instances.len() as u32;
            // While it's being cropped, what's cut off shows faintly.
            let cropping = key == BatchKey::Media(it.media) && self.cropping() == Some(it.id);
            if cropping {
                let (pos, size) = it.whole();
                instances.push(Instance { rect: rect(pos, size), color: [1.0, 1.0, 1.0, 0.25], uv: [0.0, 0.0, 1.0, 1.0], fx: NO_FX });
            }
            let mut uv = it.crop.filter(|_| key != BatchKey::White).unwrap_or([0.0, 0.0, 1.0, 1.0]).map(|v| v as f32);
            let mut rect = rect(it.pos, it.size);
            if let (Some(note), Some(t)) = (&it.note, self.note_tex.get(&it.id)) {
                uv = [0.0, 0.0, t.part[0], t.part[1]];
                // Pixel for pixel: on whole pixels, or it would be blurred.
                if notes::same_scale(t.scale, self.note_scale(it, note)) && self.notes_still() {
                    (rect[0], rect[1]) = (rect[0].round(), rect[1].round());
                }
            }
            // Just downloaded: in focus from a blur, dot clouds over it fading away.
            let reveal = self.reveal_time(it.id).map(|t| Self::reveal_look(t, rect[2].min(rect[3])));
            let fx = match reveal {
                Some((_, blur, _)) if key != BatchKey::White => [blur, 0.0, 0.0, 0.0],
                _ => NO_FX,
            };
            instances.push(Instance { rect, color, uv, fx });
            let end = instances.len() as u32;
            match batches.last_mut() {
                Some((k, r)) if *k == key => r.end = end,
                _ => batches.push((key, i..end)),
            }
            if let Some((_, _, dots)) = reveal
                && dots > 0.0
            {
                instances.push(self.reveal_dots(it.id, rect, dots * color[3].min(1.0)));
                let end = instances.len() as u32;
                batches.push((BatchKey::White, end - 1..end));
            }
        }
        // Downloads still on their way.
        for card in self.waiting_cards() {
            instances.push(card);
            let end = instances.len() as u32;
            match batches.last_mut() {
                Some((BatchKey::White, r)) if r.end == end - 1 => r.end = end,
                _ => batches.push((BatchKey::White, end - 1..end)),
            }
        }
        // The line being drawn, on top of everything.
        if let Some((pts, width, color, fill, round)) = self.live_stroke() {
            let color = self.ink(color);
            if fill != 0 {
                let (min, max) = pts.iter().fold((pts[0], pts[0]), |(a, b), p| (a.min(*p), b.max(*p)));
                self.add_fill(&mut segs, &mut batches, fill, min, max, 0.0, round, color);
            } else {
                self.add_stroke(&mut segs, &mut batches, pts.into_iter(), width, color);
            }
        }
        (instances, segs, batches)
    }

    /// A stroke's colour for the canvas (`Item::color` is linear RGB).
    fn ink(&self, c: [f32; 3]) -> [f32; 4] {
        let c = if self.linear_output { c } else { c.map(crate::render::linear_to_srgb) };
        [c[0], c[1], c[2], 1.0]
    }

    /// A filled rectangle (corners rounded by `round`) or ellipse, from `min` to `max` (world),
    /// turned by `angle` around its middle.
    #[allow(clippy::too_many_arguments)]
    fn add_fill(&self, segs: &mut Vec<Seg>, batches: &mut Vec<(BatchKey, Range<u32>)>, fill: u8, min: DVec2, max: DVec2, angle: f64, round: f64, color: [f32; 4]) {
        if color[3] <= 0.0 {
            return;
        }
        let (a, b) = (self.camera.world_to_screen(min), self.camera.world_to_screen(max));
        let i = segs.len() as u32;
        let r = (round * self.camera.zoom) as f32;
        segs.push(Seg { ends: [a.x as f32, a.y as f32, b.x as f32, b.y as f32], color, width: [r, fill as f32, angle as f32, 0.0] });
        match batches.last_mut() {
            Some((BatchKey::Segs, r)) => r.end = i + 1,
            _ => batches.push((BatchKey::Segs, i..i + 1)),
        }
    }

    /// The pieces of a stroke (points and width in world units).
    fn add_stroke(&self, segs: &mut Vec<Seg>, batches: &mut Vec<(BatchKey, Range<u32>)>, pts: impl Iterator<Item = DVec2>, width: f64, color: [f32; 4]) {
        if color[3] <= 0.0 {
            return;
        }
        let pts = crate::draw::screen_points(pts, |p| self.camera.world_to_screen(p), 0.75);
        let r = (width * 0.5 * self.camera.zoom) as f32;
        let i = segs.len() as u32;
        let seg = |a: DVec2, b: DVec2| Seg { ends: [a.x as f32, a.y as f32, b.x as f32, b.y as f32], color, width: [r, 0.0, 0.0, 0.0] };
        match pts.len() {
            0 => return,
            1 => segs.push(seg(pts[0], pts[0])),
            _ => segs.extend(pts.windows(2).map(|w| seg(w[0], w[1]))),
        }
        let end = segs.len() as u32;
        match batches.last_mut() {
            Some((BatchKey::Segs, r)) => r.end = end,
            _ => batches.push((BatchKey::Segs, i..end)),
        }
    }

    // -----------------------------------------------------------------------
    // Notes
    // -----------------------------------------------------------------------

    /// Ask for a sharper (or updated) rendering of each visible note when needed: while the view
    /// moves a picture that's big enough, when it rests one with exactly the pixels on screen
    /// (as sharp as the editor, so nothing changes when you finish typing).
    fn update_notes(&mut self, visible: &[Item]) {
        let view = (self.camera.center, self.camera.zoom);
        if self.note_view.0 != view {
            self.note_view = (view, Instant::now());
        }
        let still = self.notes_still();
        for it in visible {
            let Some(note) = &it.note else { continue };
            let key = note.key();
            let max = notes::max_scale(note);
            let exact = self.note_scale(it, note);
            let good = |k: u64, s: f32| {
                k == key && if still && exact <= max && exact > 0.1 { notes::same_scale(s, exact) } else { s * 1.05 >= exact.min(max) }
            };
            let up_to_date = self.note_tex.get(&it.id).is_some_and(|t| good(t.key, t.scale));
            let pending = self.note_pending.get(&it.id).is_some_and(|&(k, s)| good(k, s));
            if !up_to_date && !pending {
                let scale = if still && exact <= max && exact > 0.1 { exact } else { notes::bucket_for(exact as f64, max) };
                self.note_pending.insert(it.id, (key, scale));
                self.note_raster.submit(RasterJob { item: it.id, key, scale, note: (**note).clone() });
            }
        }
        if !self.note_pending.is_empty() || (!still && visible.iter().any(|it| it.is_note())) {
            self.anim_why |= why::MOTION;
        }
    }

    /// The view hasn't moved for a moment.
    fn notes_still(&self) -> bool {
        self.note_view.0 == (self.camera.center, self.camera.zoom) && self.note_view.1.elapsed() > NOTES_REST
    }

    /// Pixels on screen per unit of a note's own size.
    fn note_scale(&self, it: &Item, note: &Note) -> f32 {
        (self.camera.zoom * it.size.x / note.natural_size().x.max(1e-9)) as f32
    }

    fn pump_notes(&mut self) {
        while let Some(r) = self.note_raster.try_recv() {
            // Ignore results superseded by a newer request.
            if self.note_pending.get(&r.item) == Some(&(r.key, r.scale)) {
                self.note_pending.remove(&r.item);
            }
            let current = self.board.get(r.item).and_then(|it| it.note.as_ref().map(|n| n.key()));
            if current != Some(r.key) {
                continue;
            }
            self.show_note(r.item, r.key, r.scale, &r.mips);
        }
    }

    fn show_note(&mut self, id: ItemId, key: u64, scale: f32, mips: &[media::MipLevel]) {
        let levels: Vec<(u32, u32, &[u8])> = mips.iter().map(|l| (l.width, l.height, l.data.as_slice())).collect();
        let texture = self.renderer.create_texture(&self.gpu.device, &self.gpu.queue, &levels);
        // (The picture is a whole number of pixels, the note a little less.)
        let nat = self.board.get(id).and_then(|it| it.note.as_ref()).map_or(DVec2::ONE, |n| n.natural_size()) * scale as f64;
        let part = mips.first().map_or([1.0; 2], |m| [(nat.x / m.width as f64).min(1.0) as f32, (nat.y / m.height as f64).min(1.0) as f32]);
        self.note_tex.insert(id, NoteTexture { key, scale, part, texture });
    }

    /// Start typing a new note with its top-left at a world point.
    pub fn start_new_note(&mut self, world: DVec2) {
        self.commit_edit();
        self.selection.clear();
        let scale = 1.0 / self.camera.zoom; // readable size at the current zoom
        let pad = (notes::DEFAULT_SIZE * notes::PAD_EM) as f64 * scale;
        // (On whole pixels, like the text in the editor.)
        let corner = self.camera.world_to_screen(world - DVec2::new(pad, pad + notes::DEFAULT_SIZE as f64 * scale * 0.6));
        self.editing = Some(NoteEdit {
            item: None,
            pos: self.camera.screen_to_world(corner.round()),
            scale,
            text: String::new(),
            size: notes::DEFAULT_SIZE,
            color: notes::DEFAULT_COLOR,
            focus_frames: 3,
        });
        self.window.request_redraw();
    }

    pub fn start_edit(&mut self, id: ItemId) {
        self.commit_edit();
        let Some(it) = self.board.get(id) else { return };
        let Some(note) = it.note.clone() else { return };
        let scale = it.size.x / note.natural_size().x.max(1e-9);
        self.editing = Some(NoteEdit {
            item: Some(id),
            pos: it.pos,
            scale,
            text: note.text.clone(),
            size: note.size,
            color: note.color,
            focus_frames: 3,
        });
        self.selection.clear();
        self.selection.insert(id);
        self.window.request_redraw();
    }

    /// How big everything around the board is drawn (1 = normal): the preferences' size, as far as
    /// the preferences window still fits, to change it back.
    fn hud_zoom(&self) -> f32 {
        let screen = self.camera.viewport / self.window.scale_factor();
        let (min, max) = crate::prefs::HUD_SIZES.into_inner();
        let fits = (screen.x / 560.0).min(screen.y / 470.0) as f32;
        (self.prefs.hud.clamp(min, max) as f32 / 100.0).min(fits).max(min as f32 / 100.0)
    }

    /// Back to the normal mouse.
    pub fn select_tool(&mut self) {
        self.set_frame_tool(false);
        self.set_pen(None);
        self.set_comment_tool(false);
        self.tool.note = false;
    }

    /// The toolbar's "Text note": the next click starts one there (the T key needs no click).
    pub fn set_note_tool(&mut self) {
        self.select_tool();
        self.commit_edit();
        self.selection.clear();
        self.tool.note = true;
    }

    /// The colour the circles show: of the note being typed, or the selected ones (if it's
    /// only notes). None: no circles.
    pub fn note_color(&self) -> Option<[u8; 4]> {
        if let Some(ed) = &self.editing {
            return Some(ed.color);
        }
        if self.selection.is_empty() || !matches!(self.tool.drag, crate::tools::Drag::None) {
            return None;
        }
        let mut color = None;
        for it in self.board.items().iter().filter(|it| self.selection.contains(&it.id)) {
            color = Some(it.note.as_ref()?.color);
        }
        color
    }

    pub fn set_note_color(&mut self, color: [u8; 4]) {
        if let Some(ed) = &mut self.editing {
            ed.color = color; // (saved when the typing is done)
            return;
        }
        let change: Vec<ItemId> = self
            .board
            .items()
            .iter()
            .filter(|it| self.selection.contains(&it.id) && it.note.as_ref().is_some_and(|n| n.color != color))
            .map(|it| it.id)
            .collect();
        if change.is_empty() {
            return;
        }
        self.board.checkpoint();
        for id in change {
            if let Some(note) = self.board.get_mut(id).and_then(|it| it.note.as_mut()) {
                Arc::make_mut(note).color = color;
            }
        }
    }

    /// Finish typing: add/update the note (one undo step), or remove it if emptied.
    pub fn commit_edit(&mut self) {
        let Some(ed) = self.editing.take() else { return };
        let text = ed.text.trim_end().to_string();
        let existing = ed.item.filter(|id| self.board.contains_id(*id));
        if text.trim().is_empty() {
            if let Some(id) = existing {
                self.board.checkpoint();
                self.board.remove(&HashSet::from([id]));
                self.selection.remove(&id);
            }
            return;
        }
        let note = Note { text, size: ed.size, color: ed.color };
        let size = note.natural_size() * ed.scale;
        // The finished note is there in the same frame (the old picture of it would be stretched).
        let scale = ((self.camera.zoom * ed.scale) as f32).min(notes::max_scale(&note));
        let area = size.x * size.y * (scale as f64 / ed.scale).powi(2);
        let picture = (area < 4e6).then(|| (note.key(), scale, notes::rasterize(&note, scale)));
        let id = match existing {
            Some(id) => {
                let unchanged = self.board.get(id).and_then(|it| it.note.as_deref()).is_some_and(|n| *n == note);
                if !unchanged {
                    self.board.checkpoint();
                    if let Some(it) = self.board.get_mut(id) {
                        it.note = Some(Arc::new(note));
                        it.size = size;
                    }
                }
                id
            }
            None => {
                self.board.checkpoint();
                let id = self.board.push_item(Item {
                    id: 0,
                    media: NOTE_MEDIA,
                    pos: ed.pos,
                    size,
                    color: [1.0; 3],
                    note: Some(Arc::new(note)),
                    crop: None,
                    stroke: None,
                    comment: None,
                    links: None,
                });
                self.selection.clear();
                self.selection.insert(id);
                id
            }
        };
        if let Some((key, scale, mips)) = picture {
            self.show_note(id, key, scale, &mips);
        }
        self.window.request_redraw();
    }

    /// Add a finished note (e.g. pasted text) centered at the cursor.
    pub fn add_note(&mut self, text: String) {
        let note = Note::new(text);
        let scale = 1.0 / self.camera.zoom;
        let size = note.natural_size() * scale;
        let center = self.drop_anchor(None);
        self.board.checkpoint();
        let id = self.board.push_item(Item {
            id: 0,
            media: NOTE_MEDIA,
            pos: center - size * 0.5,
            size,
            color: [1.0; 3],
            note: Some(Arc::new(note)),
            crop: None,
            stroke: None,
            comment: None,
            links: None,
        });
        self.selection.clear();
        self.selection.insert(id);
    }

    // -----------------------------------------------------------------------
    // Video playback controls
    // -----------------------------------------------------------------------

    /// The selected clip, if exactly one video item is selected.
    pub fn selected_video(&self) -> Option<(ItemId, MediaId)> {
        if self.selection.len() != 1 {
            return None;
        }
        let id = *self.selection.iter().next()?;
        let it = self.board.items().iter().find(|i| i.id == id)?;
        self.media.get(it.media)?.video.as_ref()?.info?;
        Some((id, it.media))
    }

    fn video_mut(&mut self, mid: MediaId) -> Option<&mut video::VideoState> {
        self.media.map.get_mut(&mid)?.video.as_mut()
    }

    pub fn set_all_paused(&mut self, paused: bool) {
        let now = Instant::now();
        let mut n = 0;
        let owner = self.media.owner;
        for (_, m) in self.media.videos_mut() {
            if m.owner != owner {
                continue; // other tabs' clips
            }
            if let Some(v) = m.video.as_mut() {
                v.set_paused(paused, now);
                n += 1;
            }
        }
        if n > 0 {
            self.board.touch();
            self.set_status(format!("{} all {n} videos", if paused { "Paused" } else { "Playing" }));
        }
    }

    pub fn any_video_playing(&self) -> bool {
        let owner = self.media.owner;
        self.media.map.values().filter(|m| m.owner == owner).filter_map(|m| m.video.as_ref()).any(|v| !v.paused)
    }

    pub fn video_toggle(&mut self, mid: MediaId) {
        let now = Instant::now();
        if let Some(v) = self.video_mut(mid) {
            let p = !v.paused;
            v.set_paused(p, now);
            self.board.touch();
        }
    }

    /// Jump to a time. `pause` (timeline) holds the frame; otherwise (Shift+arrows) a
    /// playing clip keeps playing from the new time.
    pub fn video_seek(&mut self, mid: MediaId, t: f64, pause: bool) {
        let now = Instant::now();
        if let Some(v) = self.video_mut(mid) {
            if v.paused || pause {
                v.seek_to(t, now);
            } else {
                let last = (v.frame_count() - 1) as f64 / v.fps();
                v.epoch = now - Duration::from_secs_f64(t.clamp(0.0, last.max(0.0)) / v.speed);
                v.restart();
            }
        }
    }

    /// Open the crop editor for a clip.
    pub fn open_crop(&mut self, item: ItemId, mid: MediaId) {
        let ffmpeg::Status::Ready(ff) = ffmpeg::status() else {
            self.set_status("ffmpeg isn't ready yet");
            return;
        };
        let now = Instant::now();
        let owner = self.media.owner;
        let Some(m) = self.media.get(mid) else { return };
        let Some(v) = m.video.as_ref() else { return };
        let (Some(info), Some(src)) = (v.info, v.play_path.clone()) else {
            self.set_status("This clip is still loading");
            return;
        };
        let thumb_src = v.proxies.as_ref().map_or(src.clone(), |p| p[1].clone());
        let t = v.media_time(now);
        let name = m.name.clone();
        self.crop = Some(crate::crop::CropEditor::new(&ff, item, owner, name, src, thumb_src, info, t));
        self.window.request_redraw();
    }

    /// "Commit" in the crop editor: cut the range in the background, close the popup.
    pub fn commit_crop(&mut self) {
        let Some(ed) = self.crop.take() else { return };
        let ffmpeg::Status::Ready(ff) = ffmpeg::status() else { return };
        self.cut_jobs.push(crate::crop::CutJob::start(&ff, &ed));
        self.set_status(format!("Cropping {}…", ed.name));
    }

    fn update_crop(&mut self) {
        // Test hook: ELMNTL_OPEN_CROP=1 opens the editor on the first ready clip (lets the
        // popup be checked with a window capture, no clicking needed).
        if !self.crop_hook_done && std::env::var_os("ELMNTL_OPEN_CROP").is_some() {
            let ready = self.board.items().iter().find_map(|it| {
                let v = self.media.get(it.media)?.video.as_ref()?;
                (v.info.is_some() && v.play_path.is_some()).then_some((it.id, it.media))
            });
            if let Some((item, mid)) = ready {
                self.crop_hook_done = true;
                self.open_crop(item, mid);
            }
        }
        let Some(ed) = self.crop.as_mut() else { return };
        let ffmpeg::Status::Ready(ff) = ffmpeg::status() else { return };
        if ed.update(&ff, Instant::now()) {
            self.anim_why |= why::WORK;
        }
    }

    fn pump_copy(&mut self) {
        let Some(rx) = &self.copy_rx else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.copy_rx = None;
        self.set_status(r.unwrap_or_else(|e| e));
    }

    fn pump_cuts(&mut self) {
        let mut done = Vec::new();
        self.cut_jobs.retain_mut(|j| match j.poll() {
            Some(ev) => {
                done.push(ev);
                false
            }
            None => true,
        });
        for ev in done {
            match ev {
                crate::crop::CutEvent::Done { owner, item, path } => {
                    if owner == self.media.owner {
                        self.add_clip_beside(item, path);
                    } else if self.with_parked(owner, |app| app.add_clip_beside(item, path.clone())).is_none() {
                        self.add_clip_beside(item, path); // that tab was closed
                    }
                    self.set_status("Cropped clip added");
                }
                crate::crop::CutEvent::Failed(e) => self.set_status(format!("Crop failed: {e}")),
            }
        }
    }

    /// Put a new clip right of `item` (same height), in free space, fading in.
    fn add_clip_beside(&mut self, item: ItemId, path: PathBuf) {
        let zoom = self.camera.zoom;
        let gap = 24.0 / zoom;
        let (pos, size) = match self.board.get(item) {
            Some(it) => (it.pos + DVec2::new(it.size.x + gap, 0.0), it.size),
            None => (self.camera.center - DVec2::splat(150.0 / zoom), DVec2::splat(300.0 / zoom)),
        };
        let pos = pos + free_spot(&mut self.board, pos, pos + size, gap);
        self.board.checkpoint();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = media::extension_of(&path);
        let mid = self.media.create(name, MediaKind::Video, Origin::File(path.clone()), ext);
        let id = self.board.new_item(mid, pos, size);
        self.video_jobs.prepare(mid, VideoSource::File(path));
        self.selection.clear();
        self.fade_queue.push((id, Instant::now()));
        self.window.request_redraw();
    }

    /// Playback speed of one clip (1 = normal).
    pub fn video_speed(&mut self, mid: MediaId, speed: f64) {
        let now = Instant::now();
        if let Some(v) = self.video_mut(mid) {
            v.set_speed(speed, now);
            self.board.touch();
        }
    }

    pub fn video_step(&mut self, mid: MediaId, frames: i64) {
        let now = Instant::now();
        if let Some(v) = self.video_mut(mid) {
            v.step_frames(frames, now);
        }
    }

    pub fn video_jump(&mut self, mid: MediaId, seconds: f64) {
        let now = Instant::now();
        let target = self.video_mut(mid).map(|v| v.media_time(now) + seconds);
        if let Some(t) = target {
            let paused = self.video_mut(mid).is_some_and(|v| v.paused);
            self.video_seek(mid, t, paused);
        }
    }

    /// Grabbing the timeline pauses right away; the clip stays paused after release.
    pub fn scrub_start(&mut self, mid: MediaId) {
        let now = Instant::now();
        if let Some(v) = self.video_mut(mid)
            && !v.paused
        {
            v.set_paused(true, now);
            self.board.touch();
        }
    }

    // -----------------------------------------------------------------------
    // Background results
    // -----------------------------------------------------------------------

    fn pump_loader(&mut self) {
        let mut budget = UPLOAD_BUDGET_PER_FRAME;
        let mut failures = Vec::new();
        let mut resized = Vec::new();
        while budget > 0 {
            let Some(res) = self.loader.try_recv() else { break };
            let Some(m) = self.media.map.get_mut(&res.id) else { continue };
            if let Some(h) = res.hash {
                m.hash = Some(h);
            }
            if let Some(png) = res.encoded_png {
                m.origin = Origin::Memory(Arc::new(png));
            }
            match res.result {
                Ok(decoded) => {
                    budget = budget.saturating_sub(decoded.byte_size());
                    let (w, h) = match decoded {
                        Decoded::Still { mips } => {
                            let levels: Vec<(u32, u32, &[u8])> =
                                mips.iter().map(|l| (l.width, l.height, l.data.as_slice())).collect();
                            m.texture = Some(self.renderer.create_texture(&self.gpu.device, &self.gpu.queue, &levels));
                            (mips[0].width, mips[0].height)
                        }
                        Decoded::Animated { width, height, frames, delays_ms } => {
                            m.texture = Some(self.renderer.create_texture(
                                &self.gpu.device,
                                &self.gpu.queue,
                                &[(width, height, &frames[0])],
                            ));
                            m.animation = Some(Animation::new(frames, delays_ms));
                            (width, height)
                        }
                    };
                    m.state = MediaState::Ready;
                    resized.push((res.id, w, h));
                }
                Err(e) => {
                    log::warn!("failed to load {}: {e}", m.name);
                    failures.push(m.name.clone());
                    m.state = MediaState::Failed(e);
                }
            }
        }
        for (id, w, h) in resized {
            self.fix_aspect(id, w, h);
        }
        if !failures.is_empty() {
            self.set_status(format!("Couldn't load: {}", failures.join(", ")));
        }
    }

    /// If the real aspect differs from the guess at import time (e.g. a portrait video
    /// placed as 16:9), shrink the item to fit inside the box it was given, so it never
    /// grows over its neighbours.
    fn fix_aspect(&mut self, id: MediaId, w: u32, h: u32) {
        let aspect = h as f64 / w.max(1) as f64;
        // Media ids are unique across tabs, so this only touches the board that owns it
        // (it may be a tab that isn't showing).
        for doc in self.tabs.iter_mut().flatten() {
            doc.board.for_media_mut(id, |it| fit_aspect(it, aspect));
        }
        self.board.for_media_mut(id, |it| fit_aspect(it, aspect));
        self.repack_grids();
    }

    /// Downloaded grids are laid out before videos know their shape (16:9 is assumed).
    /// When a real shape arrives, lay the grid out again so the cells hug the media,
    /// unless its items were moved meanwhile.
    fn repack_grids(&mut self) {
        let now = Instant::now();
        let owner = self.media.owner;
        let mut grids = std::mem::take(&mut self.grids);
        grids.retain_mut(|g| {
            if now > g.until {
                return false;
            }
            if g.owner != owner {
                return true;
            }
            let mut sizes = Vec::with_capacity(g.ids.len());
            for (id, c) in g.ids.iter().zip(&g.centres) {
                match self.board.get(*id) {
                    // fit_aspect keeps the centre; anything else means the user moved it.
                    Some(it) if (it.pos + it.size * 0.5 - *c).length() < g.cell_h * 0.01 => sizes.push(it.size),
                    _ => return false,
                }
            }
            let rects = layout_grid_at(&sizes, g.origin, g.cell_h, g.gap);
            for ((id, c), (pos, size)) in g.ids.iter().zip(g.centres.iter_mut()).zip(rects) {
                if let Some(it) = self.board.get_mut(*id) {
                    it.pos = pos;
                    it.size = size;
                }
                *c = pos + size * 0.5;
            }
            true
        });
        self.grids = grids;
    }
}

/// A grid of downloaded media that's re-laid out when videos learn their real shape.
struct GridBatch {
    /// Tab (doc id) whose board it's on.
    owner: u64,
    ids: Vec<ItemId>,
    origin: DVec2,
    cell_h: f64,
    gap: f64,
    /// Where each item's centre should be (to notice items the user moved).
    centres: Vec<DVec2>,
    /// Stop watching after this.
    until: Instant,
}

/// Shrink an item to `aspect` (h / w) inside the box it has, keeping its centre.
fn fit_aspect(it: &mut Item, aspect: f64) {
    // (Of a cropped photo: the shape of the part that shows.)
    let aspect = aspect * it.crop.map_or(1.0, |[u0, v0, u1, v1]| (v1 - v0) / (u1 - u0));
    let current = it.size.y / it.size.x.max(1e-9);
    if (current - aspect).abs() > aspect * 0.01 {
        let c = it.pos + it.size * 0.5;
        let fitted = if aspect > current {
            DVec2::new(it.size.y / aspect, it.size.y) // taller than the box: keep height
        } else {
            DVec2::new(it.size.x, it.size.x * aspect) // wider: keep width
        };
        it.size = fitted;
        it.pos = c - fitted * 0.5;
    }
}

impl App {
    fn pump_video_jobs(&mut self) {
        let mut failures = Vec::new();
        let mut test_clips = None;
        while let Some(res) = self.video_jobs.try_recv() {
            match res {
                JobResult::Prepared { id, play_path, info, poster: (w, h, rgba) } => {
                    let Some(m) = self.media.map.get_mut(&id) else { continue };
                    m.texture = Some(self.renderer.create_texture(&self.gpu.device, &self.gpu.queue, &[(w, h, &rgba)]));
                    m.state = MediaState::Ready;
                    let hash = m.hash;
                    if let Some(v) = m.video.as_mut() {
                        (v.info, v.still_h) = (Some(info), h);
                        v.play_path = Some(play_path.clone());
                        if !v.proxies_requested {
                            v.proxies_requested = true;
                            self.video_jobs.request_proxies(id, play_path, hash);
                        }
                    }
                    self.fix_aspect(id, info.width, info.height);
                    self.swap_refreshed(id, true);
                }
                JobResult::Proxies { id, hash, paths } => {
                    if let Some(m) = self.media.map.get_mut(&id) {
                        m.hash = Some(hash);
                        if let Some(v) = m.video.as_mut() {
                            v.proxies = paths;
                        }
                    }
                }
                JobResult::Failed { id, error } => {
                    self.swap_refreshed(id, false);
                    if let Some(m) = self.media.map.get_mut(&id) {
                        log::warn!("video {}: {error}", m.name);
                        failures.push(format!("{} ({error})", m.name));
                        m.state = MediaState::Failed(error);
                    }
                }
                JobResult::TestClips { paths } => test_clips = Some(paths),
            }
        }
        if !failures.is_empty() {
            self.set_status(format!("Couldn't load: {}", failures.join(", ")));
        }
        if let Some(paths) = test_clips {
            if paths.is_empty() {
                self.set_status("Couldn't generate test clips (is ffmpeg available?)");
            } else {
                let n = paths.len();
                let center = self.camera.center;
                self.import_files(paths, Some(center));
                self.set_status(format!("Stress test: {n} clips added"));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Importing
    // -----------------------------------------------------------------------

    fn handle_dropped(&mut self, paths: Vec<PathBuf>) {
        let (boards, media): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| media::extension_of(p) == project::EXTENSION);
        for board in boards {
            self.open_board(board); // each in its own tab
        }
        if !media.is_empty() {
            self.add_files(media, None);
        }
    }

    fn drop_anchor(&self, anchor: Option<DVec2>) -> DVec2 {
        anchor.unwrap_or_else(|| {
            if self.cursor_in_window { self.camera.screen_to_world(self.cursor) } else { self.camera.center }
        })
    }

    /// Import files (or folders, one level deep). A single file lands centered on the
    /// cursor; several land as a tidy row layout.
    /// Returns the new items, in order.
    pub fn import_files(&mut self, paths: Vec<PathBuf>, anchor: Option<DVec2>) -> Vec<ItemId> {
        self.import_files_opts(paths, anchor, false, None)
    }

    /// `import_files`, but placed in the nearest free space around `anchor` so nothing
    /// already on the board gets covered (downloads use this).
    pub fn import_files_beside(&mut self, paths: Vec<PathBuf>, anchor: Option<DVec2>) -> Vec<ItemId> {
        self.import_files_opts(paths, anchor, true, None)
    }

    /// A download whose places were planned while it ran (see `arrivals`): each file goes in its
    /// place if as many came as were announced, otherwise as usual around `anchor`.
    fn import_files_into(&mut self, paths: Vec<PathBuf>, anchor: Option<DVec2>, plan: Option<arrivals::Plan>) -> Vec<ItemId> {
        self.import_files_opts(paths, anchor, true, plan)
    }

    fn import_files_opts(&mut self, paths: Vec<PathBuf>, anchor: Option<DVec2>, beside: bool, plan: Option<arrivals::Plan>) -> Vec<ItemId> {
        let candidates = files_in(paths);
        let mut skipped = 0usize;
        // (path, size guess, kind). Videos are probed in the background; assume 16:9 until then.
        let mut entries: Vec<(PathBuf, DVec2, MediaKind)> = Vec::new();
        // (At real size a video needs its real size now, not later: read it from the file, for the
        // first dozen; ffmpeg not there yet or more of them: 16:9 as usual, fixed when measured.)
        let ff = match ffmpeg::status() {
            ffmpeg::Status::Ready(p) if !self.prefs.fit_new => Some(p),
            _ => None,
        };
        let mut probed = 0;
        let mut pdfs = Vec::new();
        for p in candidates {
            if media::is_supported_image(&p) {
                match media::probe_dimensions(&p) {
                    Some((w, h)) => entries.push((p, DVec2::new(w as f64, h as f64), MediaKind::Image)),
                    None => skipped += 1,
                }
            } else if media::is_video(&p) {
                let mut size = DVec2::new(1920.0, 1080.0);
                if let Some(ff) = ff.as_ref().filter(|_| probed < 12) {
                    probed += 1;
                    if let Ok(i) = ffmpeg::probe(ff, &p) {
                        size = DVec2::new(i.width as f64, i.height as f64);
                    }
                }
                entries.push((p, size, MediaKind::Video));
            } else if crate::pdf::is_pdf(&p) {
                pdfs.push(p);
            } else {
                skipped += 1;
            }
        }
        if skipped > 0 {
            self.set_status(format!("{skipped} unsupported file(s) skipped"));
        }
        // A PDF: its pages, read in the background (`pump_pdfs` lays them out). Several: one
        // under the other.
        let at = self.drop_anchor(anchor);
        for (i, p) in pdfs.into_iter().enumerate() {
            self.start_pdf(p, at + DVec2::new(0.0, i as f64 * 400.0 / self.camera.zoom));
        }
        if entries.is_empty() {
            return Vec::new();
        }

        let anchor = self.drop_anchor(anchor);
        let zoom = self.camera.zoom;
        let mut grid: Option<(DVec2, f64, f64)> = None; // top-left, cell height, gap
        let plan = plan.filter(|p| p.slots.len() == entries.len());
        let rects = if let Some(plan) = plan {
            // Pictures fitted in their places (the post's shapes: the same but for rounding);
            // videos take theirs until they're measured.
            grid = plan.grid;
            entries
                .iter()
                .zip(plan.slots)
                .map(|((_, s, kind), (pos, size))| {
                    if *kind == MediaKind::Video || s.x <= 0.0 || s.y <= 0.0 {
                        return (pos, size);
                    }
                    let fit = *s * (size.x / s.x).min(size.y / s.y);
                    (pos + (size - fit) * 0.5, fit)
                })
                .collect()
        } else if entries.len() == 1 {
            let size = self.new_size(entries[0].1, zoom);
            vec![(anchor - size * 0.5, size)]
        } else if !self.prefs.fit_new {
            // At 100 %: each at its real size, in rows.
            let aspect = self.camera.viewport.x / self.camera.viewport.y;
            layout_natural(&entries.iter().map(|(_, s, _)| *s).collect::<Vec<_>>(), anchor, 24.0, aspect)
        } else if beside {
            // Downloads: a regular grid of equal cells.
            let sizes: Vec<DVec2> = entries.iter().map(|(_, s, _)| *s).collect();
            let (cell_h, gap) = (240.0 / zoom, 12.0 / zoom);
            let origin = anchor - grid_block(&sizes, cell_h, gap) * 0.5;
            grid = Some((origin, cell_h, gap));
            layout_grid_at(&sizes, origin, cell_h, gap)
        } else {
            let aspect = self.camera.viewport.x / self.camera.viewport.y;
            layout_rows(&entries.iter().map(|(_, s, _)| *s).collect::<Vec<_>>(), anchor, 240.0 / zoom, 12.0 / zoom, aspect)
        };
        let mut rects = rects;
        if beside
            && let Some((min, max)) = rects.iter().map(|(p, s)| (*p, *p + *s)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
        {
            let shift = free_spot(&mut self.board, min, max, 24.0 / zoom);
            for (p, _) in &mut rects {
                *p += shift;
            }
            if let Some(g) = grid.as_mut() {
                g.0 += shift;
            }
        }

        // If the new batch doesn't fit on screen, zoom out (never in) to show all of it.
        if let Some((min, max)) = rects.iter().map(|(p, s)| (*p, *p + *s)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) {
            let (vmin, vmax) = self.camera.visible_world();
            if min.x < vmin.x || min.y < vmin.y || max.x > vmax.x || max.y > vmax.y {
                let (min, max) = (min.min(vmin), max.max(vmax));
                let zoom = self.camera.zoom;
                self.camera.fit(min, max, 0.04);
                self.camera.zoom = self.camera.zoom.min(zoom);
            }
        }

        self.board.checkpoint();
        self.selection.clear();
        let max_side = self.gpu.max_texture_side;
        let mut new_ids = Vec::new();
        let centres: Vec<DVec2> = rects.iter().map(|(p, s)| *p + *s * 0.5).collect();
        for ((path, _, kind), (pos, size)) in entries.into_iter().zip(rects) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let ext = media::extension_of(&path);
            let mid = self.media.create(name, kind, Origin::File(path.clone()), ext);
            let id = self.board.new_item(mid, pos, size);
            self.selection.insert(id);
            new_ids.push(id);
            match kind {
                MediaKind::Image => self.loader.submit(mid, Source::File(path), max_side),
                MediaKind::Video => self.video_jobs.prepare(mid, VideoSource::File(path)),
            }
        }
        self.window.request_redraw();
        if let Some((origin, cell_h, gap)) = grid {
            self.grids.push(GridBatch {
                owner: self.media.owner,
                ids: new_ids.clone(),
                origin,
                cell_h,
                gap,
                centres,
                until: Instant::now() + Duration::from_secs(60),
            });
        }
        new_ids
    }

    /// The size a new picture or video of `real` pixels comes in at: fitted to the view (at most
    /// 60 % of the window at this zoom, never bigger than real), or with "New pictures fit the
    /// view" off, its real size (100 %).
    pub(crate) fn new_size(&self, real: DVec2, zoom: f64) -> DVec2 {
        if !self.prefs.fit_new {
            return real;
        }
        let max_side = self.camera.viewport.min_element() * 0.6 / zoom;
        real * (max_side / real.max_element().max(1e-9)).min(1.0)
    }

    /// Read a PDF's pages in the background (the helper process, `pdf::split`).
    fn start_pdf(&mut self, path: PathBuf, at: DVec2) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = crate::grab::grabs_dir().join(format!("pdf-{:016x}", crate::online::random_u64()));
        let (tx, rx) = crossbeam_channel::bounded(1);
        let window = self.window.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::pdf::split(&path, &dir));
            window.request_redraw();
        });
        self.set_status(format!("Reading {name}…"));
        self.pdf_jobs.push(PdfJob { rx, owner: self.media.owner, at, name });
    }

    /// A PDF is read: its slides on the board it was dropped on, in rows, with their links.
    fn pump_pdfs(&mut self) {
        let mut done = Vec::new();
        self.pdf_jobs.retain(|j| match j.rx.try_recv() {
            Ok(r) => {
                done.push((j.owner, j.at, j.name.clone(), r));
                false
            }
            Err(crossbeam_channel::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for (owner, at, name, r) in done {
            let split = match r {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("pdf {name}: {e}");
                    self.set_status(format!("Couldn't read {name}: {e}"));
                    continue;
                }
            };
            if self.timed_out().is_some() {
                self.set_status("You're in timeout: nothing can be added");
                continue;
            }
            let n = split.pages.len();
            let placed = self.in_tab(owner, |app| {
                let ids = app.import_files_opts(split.pages, Some(at), false, None);
                for (id, links) in ids.into_iter().zip(split.links) {
                    if let Some(it) = app.board.get_mut(id) {
                        it.links = crate::pdf::checked_opt(Some(links));
                    }
                }
            });
            if placed.is_some() {
                log::info!("pdf {name}: {n} page(s)");
                self.set_status(format!("{n} slide{} from {name}", if n == 1 { "" } else { "s" }));
            }
        }
    }

    pub fn import_rgba(&mut self, width: u32, height: u32, data: Vec<u8>, name: &str) {
        let anchor = self.drop_anchor(None);
        let size = self.new_size(DVec2::new(width as f64, height as f64), self.camera.zoom);
        self.board.checkpoint();
        let mid = self.media.create(name.to_string(), MediaKind::Image, Origin::Pending, "png".into());
        let id = self.board.new_item(mid, anchor - size * 0.5, size);
        self.selection.clear();
        self.selection.insert(id);
        self.loader.submit(mid, Source::Rgba { width, height, data }, self.gpu.max_texture_side);
        self.window.request_redraw();
    }

    /// Paste an image, copied files, or file paths from the clipboard.
    /// Ctrl+C: put the selected image on the clipboard in its original size and quality
    /// (transparency kept: Windows gets PNG + DIBv5). A selected note copies its text.
    /// With several selected, the one on top is copied.
    pub fn copy_selection(&mut self) {
        self.copy_items(false);
    }

    /// Pen lines, frames and several things at once (`all`: anything, Ctrl+Shift+C): kept here,
    /// to paste on any board with Ctrl+V. Otherwise a picture or a note's text for other apps.
    pub fn copy_items(&mut self, all: bool) {
        let ids = crate::frames::with_contents(self.board.items(), &self.selection);
        let items: Vec<Item> = self.board.items().iter().filter(|it| ids.contains(&it.id) && !it.is_comment()).cloned().collect();
        let one_picture = items.len() == 1 && items[0].stroke.is_none() && !items[0].is_frame();
        if !items.is_empty() && (all || !one_picture) {
            let tag = format!("ELMNTL Board items {:016x}", crate::online::random_u64());
            let ok = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(tag.clone())).is_ok();
            let n = items.len();
            self.clip = Some((tag, items));
            self.set_status(if !ok { "Couldn't reach the clipboard".to_string() } else if n == 1 { "Copied".to_string() } else { format!("Copied {n} things") });
            return;
        }
        let top = self.board.items().iter().rev().find(|it| self.selection.contains(&it.id)).cloned();
        let Some(it) = top else { return };
        if let Some(note) = &it.note {
            let ok = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(note.text.clone())).is_ok();
            self.set_status(if ok { "Copied the note's text" } else { "Couldn't reach the clipboard" });
            return;
        }
        let Some(m) = self.media.get(it.media) else { return };
        if m.kind != MediaKind::Image {
            return self.copy_video_frame(it.media, it.crop);
        }
        let name = m.name.clone();
        let status = format!("Copying {name}…");
        let origin = m.origin.clone();
        let crop = it.crop;
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = std::thread::Builder::new().name("copy".into()).spawn(move || {
            let r = (|| -> Result<(u32, u32), String> {
                let bytes = match origin {
                    Origin::File(p) => std::fs::read(&p).map_err(|e| e.to_string())?,
                    Origin::Memory(b) => b.to_vec(),
                    Origin::Elmb { path, offset, len } => media::read_range(&path, offset, len)?,
                    Origin::Pending => return Err("it's still loading".into()),
                };
                let mut img = media::decode_full(&bytes)?;
                if let Some([u0, v0, u1, v1]) = crop {
                    let (w, h) = (img.width() as f64, img.height() as f64);
                    let (x, y) = ((u0 * w).round() as u32, (v0 * h).round() as u32);
                    let (x1, y1) = ((u1 * w).round() as u32, (v1 * h).round() as u32);
                    img = image::imageops::crop_imm(&img, x, y, (x1 - x).max(1), (y1 - y).max(1)).to_image();
                }
                let (w, h) = img.dimensions();
                let data = arboard::ImageData { width: w as usize, height: h as usize, bytes: img.into_raw().into() };
                arboard::Clipboard::new().and_then(|mut cb| cb.set_image(data)).map_err(|e| e.to_string())?;
                Ok((w, h))
            })();
            let _ = tx.send(r.map(|(w, h)| format!("Copied {name} ({w}×{h})")).map_err(|e| format!("Couldn't copy {name}: {e}")));
        });
        self.copy_rx = Some(rx);
        self.set_status(status);
    }

    /// Ctrl+C on a clip: the frame shown right now, in the clip's own size (cropped like it is
    /// on the board), as a picture on the clipboard. (Test copies: `copied frame.png` in their
    /// Downloads instead, so the clipboard stays alone.)
    fn copy_video_frame(&mut self, mid: MediaId, crop: Option<[f64; 4]>) {
        let Some(m) = self.media.get(mid) else { return };
        let Some(v) = m.video.as_ref() else { return };
        let (Some(path), Some(info)) = (v.play_path.clone(), v.info) else {
            return self.set_status("This clip is still loading");
        };
        let at = v.media_time(Instant::now());
        let name = m.name.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let _ = std::thread::Builder::new().name("copy".into()).spawn(move || {
            let r = (|| -> Result<(u32, u32), String> {
                let ff = ffmpeg::wait_ready()?;
                let (w, h) = (info.width.max(1), info.height.max(1));
                let rgba = ffmpeg::extract_frame_exact(&ff, &path, at, w, h).or_else(|_| ffmpeg::extract_frame(&ff, &path, at, w, h))?;
                let mut img = image::RgbaImage::from_raw(w, h, rgba).ok_or("bad frame")?;
                if let Some([u0, v0, u1, v1]) = crop {
                    let (fw, fh) = (w as f64, h as f64);
                    let (x, y) = ((u0 * fw).round() as u32, (v0 * fh).round() as u32);
                    let (x1, y1) = ((u1 * fw).round() as u32, (v1 * fh).round() as u32);
                    img = image::imageops::crop_imm(&img, x, y, x1.saturating_sub(x).max(1), y1.saturating_sub(y).max(1)).to_image();
                }
                let (w, h) = img.dimensions();
                if ffmpeg::test_copy() {
                    img.save(ffmpeg::downloads_dir().join("copied frame.png")).map_err(|e| e.to_string())?;
                } else {
                    let data = arboard::ImageData { width: w as usize, height: h as usize, bytes: img.into_raw().into() };
                    arboard::Clipboard::new().and_then(|mut cb| cb.set_image(data)).map_err(|e| e.to_string())?;
                }
                Ok((w, h))
            })();
            let _ = tx.send(r.map(|(w, h)| format!("Copied the frame of {name} ({w}×{h})")).map_err(|e| format!("Couldn't copy the frame: {e}")));
        });
        self.copy_rx = Some(rx);
        self.set_status("Copying the frame…");
    }

    /// A photo or video of another board, for this one: its own copy, loaded from the same
    /// file (so it plays, saves and stays here when the other board is closed).
    fn adopt_media(&mut self, id: MediaId, done: &mut HashMap<MediaId, MediaId>) -> Option<MediaId> {
        if let Some(&new) = done.get(&id) {
            return Some(new);
        }
        let m = self.media.get(id)?;
        if m.owner == self.media.owner {
            return Some(id);
        }
        let (name, kind, ext, origin, hash) = (m.name.clone(), m.kind, m.ext.clone(), m.origin.clone(), m.hash);
        let playing = m.video.as_ref().map(|v| (v.paused, v.paused_at, v.speed, v.always_play));
        let max_side = self.gpu.max_texture_side;
        let source = match (&origin, kind) {
            (Origin::Pending, _) | (Origin::Memory(_), MediaKind::Video) => return None,
            (Origin::File(p), MediaKind::Image) => Ok(Source::File(p.clone())),
            (Origin::Elmb { path, offset, len }, MediaKind::Image) => Ok(Source::Range { path: path.clone(), offset: *offset, len: *len }),
            (Origin::Memory(b), MediaKind::Image) => Ok(Source::Bytes(b.clone())),
            (Origin::File(p), MediaKind::Video) => Err(VideoSource::File(p.clone())),
            (Origin::Elmb { path, offset, len }, MediaKind::Video) => {
                let hash_hex = hash.map(|h| h.iter().map(|b| format!("{b:02x}")).collect::<String>())?;
                Err(VideoSource::Range { path: path.clone(), offset: *offset, len: *len, hash_hex, ext: ext.clone() })
            }
        };
        let new = self.media.create(name, kind, origin, ext);
        if let Some(m) = self.media.map.get_mut(&new) {
            m.hash = hash;
            if let (Some(v), Some((paused, at, speed, always))) = (m.video.as_mut(), playing) {
                v.paused = paused;
                v.paused_at = at;
                v.speed = speed;
                v.always_play = always;
                v.want_seek = paused && at > 0.0;
            }
        }
        match source {
            Ok(s) => self.loader.submit(new, s, max_side),
            Err(v) => self.video_jobs.prepare(new, v),
        }
        done.insert(id, new);
        Some(new)
    }

    /// Copied board things, around the mouse (in their order, selected).
    fn paste_items(&mut self, items: Vec<Item>) {
        let mut done = HashMap::new();
        let items: Vec<Item> = items
            .into_iter()
            .filter_map(|mut it| {
                if it.media != SOLID_MEDIA && it.note.is_none() && !it.is_comment() {
                    it.media = self.adopt_media(it.media, &mut done)?;
                }
                Some(it)
            })
            .collect();
        let (min, max) = items.iter().fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(a, b), it| (a.min(it.pos), b.max(it.max())));
        if items.is_empty() || !min.is_finite() {
            return;
        }
        let offset = self.drop_anchor(None) - (min + max) * 0.5;
        self.board.checkpoint();
        self.selection.clear();
        for mut it in items {
            it.pos += offset;
            let id = self.board.push_item(it);
            self.selection.insert(id);
        }
        if self.board.items().iter().any(Item::is_frame) {
            self.board.bring_to_front(&HashSet::new()); // (frames go below the rest)
        }
        self.window.request_redraw();
    }

    pub fn paste(&mut self) {
        let Ok(mut cb) = arboard::Clipboard::new() else {
            self.set_status("Clipboard not available");
            return;
        };
        if let Ok(files) = cb.get().file_list()
            && !files.is_empty() {
                self.handle_dropped(files);
                return;
            }
        if let Ok(img) = cb.get_image() {
            self.import_rgba(img.width as u32, img.height as u32, img.bytes.into_owned(), "Pasted image");
            return;
        }
        if let Ok(text) = cb.get_text() {
            if let Some((_, items)) = self.clip.as_ref().filter(|(tag, _)| *tag == text) {
                let items = items.clone();
                self.paste_items(items);
                return;
            }
            let paths: Vec<PathBuf> = text
                .lines()
                .map(|l| l.trim().trim_matches('"').trim_start_matches("file://"))
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect();
            if !paths.is_empty() {
                self.handle_dropped(paths);
                return;
            }
            let one = text.trim().lines().count() == 1;
            if one && crate::online::proto::is_join_link(&text) {
                self.open_join_dialog(text.trim().to_string());
                return;
            }
            if crate::grab::is_link(&text) {
                self.start_grab(text.trim().to_string());
                return;
            }
            if !text.trim().is_empty() {
                self.add_note(text.trim_end().replace("\r\n", "\n"));
                return;
            }
        }
        self.set_status("Nothing to paste — copy an image, text or files first");
    }

    // -----------------------------------------------------------------------
    // Download media from socials
    // -----------------------------------------------------------------------

    /// Esc with nothing selected while downloading or making clips from frames: stop that.
    pub fn cancel_grabs(&mut self) {
        let msg = if self.grab.busy() { "Downloads cancelled" } else { "Cancelled" };
        self.grab.cancel_all();
        self.sequences.cancel_all();
        self.set_status(msg);
    }

    /// "Send to board" was clicked in the browser extension.
    fn pump_inbox(&mut self) {
        if self.timed_out().is_some() {
            return; // (they wait in the inbox until it's over)
        }
        while let Ok(picked) = self.inbox.try_recv() {
            // The app was opened again ("Several windows at once" off): this window comes forward.
            if picked["show"].as_bool() == Some(true) {
                self.window.set_minimized(false);
                self.window.focus_window();
                self.pending_drops.extend(crate::inbox::launch_files(picked["files"].as_array().map_or(&[][..], |v| v)));
                if let Some(link) = picked["links"].as_array().and_then(|l| l.first()).and_then(|l| l.as_str()).filter(|l| l.len() < 1024) {
                    self.open_join_dialog(link.to_string());
                }
                continue;
            }
            let platform = crate::grab::platform_of(picked["url"].as_str().unwrap_or_default());
            // Instagram, X, Pinterest: the helper downloaded the post already (with the browser's
            // logins) and says where the files are.
            if let Some(files) = picked["files"].as_array() {
                let files = crate::inbox::media_files(files);
                if files.is_empty() {
                    self.set_status(format!("Nothing downloadable found on {platform}"));
                    continue;
                }
                let n = files.len();
                let ids = self.import_files_beside(files, Some(self.camera.center));
                self.selection.clear();
                self.revealing.extend(ids.iter().copied());
                self.fade_queue.extend(ids.into_iter().map(|id| (id, Instant::now())));
                self.set_status(format!("Added {n} file{} from {platform}", if n == 1 { "" } else { "s" }));
                continue;
            }
            match self.grab.start_picked(&picked, self.media.owner, self.camera.center) {
                Ok(n) => self.set_status(format!("Getting {n} file{} from {platform}…", if n == 1 { "" } else { "s" })),
                Err(e) => self.set_status(format!("Couldn't download from {platform}: {e}")),
            }
        }
    }

    pub fn start_grab(&mut self, url: String) {
        let anchor = self.camera.center;
        match self.grab.start(&url, self.media.owner, anchor) {
            Ok(()) => self.set_status(format!("Downloading from {}…", crate::grab::platform_of(&url))),
            Err(e) => self.set_status(format!("Couldn't download from {}: {e}", crate::grab::platform_of(&url))),
        }
        self.window.request_redraw();
    }

    fn pump_grab(&mut self) {
        for ev in self.grab.poll() {
            match ev {
                crate::grab::Event::Done { job, files, warning } => {
                    let files: Vec<PathBuf> = files.into_iter().filter(|f| f.is_file()).collect();
                    if files.is_empty() {
                        self.set_status(format!("Nothing downloadable found on {}", job.platform));
                        continue;
                    }
                    let n = files.len();
                    // Where its waiting card is (or was meant to be), in the places planned.
                    let (spot, plan) = self.waiting_spot(&job.id).unzip();
                    let anchor = Some(spot.unwrap_or(job.anchor));
                    // Into the board that asked for it, even if another tab is showing now.
                    if job.owner == self.media.owner {
                        let ids = self.import_files_into(files, anchor, plan.flatten());
                        // No selection box around them while they fade in.
                        self.selection.clear();
                        self.landed(&job.id, &ids);
                        self.fade_queue.extend(ids.into_iter().map(|id| (id, Instant::now())));
                    } else if self.with_parked(job.owner, |app| app.import_files_beside(files.clone(), anchor)).is_none() {
                        self.import_files_beside(files, None); // that tab was closed
                    }
                    let mut msg = format!("Added {n} file{} from {}", if n == 1 { "" } else { "s" }, job.platform);
                    if let Some(w) = warning {
                        msg.push_str(&format!(" ({w})"));
                    }
                    self.set_status(msg);
                }
                crate::grab::Event::Failed { job, message } => {
                    self.set_status(format!("Couldn't download from {}: {message}", job.platform));
                }
            }
            self.window.request_redraw();
        }
    }

    pub fn open_dialog(&mut self) {
        let mut exts: Vec<&str> = vec![project::EXTENSION];
        exts.extend(media::IMAGE_EXTENSIONS);
        exts.extend(media::VIDEO_EXTENSIONS);
        exts.extend(crate::sequence::EXTENSIONS.iter().filter(|e| !media::IMAGE_EXTENSIONS.contains(e)));
        let files = rfd::FileDialog::new()
            .set_parent(&*self.window)
            .set_title("Open a board or add media")
            .add_filter("Boards & media", &exts)
            .add_filter("ELMNTL boards", &[project::EXTENSION])
            .pick_files();
        if let Some(files) = files {
            let (boards, media): (Vec<PathBuf>, Vec<PathBuf>) =
                files.into_iter().partition(|p| media::extension_of(p) == project::EXTENSION);
            for b in boards {
                self.open_board(b); // each in its own tab
            }
            if !media.is_empty() {
                let center = self.camera.center;
                self.add_files(media, Some(center));
            }
        }
    }

    /// Open a board from the Recent menu (in a new tab, or its tab if already open).
    pub fn open_recent(&mut self, path: PathBuf) {
        if !path.is_file() {
            self.set_status(format!("{} isn't there any more - removed it from Recent", path.display()));
            crate::recent::remove(&mut self.recent, &path);
            return;
        }
        self.open_board(path);
    }

    pub fn fit_view(&mut self) {
        self.motion.stop();
        let target = if self.selection.is_empty() { None } else { Some(&self.selection) };
        match self.board.bounds(target) {
            Some((min, max)) => self.camera.fit(min, max, 0.06),
            None => {
                self.camera.center = DVec2::ZERO;
                self.camera.zoom = 1.0;
            }
        }
        self.window.request_redraw();
    }

    /// How much the whole board would have to grow so a typical picture or video shows at its
    /// real pixels at 100 % (the middle one of all of them, by how big each is shown compared to
    /// its real size). None: nothing with a known size on it.
    pub fn normalize_factor(&self) -> Option<f64> {
        let mut shown: Vec<f64> = self
            .board
            .items()
            .iter()
            .filter(|it| it.note.is_none() && it.stroke.is_none() && it.comment.is_none())
            .filter_map(|it| {
                let px = self.media.get(it.media)?.pixels()?;
                let part = it.crop.map_or(1.0, |c| (c[2] - c[0]).max(1e-6));
                let s = it.size.x / (px.x * part);
                (s.is_finite() && s > 0.0).then_some(s)
            })
            .collect();
        if shown.is_empty() {
            return None;
        }
        shown.sort_by(f64::total_cmp);
        let mid = shown[shown.len() / 2];
        Some((1.0 / mid).clamp(1e-3, 1e3))
    }

    /// Ctrl+click on the zoom number: the whole board bigger or smaller in one piece so pictures
    /// are at real size at 100 %. Around the middle of the window, and the zoom changes with it,
    /// so nothing moves on screen: only the number changes. One undo step.
    pub fn normalize_board(&mut self) {
        let Some(s) = self.normalize_factor() else {
            return self.set_status("No pictures or videos to size the board by");
        };
        if (s - 1.0).abs() < 0.03 {
            return self.set_status("Pictures are already at real size");
        }
        self.motion.stop();
        let anchor = self.camera.center;
        self.board.checkpoint();
        self.board.scale_all(anchor, s);
        self.camera.zoom = (self.camera.zoom / s).clamp(crate::camera::MIN_ZOOM, crate::camera::MAX_ZOOM);
        self.refresh_zoom_floor();
        self.set_status(format!("Board resized x{} so pictures are at real size (Ctrl+Z to undo)", times(s)));
        self.window.request_redraw();
    }

    pub fn toggle_pause_selected(&mut self) {
        let now = Instant::now();
        let ids: HashSet<MediaId> =
            self.board.items().iter().filter(|it| self.selection.contains(&it.id)).map(|it| it.media).collect();
        let any_playing =
            ids.iter().any(|id| self.media.get(*id).and_then(|m| m.video.as_ref()).is_some_and(|v| !v.paused));
        let mut changed = 0;
        for id in ids {
            if let Some(v) = self.media.map.get_mut(&id).and_then(|m| m.video.as_mut()) {
                v.set_paused(any_playing, now);
                changed += 1;
            }
        }
        if changed > 0 {
            self.board.touch();
            self.set_status(format!("{} {changed} video(s)", if any_playing { "Paused" } else { "Playing" }));
        }
    }

    // -----------------------------------------------------------------------
    // Boards: new / open / save
    // -----------------------------------------------------------------------

    /// Drop all media of one tab (stops its clips).
    fn free_media_of(&mut self, owner: u64) {
        for (_, m) in self.media.videos_mut() {
            if m.owner == owner
                && let Some(v) = m.video.as_mut() {
                    v.stop();
                }
        }
        // Keep the id counter so late results from old jobs can't hit new media.
        self.media.map.retain(|_, m| m.owner != owner);
    }

    /// Empty the showing tab: its media (only this tab's), notes, undo history, file.
    fn reset_board(&mut self) {
        self.end_session();
        self.free_media_of(self.media.owner);
        self.note_tex.clear();
        self.note_pending.clear();
        self.editing = None;
        self.board = Board::new();
        self.selection.clear();
        self.tool = ToolState::new();
        self.current_file = None;
        self.saved_revision = 0;
    }

    /// Ctrl+N / New project: a new untitled board (no tab until it's saved). Leaving an
    /// untitled board with content asks Save / Don't Save / Cancel first.
    pub fn new_board(&mut self) {
        if self.is_untitled_with_content() {
            self.ask_unsaved(AfterAsk::NewBoard);
            return;
        }
        if !self.is_blank() {
            self.new_tab();
        }
        self.camera.center = DVec2::ZERO;
        self.camera.zoom = 1.0;
        self.set_status("New board");
    }

    /// Open a board in its own tab. If it's already open, just show that tab.
    pub fn open_board(&mut self, path: PathBuf) {
        if let Some(i) = self.tab_with_file(&path) {
            self.switch_tab(i);
            return;
        }
        if self.is_untitled_with_content() {
            self.ask_unsaved(AfterAsk::Open(path));
            return;
        }
        let file = match project::load(&path) {
            Ok(f) => f,
            Err(e) => {
                self.set_status(format!("Couldn't open {}: {e}", path.display()));
                return;
            }
        };
        if !self.is_blank() {
            self.new_tab();
        }
        self.reset_board();
        let max_side = self.gpu.max_texture_side;
        let mut by_hash: HashMap<String, MediaId> = HashMap::new();
        for rec in &file.media {
            let kind = if rec.kind == "video" { MediaKind::Video } else { MediaKind::Image };
            let origin = Origin::Elmb { path: path.clone(), offset: rec.offset, len: rec.len };
            let id = self.media.create(rec.name.clone(), kind, origin, rec.ext.clone());
            let m = self.media.map.get_mut(&id).expect("just created");
            m.hash = project::parse_hash(&rec.hash);
            match kind {
                MediaKind::Image => {
                    self.loader.submit(id, Source::Range { path: path.clone(), offset: rec.offset, len: rec.len }, max_side)
                }
                MediaKind::Video => {
                    if let Some(v) = m.video.as_mut() {
                        v.paused = rec.paused;
                        v.paused_at = rec.time;
                        v.speed = rec.speed.clamp(0.05, 4.0);
                        v.always_play = rec.always;
                        v.want_seek = rec.paused && rec.time > 0.0;
                    }
                    self.video_jobs.prepare(
                        id,
                        VideoSource::Range {
                            path: path.clone(),
                            offset: rec.offset,
                            len: rec.len,
                            hash_hex: rec.hash.clone(),
                            ext: rec.ext.clone(),
                        },
                    );
                }
            }
            by_hash.insert(rec.hash.clone(), id);
        }
        for it in &file.items {
            if let Some(n) = &it.note {
                let note = Note { text: n.text.clone(), size: n.size, color: n.color };
                // Fit the box to the text as this version lays it out (boards saved with an
                // older note font had other proportions): keep the height (= text size) and
                // the top-left corner.
                let size = note.box_of_height(it.w, it.h);
                self.board.insert_with_id(Item {
                    id: it.id,
                    media: NOTE_MEDIA,
                    pos: DVec2::new(it.x, it.y),
                    size,
                    color: [1.0; 3],
                    note: Some(Arc::new(note)),
                    crop: None,
                    stroke: None,
                    comment: None,
                    links: None,
                });
                continue;
            }
            if let Some(c) = &it.comment {
                self.board.insert_with_id(crate::comments::item(it.id, DVec2::new(it.x, it.y), DVec2::new(it.w, it.h), c.clone()));
                continue;
            }
            let (media, color) = match &it.media {
                Some(h) => match by_hash.get(h) {
                    Some(id) => (*id, [1.0; 3]),
                    None => continue,
                },
                None => (SOLID_MEDIA, it.color.unwrap_or([0.5; 3])),
            };
            self.board.insert_with_id(Item {
                id: it.id,
                media,
                pos: DVec2::new(it.x, it.y),
                size: DVec2::new(it.w, it.h),
                color,
                note: None,
                crop: it.crop.and_then(crate::board::good_crop),
                stroke: it.stroke.clone().filter(|_| it.media.is_none()).and_then(crate::draw::Stroke::good).map(Arc::new),
                comment: None,
                links: crate::pdf::checked_opt(it.links.clone()).filter(|_| it.media.is_some()),
            });
        }
        self.camera.center = DVec2::new(file.camera.x, file.camera.y);
        self.camera.zoom = file.camera.zoom.clamp(crate::camera::MIN_ZOOM, crate::camera::MAX_ZOOM);
        crate::recent::add(&mut self.recent, &path);
        self.current_file = Some(path);
        self.saved_revision = self.board.revision;
        let name = self.file_name();
        self.set_status(format!("Opened {name} — {} items", self.board.len()));
        if let Some(p) = self.current_file.clone() {
            self.check_shared_file(&p);
        }
        self.window.request_redraw();
    }

    fn build_save_job(&self, path: PathBuf, compact: bool) -> Result<SaveJob, String> {
        let mut used: Vec<MediaId> = Vec::new();
        let mut seen = HashSet::new();
        for it in self.board.items() {
            if it.media != SOLID_MEDIA && it.media != NOTE_MEDIA && !it.is_comment() && seen.insert(it.media) {
                used.push(it.media);
            }
        }
        let mut media = Vec::with_capacity(used.len());
        for id in used {
            let Some(m) = self.media.get(id) else { continue };
            if matches!(m.origin, Origin::Pending) {
                return Err("a pasted image is still being processed — try again in a second".into());
            }
            media.push(save_media(id, m));
        }
        let drop = if compact { Vec::new() } else { self.deleted_in_file(&path, &seen) };
        let items = self
            .board
            .items()
            .iter()
            .map(|it| {
                let solid = it.media == SOLID_MEDIA;
                let note = it.note.as_ref().map(|n| NoteRec { text: n.text.clone(), size: n.size, color: n.color });
                SaveItem {
                    id: it.id,
                    media: (!solid && note.is_none()).then_some(it.media),
                    x: it.pos.x,
                    y: it.pos.y,
                    w: it.size.x,
                    h: it.size.y,
                    color: solid.then_some(it.color),
                    note,
                    crop: it.crop,
                    stroke: it.stroke.as_deref().cloned(),
                    comment: it.comment.as_deref().cloned(),
                    links: it.links.as_deref().cloned(),
                }
            })
            .collect();
        Ok(SaveJob {
            path,
            compact,
            drop,
            camera: CameraRec { x: self.camera.center.x, y: self.camera.center.y, zoom: self.camera.zoom },
            media,
            items,
            revision: self.board.revision,
        })
    }

    /// Saving only adds to a board file. When it holds files of deleted items, it's written anew
    /// without them (Illia: deleted from the board = gone from the drive): these are their media.
    fn deleted_in_file(&self, path: &Path, used: &HashSet<MediaId>) -> Vec<SaveMedia> {
        let mut gone = Vec::new();
        let mut kept: HashMap<u64, u64> = HashMap::new(); // offset -> length
        for (id, m) in self.media.map.iter().filter(|(_, m)| m.owner == self.media.owner) {
            let Origin::Elmb { path: p, offset, len } = &m.origin else { continue };
            if p != path {
                continue;
            }
            // (Something still being read from the old file would find it changed.)
            if matches!(m.state, MediaState::Loading) {
                return Vec::new();
            }
            if used.contains(id) {
                kept.insert(*offset, *len);
            } else {
                gone.push(save_media(*id, m));
            }
        }
        let size = std::fs::metadata(path).map_or(0, |md| md.len());
        let rest = size.saturating_sub(kept.values().sum());
        if self.video_jobs.preparing > 0 || rest == 0 { Vec::new() } else { gone }
    }

    /// This board's photos and videos no item uses any more (nor anything open in another tab):
    /// their copies in the cache can go.
    fn deleted_hashes(&self, used: &HashSet<MediaId>) -> Vec<[u8; 32]> {
        let owner = self.media.owner;
        let mut keep: HashSet<[u8; 32]> = HashSet::new();
        let mut gone = Vec::new();
        for (id, m) in &self.media.map {
            let Some(h) = m.hash else { continue };
            if m.owner != owner || used.contains(id) {
                keep.insert(h);
            } else {
                gone.push(h);
            }
        }
        gone.retain(|h| !keep.contains(h));
        gone.sort_unstable();
        gone.dedup();
        gone
    }

    fn start_save(&mut self, path: PathBuf, compact: bool) {
        if self.is_saving() {
            self.set_status("Already saving…");
            return;
        }
        let job = match self.build_save_job(path, compact) {
            Ok(j) => j,
            Err(e) => {
                self.set_alert(format!("Can't save yet: {e}"));
                return;
            }
        };
        let used: HashSet<MediaId> = self.board.items().iter().map(|it| it.media).collect();
        project::forget(&self.deleted_hashes(&used));
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("save".into())
            .spawn(move || {
                let _ = tx.send(project::save(job));
            })
            .expect("spawn save");
        self.save_rx = Some(rx);
        self.last_autosave = Instant::now();
    }

    fn pump_save(&mut self) {
        let Some(rx) = &self.save_rx else { return };
        let Ok(result) = rx.try_recv() else { return };
        self.save_rx = None;
        self.apply_save_result(result);
    }

    fn apply_save_result(&mut self, result: Result<SaveOutcome, String>) {
        match result {
            Ok(out) if self.team => {
                // A teammate's board: the .elmb is just a copy; the board stays the team copy.
                crate::recent::add(&mut self.recent, &out.path);
                let name = out.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.set_status(format!("Saved a local copy: {name}"));
            }
            Ok(out) => {
                apply_located(&mut self.media, &out, true);
                if self.current_file.as_deref() != Some(out.path.as_path()) {
                    crate::recent::add(&mut self.recent, &out.path); // autosaves don't reorder the list
                }
                self.current_file = Some(out.path.clone());
                self.saved_revision = out.revision;
                let mb = out.bytes_written as f64 / (1024.0 * 1024.0);
                let name = self.file_name();
                if std::mem::take(&mut self.autosaving) {
                    self.set_status(format!("Autosaved {name}"));
                } else {
                    self.set_status(format!("Saved {name} ({mb:.1} MB written)"));
                }
            }
            Err(e) => {
                self.autosaving = false;
                self.set_alert(format!("Save failed: {e}"))
            }
        }
    }

    /// Ctrl/Cmd+S: append to the current file, or ask where to save.
    pub fn save(&mut self) {
        match self.current_file.clone() {
            Some(p) => self.start_save(p, false),
            None => self.save_as(),
        }
    }

    /// Ctrl/Cmd+Shift+S: write a fresh compact file (also the best version to send).
    pub fn save_as(&mut self) {
        if let Some(path) = self.pick_save_path() {
            self.start_save(path, true);
        }
    }

    fn pick_save_path(&self) -> Option<PathBuf> {
        // Debug builds only: lets automated tests save without a file dialog.
        #[cfg(debug_assertions)]
        if let Ok(p) = std::env::var("ELMNTL_TEST_SAVE_PATH") {
            return Some(PathBuf::from(p));
        }
        let mut dialog = rfd::FileDialog::new()
            .set_parent(&*self.window) // modal: the board can't be clicked while it's open
            .set_title("Save board")
            .add_filter("ELMNTL board", &[project::EXTENSION])
            .set_file_name(format!("{}.{}", self.file_name(), project::EXTENSION));
        if let Some(dir) = self.current_file.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(dir);
        }
        dialog.save_file().map(|p| with_elmb_extension(&p))
    }

    fn maybe_autosave(&mut self) {
        if self.current_file.is_some()
            && self.is_dirty()
            && !self.is_saving()
            && self.last_autosave.elapsed() > AUTOSAVE_EVERY
            && self.tool_idle()
            && self.editing.is_none() // don't save half-typed notes
        {
            self.autosaving = true;
            self.save();
        }
        // Hidden tabs too (they always have a file). Not while a note is being typed:
        // swapping tabs in commits the editor.
        if self.editing.is_some() || !self.tool_idle() {
            return;
        }
        let due: Vec<u64> = self
            .tabs
            .iter()
            .flatten()
            .filter(|d| {
                d.current_file.is_some()
                    && d.save_rx.is_none()
                    && d.board.revision != d.saved_revision
                    && d.last_autosave.elapsed() > AUTOSAVE_EVERY
            })
            .map(|d| d.id)
            .collect();
        for id in due {
            self.with_parked(id, |app| app.save()); // finishes in pump_parked_saves
        }
    }

    fn tool_idle(&self) -> bool {
        matches!(self.tool.drag, crate::tools::Drag::None)
    }

    /// Closing a board, quitting, or leaving the untitled board: if there are unsaved
    /// changes, ask "Save / Don't Save / Cancel" first, then do `then` once answered.
    pub fn ask_unsaved(&mut self, then: AfterAsk) {
        if self.unsaved_dialog.is_some() {
            return; // already asking
        }
        // A note that's still being typed counts as a change.
        self.commit_edit();
        // Let an in-flight save finish first.
        if let Some(rx) = self.save_rx.take()
            && let Ok(r) = rx.recv() {
                self.apply_save_result(r);
            }
        if !self.is_dirty() || self.board.is_empty() {
            self.run_after(then);
            return;
        }
        let name = self.file_name();
        self.show_unsaved_dialog(name, then);
    }

    /// The dialog runs on its own thread. Shown from this (render) thread it stayed
    /// invisible: Windows only shows a dialog once the thread's message queue goes idle,
    /// and the window's constant redraw messages never let it.
    fn show_unsaved_dialog(&mut self, name: String, then: AfterAsk) {
        let dialog = rfd::AsyncMessageDialog::new()
            .set_parent(&*self.window)
            .set_title("ELMNTL Board Online")
            .set_description(format!("Do you want to save changes to \"{name}\"?"))
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom(
                DIALOG_SAVE.into(),
                DIALOG_DONT_SAVE.into(),
                "Cancel".into(),
            ))
            .set_level(rfd::MessageLevel::Warning)
            .show();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let window = self.window.clone();
        std::thread::spawn(move || {
            let answer = pollster::block_on(dialog);
            let _ = tx.send(answer);
            window.request_redraw(); // wake the event loop so `poll_unsaved_dialog` sees it
        });
        self.unsaved_dialog = Some((then, rx));
    }

    /// Called every frame: act on the answer once the dialog is closed.
    fn poll_unsaved_dialog(&mut self) {
        let Some((_, rx)) = &self.unsaved_dialog else { return };
        let Ok(answer) = rx.try_recv() else { return };
        let (then, _) = self.unsaved_dialog.take().expect("checked above");
        log::info!("unsaved-changes dialog: {answer:?}");
        match answer {
            rfd::MessageDialogResult::Custom(s) if s == DIALOG_SAVE => {
                let saved = match &then {
                    // A tab that isn't showing: save it without switching to it.
                    AfterAsk::QuitParked(id) | AfterAsk::CloseParked(id) => {
                        self.with_parked(*id, |app| app.save_before_leaving()).unwrap_or(true)
                    }
                    _ => self.save_before_leaving(),
                };
                if saved {
                    self.run_after(then);
                } else {
                    self.quit_answered.clear();
                }
            }
            rfd::MessageDialogResult::Custom(s) if s == DIALOG_DONT_SAVE => self.run_after(then),
            _ => self.quit_answered.clear(), // Cancel, Esc or closed the dialog: stay
        }
    }

    /// Save right now (blocking), asking where if the board was never saved.
    /// Returns false if cancelled or failed - then we stay on this board.
    fn save_before_leaving(&mut self) -> bool {
        let (path, compact) = match self.current_file.clone() {
            Some(p) => (p, false),
            None => match self.pick_save_path() {
                Some(p) => (p, true),
                None => return false,
            },
        };
        match self.build_save_job(path, compact) {
            Ok(job) => {
                let result = project::save(job);
                let ok = result.is_ok();
                self.apply_save_result(result);
                ok
            }
            Err(e) => {
                self.set_alert(format!("Can't save yet: {e}"));
                false
            }
        }
    }

    fn run_after(&mut self, then: AfterAsk) {
        match then {
            AfterAsk::Quit => {
                self.quit_answered.insert(self.media.owner);
                self.request_quit();
            }
            AfterAsk::QuitParked(id) => {
                self.quit_answered.insert(id);
                self.request_quit();
            }
            AfterAsk::CloseTab => self.remove_active_tab(),
            AfterAsk::CloseParked(id) => self.remove_parked(id),
            AfterAsk::SwitchTo(id) => {
                if self.current_file.is_none() {
                    self.reset_board(); // "Don't Save": the untitled board is discarded
                }
                if let Some(i) = self.slot_of(id) {
                    self.switch_tab(i);
                }
            }
            AfterAsk::NewBoard => {
                if self.current_file.is_none() {
                    self.reset_board(); // discarded; start over in place
                }
                self.new_board();
            }
            AfterAsk::Open(path) => {
                if self.current_file.is_none() {
                    self.reset_board();
                }
                self.open_board(path);
            }
            AfterAsk::OpenLive(board) => {
                if self.current_file.is_none() {
                    self.reset_board();
                }
                self.open_live(&board);
            }
        }
        self.window.request_redraw();
    }

    // -----------------------------------------------------------------------
    // Tabs
    //
    // A board gets a tab once it has a file (opened or saved). The untitled board you
    // start with (or get from New) has no tab; it's always the showing one, and leaving it
    // with content asks Save / Don't Save / Cancel. So parked tabs always have a file.
    // -----------------------------------------------------------------------

    /// Swap the showing tab's state with `doc` (see `Doc`).
    fn swap_active(&mut self, doc: &mut Doc) {
        use std::mem::swap;
        swap(&mut self.media.owner, &mut doc.id);
        swap(&mut self.board, &mut doc.board);
        swap(&mut self.camera, &mut doc.camera);
        swap(&mut self.selection, &mut doc.selection);
        swap(&mut self.tool, &mut doc.tool);
        swap(&mut self.current_file, &mut doc.current_file);
        swap(&mut self.untitled, &mut doc.untitled);
        swap(&mut self.saved_revision, &mut doc.saved_revision);
        swap(&mut self.save_rx, &mut doc.save_rx);
        swap(&mut self.last_autosave, &mut doc.last_autosave);
        swap(&mut self.note_tex, &mut doc.note_tex);
        swap(&mut self.team, &mut doc.team);
        swap(&mut self.online, &mut doc.online);
    }

    /// Run `f` on a tab that isn't showing (its state is swapped in for the call and
    /// swapped back after). None if there's no such tab.
    fn with_parked<R>(&mut self, id: u64, f: impl FnOnce(&mut App) -> R) -> Option<R> {
        self.commit_edit();
        let i = self.slot_of(id)?;
        let mut doc = self.tabs[i].take()?;
        self.swap_active(&mut doc);
        let r = f(self);
        self.swap_active(&mut doc);
        self.tabs[i] = Some(doc);
        Some(r)
    }

    fn slot_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|slot| slot.as_ref().is_some_and(|d| d.id == id))
    }

    fn after_switch(&mut self) {
        self.autosaving = false;
        self.motion.stop();
        // Fades belong to the board that was showing (item ids are per board).
        self.fade_queue.clear();
        self.fade_start.clear();
        // Results of note renders asked for by the other tab are ignored; ask again.
        self.note_pending.clear();
        let size = self.window.inner_size();
        self.camera.viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
        self.window.request_redraw();
    }

    /// The untitled board (no file) with something on it: leaving it would lose work.
    fn is_untitled_with_content(&self) -> bool {
        self.current_file.is_none() && !self.team && (!self.board.is_empty() || self.editing.is_some())
    }

    /// Switch with a short transition: the board darkens (TAB_FADE_OUT), the tab
    /// switches, then the new board lightens back (TAB_FADE_IN).
    pub fn switch_tab_animated(&mut self, i: usize) {
        if i == self.active_tab || i >= self.tabs.len() {
            return;
        }
        if self.is_untitled_with_content() {
            self.switch_tab(i); // asks Save / Don't Save first; no fade around a dialog
            return;
        }
        let now = Instant::now();
        // Already dark from a quick previous switch: switch at once, keep the fade going.
        let start = match self.tab_fade {
            Some(f) if now - f.start >= TAB_FADE_OUT => {
                let into_in = (now - f.start - TAB_FADE_OUT).min(TAB_FADE_IN);
                // Same darkness as now, on the way up again.
                let a = 1.0 - into_in.as_secs_f32() / TAB_FADE_IN.as_secs_f32();
                now - TAB_FADE_OUT.mul_f32(a.clamp(0.0, 1.0))
            }
            Some(f) => f.start,
            None => now,
        };
        self.tab_fade = Some(TabFade { start, target: Some(i) });
        self.window.request_redraw();
    }

    /// Runs the tab transition (call early in the frame, before what's visible is worked out).
    fn update_tab_fade(&mut self) {
        let Some(f) = self.tab_fade else { return };
        let elapsed = f.start.elapsed();
        if let Some(i) = f.target
            && elapsed >= TAB_FADE_OUT
        {
            self.tab_fade = Some(TabFade { start: f.start, target: None });
            self.switch_tab(i);
        }
        if elapsed >= TAB_FADE_OUT + TAB_FADE_IN {
            self.tab_fade = None;
        }
    }

    /// 0..1 darkness of the board during a tab switch.
    pub fn tab_fade_alpha(&self) -> f32 {
        let Some(f) = self.tab_fade else { return 0.0 };
        let e = f.start.elapsed();
        let (out, inn) = (TAB_FADE_OUT.as_secs_f32(), TAB_FADE_IN.as_secs_f32());
        let ease = |x: f32| x * x * (3.0 - 2.0 * x);
        let k = if e < TAB_FADE_OUT {
            ease(e.as_secs_f32() / out)
        } else {
            1.0 - ease(((e - TAB_FADE_OUT).as_secs_f32() / inn).min(1.0))
        };
        TAB_FADE_DARK * k
    }

    pub fn switch_tab(&mut self, i: usize) {
        if i == self.active_tab || i >= self.tabs.len() {
            return;
        }
        if self.is_untitled_with_content() {
            if let Some(id) = self.tabs[i].as_ref().map(|d| d.id) {
                self.ask_unsaved(AfterAsk::SwitchTo(id));
            }
            return;
        }
        self.commit_edit();
        self.flush_team();
        let Some(mut doc) = self.tabs[i].take() else { return };
        self.swap_active(&mut doc); // `doc` is now the board we're leaving
        if doc.current_file.is_none() && !doc.team {
            // An empty untitled board isn't kept (it has no tab).
            self.free_media_of(doc.id);
            self.tabs.remove(self.active_tab);
            self.active_tab = if i > self.active_tab { i - 1 } else { i };
        } else {
            self.tabs[self.active_tab] = Some(doc);
            self.active_tab = i;
        }
        self.after_switch();
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab.
    pub fn cycle_tab(&mut self, step: isize) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            self.switch_tab_animated((self.active_tab as isize + step).rem_euclid(n) as usize);
        }
    }

    /// Show a new untitled board, right after the showing tab.
    fn new_tab(&mut self) {
        self.commit_edit();
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let mut doc = Doc::new(id, "Untitled".into(), self.camera.viewport);
        self.swap_active(&mut doc);
        self.tabs[self.active_tab] = Some(doc);
        self.tabs.insert(self.active_tab + 1, None);
        self.active_tab += 1;
        self.after_switch();
    }

    /// Nothing in the showing board yet: New / Open reuse it instead of adding a tab.
    fn is_blank(&self) -> bool {
        self.current_file.is_none()
            && !self.team
            && self.board.is_empty()
            && self.editing.is_none()
            && self.save_rx.is_none()
    }

    fn tab_with_file(&self, path: &Path) -> Option<usize> {
        self.tab_infos().iter().find(|t| t.path.as_deref().is_some_and(|p| crate::recent::same(p, path))).map(|t| t.slot)
    }

    /// All boards, in tab order. The untitled board is included (path None); the tab bar
    /// leaves it out.
    pub fn tab_infos(&self) -> Vec<TabInfo> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, slot)| match slot {
                Some(d) => TabInfo {
                    slot: i,
                    id: d.id,
                    name: d.name(),
                    dirty: d.is_dirty(),
                    active: false,
                    saving: d.save_rx.is_some(),
                    path: d.current_file.clone(),
                    team: d.team,
                    live: d.online.as_ref().is_some_and(|o| o.link == Link::Live),
                },
                None => TabInfo {
                    slot: i,
                    id: self.media.owner,
                    name: self.file_name(),
                    dirty: self.is_dirty(),
                    active: i == self.active_tab,
                    saving: self.is_saving(),
                    path: self.current_file.clone(),
                    team: self.team,
                    live: self.online.as_ref().is_some_and(|o| o.link == Link::Live),
                },
            })
            .collect()
    }

    /// A tab was dragged: the board in slot `from` goes to slot `to`.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() {
            let t = self.tabs.remove(from);
            self.tabs.insert(to, t);
            self.active_tab = self.tabs.iter().position(|t| t.is_none()).unwrap_or(0);
        }
        self.window.request_redraw();
    }

    /// The tab's "x", middle-click or Ctrl+W: asks Save / Don't Save / Cancel if needed.
    /// A tab that isn't showing is closed without switching to it.
    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() || self.unsaved_dialog.is_some() {
            return;
        }
        if i == self.active_tab {
            self.ask_unsaved(AfterAsk::CloseTab);
            return;
        }
        let Some(d) = self.tabs[i].as_ref() else { return };
        let id = d.id;
        if d.is_dirty() && !d.board.is_empty() {
            let name = d.name();
            self.show_unsaved_dialog(name, AfterAsk::CloseParked(id));
        } else {
            self.remove_parked(id);
        }
    }

    fn remove_parked(&mut self, id: u64) {
        self.in_tab(id, |app| app.end_session());
        let Some(i) = self.slot_of(id) else { return };
        if let Some(doc) = self.tabs.remove(i) {
            self.free_media_of(doc.id); // dropping `doc` frees its note textures
        }
        if i < self.active_tab {
            self.active_tab -= 1;
        }
        self.window.request_redraw();
    }

    fn remove_active_tab(&mut self) {
        self.reset_board(); // frees this tab's media and note textures
        if self.tabs.len() == 1 {
            // Last one: back to an empty untitled board (no tabs).
            self.camera.center = DVec2::ZERO;
            self.camera.zoom = 1.0;
            self.untitled = "Untitled".into();
            return;
        }
        self.tabs.remove(self.active_tab);
        let i = self.active_tab.min(self.tabs.len() - 1); // the tab to the right, or the last
        if let Some(mut doc) = self.tabs[i].take() {
            self.swap_active(&mut doc);
            drop(doc); // the closed (already emptied) board
        }
        self.active_tab = i;
        self.after_switch();
    }

    /// Window close: ask about every board with unsaved changes (one at a time; tabs that
    /// aren't showing are asked about by name), then quit. Cancel keeps the app open.
    pub fn request_quit(&mut self) {
        if self.unsaved_dialog.is_some() {
            return;
        }
        self.commit_edit();
        self.flush_team();
        if self.is_dirty() && !self.board.is_empty() && !self.quit_answered.contains(&self.media.owner) {
            self.ask_unsaved(AfterAsk::Quit);
            return;
        }
        let next = self.tabs.iter().flatten().find(|d| d.is_dirty() && !d.board.is_empty() && !self.quit_answered.contains(&d.id));
        if let Some(d) = next {
            let (name, id) = (d.name(), d.id);
            self.show_unsaved_dialog(name, AfterAsk::QuitParked(id));
            return;
        }
        // Let background saves finish before the process ends.
        if let Some(rx) = self.save_rx.take()
            && let Ok(r) = rx.recv() {
                self.apply_save_result(r);
            }
        self.pump_parked_saves(true);
        let live: Vec<u64> = self.tabs.iter().flatten().filter(|d| d.online.is_some()).map(|d| d.id).collect();
        for id in live {
            self.in_tab(id, |app| app.flush_team());
        }
        crate::session::store(&self.session_now()); // with each board's current view
        self.exit_requested = true;
    }

    // -----------------------------------------------------------------------
    // Session: reopen where you left off
    // -----------------------------------------------------------------------

    /// Boards open in tabs right now (ones with a file, and live ones), with their views.
    fn session_now(&self) -> crate::session::Session {
        let mut s = crate::session::Session::default();
        for (i, slot) in self.tabs.iter().enumerate() {
            let (path, online, cam) = match slot {
                Some(d) => (d.current_file.clone(), &d.online, &d.camera),
                None => (self.current_file.clone(), &self.online, &self.camera),
            };
            let live = online.as_ref().and_then(|o| o.team_file());
            if path.is_none() && live.is_none() {
                continue;
            }
            let path = path.unwrap_or_default();
            if i == self.active_tab {
                s.active = Some(s.tabs.len());
            }
            s.tabs.push(crate::session::SessionTab { path, live, x: cam.center.x, y: cam.center.y, zoom: cam.zoom });
        }
        s
    }

    /// Keep session.json current when boards are opened/closed/saved or the tab changes,
    /// so even a crash reopens the right boards (views are exact on a normal quit).
    fn maybe_store_session(&mut self) {
        let s = self.session_now();
        let name = |t: &crate::session::SessionTab| t.live.as_ref().unwrap_or(&t.path).display().to_string();
        let sig: String = s.tabs.iter().map(name).collect::<Vec<_>>().join("|")
            + &format!("|{:?}", s.active);
        if sig != self.session_sig {
            crate::session::store(&s);
            self.session_sig = sig;
        }
    }

    fn restore_session(&mut self) {
        let s = crate::session::load();
        if s.tabs.is_empty() {
            return;
        }
        let recent = self.recent.clone(); // reopening shouldn't reorder Recent
        let mut active = None;
        let mut opened = 0;
        for (i, t) in s.tabs.iter().enumerate() {
            let file = t.live.as_ref().unwrap_or(&t.path);
            if !file.is_file() {
                continue; // moved or deleted since
            }
            if t.live.is_some() {
                if !self.open_team_copy(file) {
                    continue;
                }
            } else {
                self.open_board(t.path.clone());
                self.live_prompt = None; // (asked when it was opened)
                if !self.current_file.as_deref().is_some_and(|p| crate::recent::same(p, &t.path)) {
                    continue; // couldn't open it
                }
            }
            opened += 1;
            self.camera.center = DVec2::new(t.x, t.y);
            if t.zoom.is_finite() && t.zoom > 0.0 {
                self.camera.zoom = t.zoom.clamp(crate::camera::MIN_ZOOM, crate::camera::MAX_ZOOM);
            }
            if s.active == Some(i) {
                active = Some(self.media.owner);
            }
        }
        if let Some(i) = active.and_then(|id| self.slot_of(id)) {
            self.switch_tab(i);
        }
        self.recent = recent;
        crate::recent::save(&self.recent);
        if opened > 0 {
            self.set_status(format!("Reopened {opened} board{}", if opened == 1 { "" } else { "s" }));
        }
        log::info!("session restored: {opened} of {} boards", s.tabs.len());
    }

    /// Autosaves started in a tab that's no longer showing finish in the background.
    fn pump_parked_saves(&mut self, block: bool) {
        let mut msgs = Vec::new();
        for doc in self.tabs.iter_mut().flatten() {
            let Some(rx) = &doc.save_rx else { continue };
            let result = if block { rx.recv().ok() } else { rx.try_recv().ok() };
            let Some(result) = result else { continue };
            doc.save_rx = None;
            match result {
                Ok(out) => {
                    apply_located(&mut self.media, &out, !doc.team);
                    if doc.current_file.as_deref() != Some(out.path.as_path()) {
                        crate::recent::add(&mut self.recent, &out.path);
                    }
                    doc.current_file = Some(out.path.clone());
                    doc.saved_revision = out.revision;
                    msgs.push(format!("Saved {}", doc.name()));
                }
                Err(e) => msgs.push(format!("Save failed ({}): {e}", doc.name())),
            }
        }
        for m in msgs {
            self.set_status(m);
        }
    }

    // -----------------------------------------------------------------------
    // Stress tests (not on any key any more: F-keys are often bound to other apps;
    // kept for performance checks from code)
    // -----------------------------------------------------------------------

    #[allow(dead_code)]
    pub fn stress_videos(&mut self, count: usize) {
        self.video_jobs.generate_test_clips(count, 1920, 1080);
        self.set_status(format!("Generating {count} FHD test clips… (cached after the first time)"));
    }

    #[allow(dead_code)]
    pub fn stress_solids(&mut self, n: usize) {
        self.board.checkpoint();
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15 ^ self.board.len() as u64);
        let cols = (n as f64).sqrt().ceil() as usize;
        let origin = self.camera.center - DVec2::splat(cols as f64 * 70.0);
        for i in 0..n {
            let (cx, cy) = ((i % cols) as f64, (i / cols) as f64);
            let size = DVec2::new(40.0 + rng.f64() * 80.0, 40.0 + rng.f64() * 80.0);
            let pos = origin + DVec2::new(cx * 140.0, cy * 140.0);
            let color = [rng.f32() * 0.5 + 0.05, rng.f32() * 0.5 + 0.05, rng.f32() * 0.5 + 0.05];
            self.board.push_item(Item { id: 0, media: SOLID_MEDIA, pos, size, color, note: None, crop: None, stroke: None, comment: None, links: None });
        }
        self.set_status(format!("Stress test: added {n} items"));
        self.fit_view();
    }

    #[allow(dead_code)]
    pub fn stress_images(&mut self, n: usize) {
        self.board.checkpoint();
        let mut rng = XorShift(0xD1B5_4A32_D192_ED03 ^ self.board.len() as u64);
        let cols = (n as f64).sqrt().ceil() as usize;
        let origin = self.camera.center;
        for i in 0..n {
            let (w, h) = (512u32, 320 + (rng.next() % 384) as u32);
            let (a, b) = ([rng.f32(), rng.f32(), rng.f32()], [rng.f32(), rng.f32(), rng.f32()]);
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let t = (x as f32 / w as f32 + y as f32 / h as f32) * 0.5;
                    let stripe = if (x / 32 + y / 32) % 2 == 0 { 1.0 } else { 0.85 };
                    for c in 0..3 {
                        data.push(((a[c] * (1.0 - t) + b[c] * t) * stripe * 255.0) as u8);
                    }
                    data.push(255);
                }
            }
            let mid = self.media.create(format!("stress-{i}"), MediaKind::Image, Origin::Pending, "png".into());
            let pos = origin + DVec2::new((i % cols) as f64 * 540.0, (i / cols) as f64 * 740.0);
            self.board.new_item(mid, pos, DVec2::new(w as f64, h as f64));
            self.loader.submit(mid, Source::Rgba { width: w, height: h, data }, self.gpu.max_texture_side);
        }
        self.set_status(format!("Stress test: added {n} generated images"));
        self.fit_view();
    }
}

pub fn window_icon() -> Option<winit::window::Icon> {
    let img = image::load_from_memory(include_bytes!("../assets/icon-256.png")).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Upload a decoded video frame, (re)creating the texture if the size changed.
/// Frames per second a clip is played with.
fn play_fps(fps: f64, tier: Tier) -> f64 {
    fps.min(if tier >= Tier::P360 { 60.0 } else { 30.0 })
}

/// How well the clips played in the last second (debug log).
struct PlayLog {
    since: Instant,
    late: f64,
    starts: usize,
}

impl PlayLog {
    fn new() -> Self {
        Self { since: Instant::now(), late: 0.0, starts: 0 }
    }
}

fn upload_frame(renderer: &Renderer, gpu: &Gpu, slot: &mut Option<GpuTexture>, w: u32, h: u32, data: &[u8]) {
    match slot {
        Some(t) if t.width == w && t.height == h && t.texture.mip_level_count() == 1 => {
            renderer.update_texture(&gpu.queue, t, data)
        }
        _ => *slot = Some(renderer.create_texture(&gpu.device, &gpu.queue, &[(w, h, data)])),
    }
}

/// Folders become the files in them (one level deep).
struct PdfJob {
    rx: Receiver<Result<crate::pdf::Split, String>>,
    /// The board tab it was dropped on, and where.
    owner: u64,
    at: DVec2,
    name: String,
}

fn files_in(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
                files.sort();
                out.extend(files);
            }
        } else {
            out.push(p);
        }
    }
    out
}

/// After a save, the media lives in the board file: future saves/copies read it from there.
fn save_media(id: MediaId, m: &media::Media) -> SaveMedia {
    SaveMedia {
        id,
        hash: m.hash,
        kind: m.kind,
        name: m.name.clone(),
        ext: m.ext.clone(),
        origin: m.origin.clone(),
        paused: m.video.as_ref().is_some_and(|v| v.paused),
        time: m.video.as_ref().map_or(0.0, |v| v.media_time(Instant::now())),
        speed: m.video.as_ref().map_or(1.0, |v| v.speed),
        always: m.video.as_ref().is_some_and(|v| v.always_play),
    }
}

/// After a save: the media are in the board file now. `free_grabs` (a board file of its own, not
/// a team copy): downloads it holds now leave the grabs folder, so there's one copy only.
fn apply_located(media: &mut MediaStore, out: &SaveOutcome, free_grabs: bool) {
    for (id, path) in &out.aside {
        if let Some(m) = media.map.get_mut(id) {
            m.origin = Origin::File(path.clone());
        }
    }
    let mut grabs = Vec::new();
    for (id, hash, offset, len) in &out.located {
        if let Some(m) = media.map.get_mut(id) {
            m.hash = Some(*hash);
            let old = std::mem::replace(&mut m.origin, Origin::Elmb { path: out.path.clone(), offset: *offset, len: *len });
            if let Origin::File(p) = old
                && free_grabs
                && crate::grab::is_grab(&p)
            {
                grabs.push((p, m.kind));
            }
        }
    }
    for (p, kind) in grabs {
        // (Not while another board still has it only there.)
        if media.map.values().any(|m| matches!(&m.origin, Origin::File(o) if *o == p)) {
            continue;
        }
        // A picture is in memory; a clip may be playing from the file: it goes next time.
        if kind == MediaKind::Image && std::fs::remove_file(&p).is_ok() {
            continue;
        }
        crate::grab::forget_later(&p);
    }
}

fn with_elmb_extension(p: &Path) -> PathBuf {
    if media::extension_of(p) == project::EXTENSION { p.to_path_buf() } else { p.with_extension(project::EXTENSION) }
}

/// Justified-row layout centered on `anchor`: every item gets the same height,
/// rows wrap so the whole block roughly matches the window's aspect ratio.
/// How far to move the box `min..max` so it (plus `gap` around it) overlaps nothing on
/// the board: the nearest free spot, searched in growing square rings around it.
fn free_spot(board: &mut Board, min: DVec2, max: DVec2, gap: f64) -> DVec2 {
    let size = max - min;
    let step = size.max_element() * 0.25 + gap;
    let free = |board: &mut Board, off: DVec2| board.query_rect(min + off - gap, max + off + gap).is_empty();
    if free(board, DVec2::ZERO) {
        return DVec2::ZERO;
    }
    for ring in 1..=80i32 {
        // Points on this ring, nearest first.
        let mut offs: Vec<DVec2> = Vec::with_capacity(8 * ring as usize);
        for k in -ring..=ring {
            offs.push(DVec2::new(k as f64, -ring as f64) * step); // top row
            offs.push(DVec2::new(k as f64, ring as f64) * step); // bottom row
        }
        for k in (-ring + 1)..ring {
            offs.push(DVec2::new(-ring as f64, k as f64) * step); // left column
            offs.push(DVec2::new(ring as f64, k as f64) * step); // right column
        }
        offs.sort_by(|a, b| a.length_squared().total_cmp(&b.length_squared()));
        if let Some(off) = offs.into_iter().find(|o| free(board, *o)) {
            return off;
        }
    }
    DVec2::ZERO // board is packed this far out: give up and place on top
}

/// Regular grid: about as many columns as rows (a bit wider), equal cells `cell_h` tall
/// (and as wide as the widest item at that height, within 0.6..1.8x), each item fitted
/// and centred in its cell, row by row. The grid is centred on `anchor`.
#[cfg(test)]
fn layout_grid(sizes: &[DVec2], anchor: DVec2, cell_h: f64, gap: f64) -> Vec<(DVec2, DVec2)> {
    layout_grid_at(sizes, anchor - grid_block(sizes, cell_h, gap) * 0.5, cell_h, gap)
}

/// (columns, cell size) of `layout_grid`.
fn grid_cells(sizes: &[DVec2], cell_h: f64) -> (usize, DVec2) {
    let n = sizes.len().max(1);
    let cols = ((n as f64 * 1.3).sqrt().ceil() as usize).clamp(1, n);
    let widest = sizes.iter().map(|s| cell_h * s.x / s.y.max(1.0)).fold(0.0, f64::max);
    (cols, DVec2::new(widest.clamp(cell_h * 0.6, cell_h * 1.8), cell_h))
}

/// Size of the whole grid.
fn grid_block(sizes: &[DVec2], cell_h: f64, gap: f64) -> DVec2 {
    let (cols, cell) = grid_cells(sizes, cell_h);
    let rows = sizes.len().max(1).div_ceil(cols);
    DVec2::new(cols as f64 * (cell.x + gap) - gap, rows as f64 * (cell.y + gap) - gap)
}

/// `layout_grid` with its top-left corner at `origin`.
fn layout_grid_at(sizes: &[DVec2], origin: DVec2, cell_h: f64, gap: f64) -> Vec<(DVec2, DVec2)> {
    let (cols, cell) = grid_cells(sizes, cell_h);
    sizes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let cell_pos = origin + DVec2::new((i % cols) as f64 * (cell.x + gap), (i / cols) as f64 * (cell.y + gap));
            let scale = (cell.x / s.x.max(1.0)).min(cell.y / s.y.max(1.0));
            let size = *s * scale;
            (cell_pos + (cell - size) * 0.5, size)
        })
        .collect()
}

/// Several things at their own (real) sizes, in rows about as wide as the window's shape;
/// each row as tall as its tallest, the rest centred in it. The block is centred on `anchor`.
fn layout_natural(sizes: &[DVec2], anchor: DVec2, gap: f64, aspect: f64) -> Vec<(DVec2, DVec2)> {
    let area: f64 = sizes.iter().map(|s| (s.x + gap) * (s.y + gap)).sum();
    let widest = sizes.iter().map(|s| s.x).fold(0.0, f64::max);
    let target = (area * aspect).sqrt().max(widest);
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut x = 0.0;
    for (i, s) in sizes.iter().enumerate() {
        if x > 0.0 && x + s.x > target {
            rows.push(Vec::new());
            x = 0.0;
        }
        rows.last_mut().unwrap().push(i);
        x += s.x + gap;
    }
    let mut out = vec![(DVec2::ZERO, DVec2::ZERO); sizes.len()];
    let (mut y, mut max_x) = (0.0f64, 0.0f64);
    for row in &rows {
        let h = row.iter().map(|&i| sizes[i].y).fold(0.0, f64::max);
        let mut x = 0.0;
        for &i in row {
            out[i] = (DVec2::new(x, y + (h - sizes[i].y) * 0.5), sizes[i]);
            x += sizes[i].x + gap;
        }
        max_x = max_x.max(x - gap);
        y += h + gap;
    }
    let offset = anchor - DVec2::new(max_x, y - gap) * 0.5;
    out.into_iter().map(|(p, s)| (p + offset, s)).collect()
}

fn layout_rows(sizes: &[DVec2], anchor: DVec2, row_h: f64, gap: f64, aspect: f64) -> Vec<(DVec2, DVec2)> {
    let widths: Vec<f64> = sizes.iter().map(|s| row_h * s.x / s.y.max(1.0)).collect();
    let total: f64 = widths.iter().sum::<f64>() + gap * widths.len() as f64;
    let target = (total * (row_h + gap) * aspect).sqrt().max(row_h * 2.0);

    let mut out = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut max_x) = (0.0f64, 0.0f64, 0.0f64);
    for w in widths {
        if x > 0.0 && x + w > target {
            x = 0.0;
            y += row_h + gap;
        }
        out.push((DVec2::new(x, y), DVec2::new(w, row_h)));
        x += w + gap;
        max_x = max_x.max(x - gap);
    }
    let block = DVec2::new(max_x, y + row_h);
    let offset = anchor - block * 0.5;
    out.into_iter().map(|(p, s)| (p + offset, s)).collect()
}

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn f32(&mut self) -> f32 {
        self.f64() as f32
    }
}

/// "10", "2.5", "0.25": how many times.
fn times(s: f64) -> String {
    if s >= 10.0 { format!("{s:.0}") } else if s >= 1.0 { format!("{s:.1}") } else { format!("{s:.2}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_real_size_several_keep_their_size_and_dont_overlap() {
        let sizes = [DVec2::new(1920.0, 1080.0), DVec2::new(400.0, 300.0), DVec2::new(1080.0, 1920.0), DVec2::new(800.0, 800.0)];
        let out = layout_natural(&sizes, DVec2::new(500.0, 500.0), 24.0, 16.0 / 9.0);
        for (i, (p, s)) in out.iter().enumerate() {
            assert_eq!(*s, sizes[i]);
            for (q, t) in &out[i + 1..] {
                let apart = p.x + s.x <= q.x || q.x + t.x <= p.x || p.y + s.y <= q.y || q.y + t.y <= p.y;
                assert!(apart, "{i} overlaps");
            }
        }
        let min = out.iter().map(|(p, _)| *p).reduce(DVec2::min).unwrap();
        let max = out.iter().map(|(p, s)| *p + *s).reduce(DVec2::max).unwrap();
        assert!(((min + max) * 0.5 - DVec2::new(500.0, 500.0)).length() < 1e-6); // centred
    }

    #[test]
    fn grid_is_regular() {
        let sizes = vec![DVec2::new(1080.0, 1350.0); 10];
        let r = layout_grid(&sizes, DVec2::ZERO, 100.0, 10.0);
        let xs: std::collections::BTreeSet<i64> = r.iter().map(|(p, _)| p.x.round() as i64).collect();
        let ys: std::collections::BTreeSet<i64> = r.iter().map(|(p, _)| p.y.round() as i64).collect();
        assert_eq!((xs.len(), ys.len()), (4, 3)); // 10 items: 4 columns, 3 rows
        assert!(r.iter().all(|(_, s)| (s.y - 100.0).abs() < 1e-6));
    }

    #[test]
    fn free_spot_avoids_items() {
        let mut board = Board::new();
        board.new_item(1, DVec2::new(0.0, 0.0), DVec2::new(100.0, 100.0));
        board.new_item(2, DVec2::new(110.0, 0.0), DVec2::new(100.0, 100.0));
        // Empty space: stays put.
        assert_eq!(free_spot(&mut board, DVec2::new(500.0, 500.0), DVec2::new(550.0, 550.0), 10.0), DVec2::ZERO);
        // On top of the items: moved off them, not far.
        let (min, max) = (DVec2::new(40.0, 20.0), DVec2::new(90.0, 70.0));
        let off = free_spot(&mut board, min, max, 10.0);
        assert!(off != DVec2::ZERO);
        assert!(board.query_rect(min + off - 10.0, max + off + 10.0).is_empty());
        assert!(off.length() < 200.0, "{off:?}");
    }
}

