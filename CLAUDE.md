# ELMNTL Board Online — project context for Claude Code

**This folder (`E:\ELMNTL_WORKS\ONLINEBOARD_EL`) is the ONLINE version**: a separate copy of
ELMNTL Board (local version stays in `E:\ELMNTL_WORKS\BOARD WORKSPACE`, don't touch it from
here). Differences: exe `elmntl-board-online.exe`, window/title/shortcut "ELMNTL Board
Online", own settings folder `%LOCALAPPDATA%\ELMNTL Board Online` (`ffmpeg::app_dir()`:
recent, session, profile, studios, server); heavy caches (ffmpeg, proxies, crops) stay shared
in `%LOCALAPPDATA%\ELMNTL Board` (`ffmpeg::cache_dir()`, content-hashed). `.elmb` files still
open in the local app. dev-run.ps1 / link-dev-build.ps1 / build-portable.ps1 here use the
online names. Everything below that says ELMNTL Board applies to both.

## Online boards (this version only), since v0.5.0
Design + reasons: `docs/superpowers/specs/2026-12-12-board-server-design.md`.
- **ELMNTL Board Server** (`src/server_app.rs`): hosting is its own process, so closing,
  updating or rebuilding the app drops nobody. Same exe with `--server [--tray]`, but run
  from its own copy `<app_dir>\server\ELMNTL Board Server.exe` (refreshed by `launch()`
  when it isn't running, never to an older version). Window + tray icon; closing the window
  frees window and GPU and keeps serving. One per user: `server\server.lock`; other
  processes drop a file `server\show` / `server\quit` (polled every second). Port 47800
  only, never another one; if taken it names the program and retries. Updates itself from
  GitHub when nobody has a board open.
- **One permanent link** `elmntl://<address>/<10-char code>`: `server.json` (app_dir) and
  `studio.json` (boards folder, so choosing the same folder again keeps the link). Only
  "Reset link" changes the code. `online/config.rs` also has `studios.json` (joined) and
  `shared.json` (.elmb path + fingerprint -> board id, for "Open live version").
- **Welcome screen** (`splash.rs` + `shaders/splash.wgsl`, Illia's design): at every launch the
  board is dark and very blurred with a greeting by the PC's clock (5-12 morning, 12-18 day,
  18-23 evening, 23-5 late night). Any key, click or scroll dissolves it in 1.07 s (that press isn't
  passed on; Alt/Ctrl/Shift/Win and Alt+Tab don't count). The blur really shrinks: `SplashGpu`
  makes the two blur strengths around the current one each frame (16-bit textures + dither
  against banding) and egui draws it as its top layer through a wgpu callback. The sharp board
  + HUD only show through below the weakest blur, so nothing ghosts. Steps are capped at 1/30 s
  per frame, so a hitch doesn't make it jump. Test copies show it only with
  `ELMNTL_TEST_SPLASH=<hour>[,<seconds since the press>]` (the second one freezes it).
- **Check for updates**: row in the File menu, button in the server window (`Updater::ask`,
  `ask_label`: the answer shows on the button itself). Found = the update popup opens.
- Server window, boards that aren't shared: **Share again / Archive / trash icon (Delete, `ui::trash_button`)**. Every board
  with files of deleted items (`BoardStatus::unused`), shared ones too, also has **Quick clean**
  (asks first, `Server::clean`). Archive =
  `BoardStore.archived` (hidden under "Archived (n)", never shared; Restore or sharing takes
  it out). Delete asks first, then renames the folder to `.deleted-<random>` (all or nothing:
  a file in use = nothing happens and the window says why) and removes it on a thread;
  leftovers go at the next start. `ELMNTL_TEST_SERVER=archive|delete|clean|clean-now` shows them in test copies.
- **Files go with their items** (Illia: no files inspector; it was removed after 0.6.8). Live
  boards: the file of a deleted item leaves the server `KEEP_DELETED` (10 min) after it
  (`Room::apply`, `clean_deleted`; `ELMNTL_DELETED_AFTER=<s>` in test copies), so undo works.
  Files left over anyway (server restarted in between, boards from before this) go after 7 days
  (`BoardStore::tidy`, `KEEP_UNUSED`) while nobody has the board open, or with Quick clean.
  `FilesGone` tells everyone (who still has the file offers it again on undo; otherwise
  `Board::forget_media` takes it out of undo). Unused files aren't in `Welcome`; if an undo needs
  one, `Room::introduce` tells people who don't know it yet. The app downloads only what items
  use (`want_used`). `.elmb`: a save writes the file anew without deleted files once they are
  > 1 MB and > 10 % of it (`deleted_in_file`, `SaveJob::drop`); they're put aside in the cache
  first (`project::put_aside`), so undo still works.
- `ListFiles` / `CleanFiles` / `Files` / `Cleaned` are only for 0.6.5-0.6.8 apps. New messages or
  fields: add a FEAT bit (`FEATS` in `Hello`/`Welcome`), don't bump `VERSION`: an unknown message
  ends the connection.
- **Crop photos** (Ctrl+drag a side or corner, like Figma; images and GIFs, not clips):
  `Item::crop` = the part that shows (0..1 of the picture), `pos`/`size` are that part's, so
  everything else stays simple. `crop_to` is the math, `tools::CropDrag` the drag (Ctrl can be
  pressed or let go during a corner drag), the cut-off part shows at 25 % meanwhile
  (`build_instances`). Ctrl+C copies the cropped part. Needs `FEAT_CROP` on the server; apps
  without it show the part squeezed, and the server keeps the crop when they move the photo.
- **Eyedropper** (`picker.rs`): hold Alt, click anywhere = the color as hex without # on the clipboard;
  a label by the mouse shows it meanwhile. One pixel is read back from the frame: on the board
  before the HUD is drawn (no selection frames, cursors or dark strip in it), on panels and popups
  after. Ctrl+Alt (AltGr) doesn't count. Test copies don't touch the clipboard.
- **Links in notes** (http://, https://, www.; `notes::links`): bright purple (`LINK_COLOR`) and
  underlined, in the editor too (`ui::note_job`). Only Ctrl+click opens one (`App::link_at`,
  `open_link`, `grab::open_in_browser`: web links only); double-click edits as always. Nothing is
  stored, the text alone decides. `ShellExecuteW` picks the default browser.
- **Preferences** (File menu, `prefs.rs`): General = splash screen, smooth movement
  (`settings.json`; off: `Motion::smooth` false, zoom/glide/fly are there at once). Profile =
  name, colour, cursor (`profile.json`), sent as `proto::Look` in `Hello`/`PeerInfo` and, while
  connected, as `Me` -> `PeerChanged` (`FEAT_LOOKS`; older apps/servers never get them). Cursor
  skins: a square transparent PNG (128 x 128) in `assets/cursors` + a line in `prefs::SKINS`
  (tip position, `tinted` = white parts take the person's colour). Only others see them. Block,
  Cat, Paw and Palochka are Illia's. He dropped pixel, pencil, spark and target (0.6.11/12):
  whoever still has one is shown as the arrow.
- **Editor and finished note look the same to the pixel** (Illia saw the text jump on release).
  Keep it so: `notes::shape` places letters with harfrust like egui (pair spacing: "//", "AV");
  `ui::note_galley` puts the editor's lines where `rasterize` has them; the editor's box is
  `natural_size`, outline outside, font family `note` without hinting; `rasterize` copies egui's
  text blending. When the view rests (`NOTES_REST`) a note's picture is made for exactly the
  pixels on screen and drawn on whole pixels (`note_scale`, `same_scale`); `commit_edit` makes it
  at once. Boxes from older versions (wider) are refitted on load (`box_of_height`), not sent.
- What's moved comes to the front (`Drag::Move` -> `bring_to_front`).
- **Tabs can be dragged** (`ui::tab_strip`, `TabDrag`, `App::move_tab`); the order is in
  session.json. The online bar is beside the File button and the tabs get the room it leaves
  (`App::online_bar`); in a narrow window it goes under the File button.
- `ELMNTL_TEST_DO=sel:7;ctrl:1;press:0,0.5;move:0.5,0.5;up;ctrlclick:0.2,0.1;delete;undo;save` in test copies.
- `src/online/`: `proto.rs` (protocol 3), `store.rs` (a folder per board: `board.json`,
  media, `.parts` = unfinished files, hourly `backups`), `server.rs` (one core thread),
  `client.rs` (`Conn`), `net.rs` (office search over UDP, public address + reachability
  check, who uses a port). Transfers continue where they stopped, checked by blake3.
- `src/app/studio.rs`: a light "lobby" connection per studio (board list + people), join,
  share. `src/app/sync.rs`: one `Online` session per tab (`App.online` / `Doc.online`);
  hidden tabs tick through `in_tab` with `in_background` set. Reconnects for ever (max 15 s
  apart); link reset / not shared / app too old stop it until the studio lists the board
  again. A change counts as safe only after the server's `Saved` (it's on disk); until then
  it stays in `unsaved` and goes on top after a reconnect (`merge_offline`, unit-tested).
  An item whose media can't be sent yet must never look deleted (`send_changes`).
- Live tabs are team copies in `Documents\ELMNTL Board Online\<board>\` (media +
  `team.json`), reopened on launch (`SessionTab.live`). On the server's PC the app reads
  media from the server's folder. Disconnect = offline copy; Push = reconnect + merge.
  The shared .elmb itself stays as it was.
- Item ids are stable and saved in `.elmb`; every app makes new ids in its own range
  `profile.tag << 40` (`board::set_id_tag`). `Board::edits` counts every change (team copies
  save by it), `revision` only undoable steps.
- **Click a person's picture** in the online bar = follow them, like Figma (`app/follow.rs`,
  `App::follow`): fly to what they see (`view_of`, `Motion::fly_to`), then `chase` their view
  every frame (`tick_view`, called instead of `motion.tick`). A 3 px frame in their colour runs
  around the window and the zoom pill becomes "Stop following @name" (`follow_look`,
  `draw_follow_frame`, `draw_bottom`). It ends on that button, their picture again, Esc, any
  click on the board, anything that moves our view (pan, wheel, F, 0: the camera isn't where we
  left it, `Follow::at`), a tab switch, a note editor, or when they leave / the connection
  drops. While following, we send THEIR view on as ours, so two people following each other (or
  a chain) stay put instead of zooming out forever, and nobody sees our cursor (it would
  travel along with their view). Views go out every 33 ms. `Cursor`/`PeerCursor` carry `view` = [centre x, y, width,
  height] in board units, optional, so older apps and servers still work (then only their
  cursor is known: jump there once at our own zoom, no following). Sent again when somebody joins.
- **Illia's boards folder is `D:\ELMNTL BOARD SERVER`** (hard drive; since 2026-12-12, he
  worried about SSD wear). Don't test on it. The old copy in `E:\ELMNTL_WORKS\Board test`
  isn't used any more. Moving again: `scripts\move-boards.ps1 -To <folder>` (run it in his
  own terminal; ~3 s downtime, same link, goes back to the old folder if anything fails).
  Measured: the server writes ~0.4 MB a minute while people work.
- Logs: `<app_dir>\logs\app.log` + `server.log` (`logfile.rs`, 2 MB + one old, no codes).
- **Testing with real copies:** `ELMNTL_DATA_DIR=<dir>` (own settings, caches, documents;
  listens on 127.0.0.1 only, no focus stealing, no update/public checks), `ELMNTL_PORT`,
  `ELMNTL_TEST_JOIN/SHARE/OPEN/ADD/NOTES/MENU` (see `studio::test_hooks`). Never test on
  the real data folders or port.
- Windows Firewall asks once when the server first starts (Allow). Illia's router forwards
  47800 to his PC.
- **App updates (GitHub)**: public repo `contactilliahowl-lang/elmntl-board-online` (Illia
  chose public on 2026-12-11). `src/update.rs`: checks
  `releases/latest` a few s after start + every 6 h (curl, no token), "Update to Vx" lilac
  pill left of the version (bottom right) -> downloads `ELMNTL-Board-Online-win64.zip`,
  unpacks (tar), renames the running exe to `.old`, copies the new one in, restarts via the
  normal quit flow (`update::RESTART`, main.rs `restart_if_asked`). Off in dev builds
  (exe under `target\`) unless `ELMNTL_UPDATE_TEST=1`. Publish: `scripts\release.ps1
  -Version X.Y.Z -Notes "..."` (bumps Cargo.toml, build-portable -NoOpen, commit+tag+push,
  `gh release create`). Teammates install the zip once; updates come through the app.
- Installing looks once more for the newest release first (`newest`), so a version found
  minutes ago is never a step in between. The zip comes from the website's link (the API's
  link fails once the 60 calls an hour are used). Don't test updates in a loop: GitHub then
  refuses this address for a while.
- **Update popup**: checks every 10 min (`CHECK_EVERY`); a found version opens a modal
  "Update to Vx" (Update now / Later = ask again in 1 h, `ui::draw_update_popup`), progress
  bar while downloading, then restart. `ELMNTL_FAKE_VERSION=0.4.0` makes a copy think it's
  older (test the popup; use a copy outside target\ with `ELMNTL_UPDATE_TEST=1` if needed).
- **Installer**: `src/bin/setup.rs` (bin `elmntl-online-setup`) + `src/install.rs`.
  build-portable appends the zip to the setup exe ([zip][u64 len]["ELMSETUP"]) ->
  `dist\ELMNTL-Board-Online-Setup.exe` (uploaded with the zip by release.ps1). Installs per
  user into `%LOCALAPPDATA%\Programs\ELMNTL Board Online` (no admin), Start menu + Desktop
  shortcuts, HKCU Uninstall key `ELMNTLBoardOnline` (Settings > Apps); uninstall runs
  `exe --uninstall` (keeps boards). The app updates DisplayVersion on launch when installed.
  `ELMNTL_SETUP_TEST_DIR=<dir>` = unpack only (for checks: this session's %LOCALAPPDATA%/HKCU
  are virtualized, so real installs must be tested by Illia).

Infinite-canvas board app built for Illia (creative director of
ELMNTL WORKS, a design studio doing esports/broadcast visuals). Main use: boards
with **many videos playing at once** (20–50 FHD clips), images, GIFs and notes, live with the
team, and sending a board to teammates as **one `.elmb` file**.

In anything public (README, release notes, app texts) don't call it a moodboard or reference
app (Illia's request). He wants the README almost empty: name, "online studio tool, in
development", download links.

Illia is a designer, not a Rust developer: explain changes in plain words, keep answers
short, and give him something he can run. He tests on his own PC and reports back with
screenshots.

## Machines
- Main: Windows 11 PC, RTX 5090, 4 monitors. Also a MacBook (secondary).
- Project folder on his PC: `E:\ELMNTL_WORKS\BOARD WORKSPACE` (the name has a space:
  keep paths quoted in scripts). The old `E:\ELMNTL_WORKS\ELMNTL-Board-v0.2.1` copy is
  outdated; ignore it.

## Build & run (direct workflow, since v0.3.2)
- **After every change:** `scripts\dev-run.ps1` (add `-Test` to also run tests):
  `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dev-run.ps1 -Test`
  It closes the running app (Windows locks the exe), runs `cargo build --release` with the
  right toolchain, makes sure `target\release\ffmpeg\ffmpeg.exe` exists, and starts
  `target\release\elmntl-board.exe`. Always do this for Illia after a change.
  Closing is **graceful** (`CloseMainWindow` = like the X button), so unsaved boards get
  the Save / Don't Save / Cancel dialog; it waits 90 s, then stops with an error instead
  of killing (tell Illia to save/close). `-Force` kills without asking: never use it while
  he might have unsaved work (a force-kill once closed his open board).
- Desktop + Start Menu "ELMNTL Board" shortcuts and the `.elmb` association point straight
  at `target\release\elmntl-board.exe` (icon from `assets\icon.ico`). Set by
  `scripts\link-dev-build.ps1`; re-run it if the project folder moves.
- **Toolchain:** GNU (`stable-x86_64-pc-windows-gnu`) unless VS C++ Build Tools are present
  (vswhere finds VC tools → MSVC). His PC: vswhere exists but no VC tools → GNU. GNU needs
  `dlltool.exe` + `as.exe` from `%LOCALAPPDATA%\ELMNTL Board build tools\binutils` on PATH
  (dev-run.ps1 adds it). No `windres` there, so the exe icon isn't embedded on GNU builds
  ("could not embed icon" warning, harmless: window icon is set at runtime).
- `Build and Install.bat` → `scripts/build-portable.ps1`: now **only** builds the portable
  zip for teammates (`dist\ELMNTL-Board-win64.zip`) and opens it in Explorer. It no longer
  installs to `%LOCALAPPDATA%\Programs\ELMNTL Board` or touches shortcuts (that old install
  folder may still exist; unused).
- Tests: `cargo test` (file format round-trip/append/crash recovery, ffmpeg probe parser,
  note layout incl. Cyrillic, editor (egui) and note (ab_glyph) measure Rubik the same,
  recent-boards list, session file, SVG icon rasterizer, grab link/helper-command parsing,
  download grid/free-spot placement, crop cut length (needs `target
eleasefmpeg`).
  `cargo test -- --ignored helper_answers_ping` talks to the real ELMNTL Grab helper.
- `RUST_LOG=elmntl_board=debug` logs fps once a second while drawing, plus a per-stage
  timing breakdown for frames > 150 ms. Hovering the zoom pill (bottom centre) shows fps,
  the slowest frame and the item count.
- Visual check without touching his desktop: capture only the app window with Win32
  `PrintWindow(hwnd, dc, 3)` from PowerShell (System.Drawing) and look at the PNG. Posted
  mouse messages (PostMessage WM_LBUTTONDOWN) do NOT reach egui, so menus can't be opened
  that way; ask him to click instead.
- Testing note: don't drive his desktop with computer use while he's working on it (it
  hides his other windows); he stopped it once. Ask first, or verify via logs and tell him
  exactly what to click.

## Stack
Rust 2024 · winit 0.30 · wgpu 30 · egui/egui-wgpu/egui-winit 0.38 · rstar (R-tree) ·
image · ab_glyph (Rubik font from assets/fonts) · arboard · rfd · blake3 (`pure`) ·
serde_json. **ffmpeg is used as an external executable, not linked.**

## Code map (src/)
- `app.rs` — App state, window events, per-frame loop (120 fps cap), video LOD
  (`update_videos`), notes render/edit, import, save/open, unsaved-changes dialog
  (`ask_unsaved`), stress tests (no keys).
- `tools.rs` — mouse/keyboard: pan, zoom, select, move, scale, double-click on notes,
  shortcuts.
- `recent.rs` — Recent boards list (`%LOCALAPPDATA%\ELMNTL Board\recent.json`, last 10).
- `session.rs` — "continue where you left off": `session.json` in the same folder lists the
  boards open in tabs (path + camera x/y/zoom) and the active tab.
- `board.rs` — items (draw order = Vec order), R-tree, snapshot undo/redo, `revision`
  for dirty tracking. Media id 0 = solid items, `u64::MAX` = notes.
- `camera.rs` — f64 world coords; screen positions computed on CPU (no far-away jitter).
- `media.rs` — background image/GIF decode, EXIF rotation, mipmaps, media store, `Origin`
  (where original bytes live, needed for saving).
- `video.rs` — tiers, `DecodeSession` (ffmpeg process per clip streaming raw RGBA),
  background prep (probe + poster) and proxy jobs, seeking for paused frames.
- `ffmpeg.rs` — find ffmpeg (next to exe, `ffmpeg/` subfolder, macOS bundle, cache,
  Homebrew, PATH) or download it with curl/tar (Windows) / curl+unzip (mac); probe by
  parsing `ffmpeg -i` stderr (no ffprobe — mac downloads lack it); posters; proxies.
- `notes.rs` — note text layout + rasterization to textures (with backdrop), raster worker.
- `project.rs` — `.elmb` format.
- `render.rs` + `shaders/` — dot-grid + instanced textured quads.
- `ui.rs` — egui HUD (v0.4 design): File panel top-left (grows into the menu with recent
  boards), tabs container top-right, Pause all / Play all bottom-left, bottom darkening strip, zoom pill bottom-centre, notification area
  (plain lilac text: status messages + background work + download progress) above it, version + logo
  bottom-right; help, playback bar, note editor, overlays. `glass()` = frosted panel.
- `blur.rs` + `shaders/blur.wgsl` — frosted glass: after the canvas pass the surface is
  blurred (dual Kawase, 1/2..1/16 then back to 1/4 size) into a texture registered with
  egui; panels draw it with UV = their screen rect, then their translucent tint. Needs a
  non-sRGB surface with TEXTURE_BINDING (`Gpu::can_blur`); otherwise panels get a dark
  plain fill.
- `draw.rs` — pen and eraser (see Storyboarding).
- `crop.rs` — crop editor ("Crop" button on a selected clip): `CropEditor` = popup state
  (in/out range, playhead, own preview `DecodeSession` at 720p from the original, exact
  frames via `spawn_seek` when paused, 10 strip thumbnails from the 360p proxy on a
  thread, preview speed, keep-sound flag); `CutJob` runs `ffmpeg::cut_clip` (re-encode,
  libx264 crf 16 -> mpeg4 fallback, `-progress` parsed) into
  `%LOCALAPPDATA%\ELMNTL Board\crops\<name> a-b.mp4`; `App::add_clip_beside` puts the
  result right of the original (same height, `free_spot`, fades in). The popup itself is
  `ui::draw_crop` (egui `Modal`; Esc / x closes, backdrop click doesn't; Space = play).
  While it's open the canvas gets no clicks/keys/wheel. `ELMNTL_OPEN_CROP=1` env var
  opens it on the first ready clip (for window-capture checks without clicking).
- `grab_setup.rs` - the app's own download tools, so **the extension isn't needed** (Windows):
  8 s after the start (or at the first link) Python embeddable + pip (both pinned by blake3),
  yt-dlp and gallery-dl go into `<app_dir>\grab\python` (~60 MB, ~20 s; built in `setup-<pid>`,
  renamed when complete; links wait meanwhile). `grab.rs` uses these first and the extension's
  helper only if the setup fails; tools that don't run are thrown away and fetched again. That
  Python ignores PYTHON* variables (`._pth`), so grab_host.py always runs `PY` (`-X utf8`).
  `ELMNTL_FFMPEG` = the app's ffmpeg. Login-only posts still need a Zen/Firefox login there
  or the extension. Test: `cargo test -- --ignored sets_up` (downloads them).
- `inbox.rs` - the extension's "send to board" arrow (Behance): the helper's action `board`
  writes `<app_dir>\inbox\job-<id>.json`; the app takes the file within 0.4 s (= the answer)
  and downloads with its own helper onto the showing board (`Grabber::start_picked`). Nobody
  took it in 3 s: the helper starts the exe named in `inbox\app.json` (the installed app).
- `extension/` - source of ELMNTL-Grab-Chrome.zip without the helper: zip it with
  `assets/grab/grab_host.py` added to "1 - Helper (install first)".
- `grab.rs` — download from socials: starts the ELMNTL Grab helper (`grab_host.py`, found
  via its native-messaging manifest in `%LOCALAPPDATA%\ELMNTL Grab`, the .bat unwrapped to
  run python directly) and speaks its protocol (4-byte LE length + JSON on stdin/stdout:
  `download` / `cancel` / `ping`; replies `status`/`progress`/`done`/`error`). Files land in
  `Downloads\ELMNTL Grabs\<site>` and are imported onto the board that asked.
  `installed()` = helper found; if not, the File menu shows "Download Chrome extension"
  (`DOWNLOAD` = the zip on the `grab-v1.5.3` release: replace the file there, keep its name).
  `assets/grab/grab_host.py` is the helper's source (raise its VERSION with every change):
  it's built into the app, which replaces an older installed one at start (`update_helper`),
  so fixes reach everyone. Put it in the zip on GitHub too. Helper rules: each download works
  in its own `.grab-tmp-*` folder and finished files are moved out (never overwrite: a clip
  may be open on a board); gallery-dl with the login, then without, then the site's public
  list (Instagram, X), then yt-dlp; if all fail the engines are updated once (max. every 2
  days) and it tries again; 2 downloads at a time. `ELMNTL_GRAB_DIR` = a test helper.
- `theme.rs` — the HUD look from Illia's Figma design: colour constants, fonts (Rubik
  everywhere; family `note` for the note editor), egui visuals, gradient helpers, and a tiny SVG rasterizer (absolute M/L/H/V/Z
  paths only) for `assets/ui/logo.svg` and `assets/ui/tab-x.svg`.
- `build.rs` — embeds the Windows manifest (crate `embed-manifest`, pure Rust, works on GNU;
  needed for Common Controls v6 = TaskDialog with custom buttons; without it the exe won't
  start) and tries to embed the icon (winresource).

## Key design decisions (keep these)
- **Video LOD:** tier per clip from on-screen height: poster <48px, 180p proxy, 360p proxy,
  "1080p" original (>420px, HW decode), "max" original up to 4K (>1300px). Budgets: 6
  full-res total, 2 max, 12 clips decoding originals while waiting for proxies. 0.75×
  hysteresis on the way down; old tier keeps showing until the new one has a frame.
- Proxies (180p+360p, GOP 15, libx264 → mpeg4 fallback) cached by blake3 hash in
  `%LOCALAPPDATA%\ELMNTL Board\proxies`. A running clip switches to its proxy once ready.
- **Decoder processes start and stop on background threads** (doing it on the UI thread
  caused zoom hitches on Windows). Decoders: `-threads 1` for proxies, `-hwaccel auto` for
  originals.
- **`.elmb`:** header `ELMBOARD` + media blobs (original bytes) + JSON + 32-byte footer.
  Save appends (only new blobs + JSON); "Save a copy" writes compact. Loader falls back to
  the last intact footer after a crash. Videos inside a board are extracted once to the
  cache (by hash) for playback. Notes are stored as text in the JSON.
- **Notes:** rasterized to textures and scaled like images (no re-layout flicker);
  re-rendered sharper in power-of-two steps when zoomed in. The editor is an egui TextEdit
  using egui's own text measurement (no wrapping) and the same font/size/backdrop, so
  nothing jumps on commit. ab_glyph `PxScale` = full font height, egui size = em size →
  `notes::px_scale` converts. Backdrop alpha is converted because egui blends in gamma
  space and the canvas in linear space. Note font = Rubik (was Ubuntu Light until the
  redesign); on open, each note's box is refitted to the current layout (height kept),
  so boards from older versions don't show squashed text.
- **HUD design source:** Figma file `H6KgQoUQRRuB4LE4ViWQe3` ("ELMNTL Board"; "Base
  workspace" frame 1:9; components: Button 1:141, Tab 1:302, Downloading media card
  14:105 (Default/hover/Downloading), Downloading strip 14:187 (Default/Variant2 =
  purple), zoom pill 14:233 (Default/Hover)). v0.4 redesign: floating frosted-glass panels
  with rounded corners (File panel 10, tabs container 25, download card 20, buttons/tabs
  10), translucent tints from the design over the real blur (`theme::FILE_PANEL` etc.).
  Tab variants (Figma, redone by Illia): "active" (showing board) = gradient to #2e313b,
  grey x; "default" = flat dark, white x. Colours: white #d7d7d7, grey #82878c, darker
  grey #434950, lilac #c2bcff (canvas selection/handles, notifications), canvas #0d0d0d.
  Bottom darkening strip (181 px) always on; while downloading its purple variant fades
  in (0.6 s in, 0.9 s out) and breathes while on (2.5 s cycle, 55..100 %, `BREATH_SECS`).
  The "Download media from socials" card was removed (Illia): downloads start with
  Ctrl+V of a link; progress shows in the notification area; Esc with nothing selected
  cancels them.
  Downloaded media appear one by one: hidden until their picture/first frame is ready,
  then fade 0 -> 100 % in 350 ms, each 120 ms after the previous (`update_fades`,
  `fade_alpha`; not selected after import, so no box around them while fading).
  Several files from one download go in a regular grid (`layout_grid`: equal cells,
  ~sqrt(1.3 n) columns, each item fitted and centred in its cell). Videos are placed
  as 16:9 before their shape is known, so when `fix_aspect` learns it, `repack_grids`
  lays the grid out again from the same top-left (skipped if the user moved an item;
  watched for 60 s).
  They never cover what's on the board: `import_files_beside` shifts the batch to the
  nearest free spot around the view centre (`free_spot`: square rings, R-tree queries,
  24 px gap); dropped/pasted files still land on the cursor as before. Fonts are embedded from
  `assets/fonts/`: only Rubik (open licence). Never put the studio's licensed fonts in
  this repo: it's public.
- **Tabs (several boards open):** the showing tab's state lives directly in `App`
  (`board`, `camera`, `selection`, `tool`, `current_file`, `untitled`, `saved_revision`,
  `save_rx`, `last_autosave`, `note_tex`), so all drawing/tool code is unchanged; other tabs
  are parked `Doc`s in `App::tabs` (the showing slot is `None`) and `swap_active` swaps the
  fields on switch. Media of all tabs share one `MediaStore` (unique ids) tagged with
  `Media::owner` = tab id (`MediaStore::owner` = showing tab), so loader/proxy results
  always find their media; `fix_aspect` runs on every tab's board. Hidden tabs' clips stop
  decoding automatically (not visible → Poster tier). `reset_board` frees only the showing
  tab's media. Pause all / video counts only touch the showing tab. Note renders asked
  for by another tab are ignored (`note_pending` is cleared on switch).
  **Only boards with a file have a tab** (Illia's request): the untitled board you start
  with (or get from New) shows no tab and no separator ("no project" state); its tab
  appears once it's saved, and opening a file into a blank untitled board reuses it. The
  untitled board is always the showing one (never parked): leaving it with content
  (switch tab, New, Open) asks Save / Don't Save / Cancel (`AfterAsk::SwitchTo/NewBoard/
  Open`); leaving it empty just drops it. So parked tabs always have a file.
  Open / Recent / dropped boards open in a **new tab**; a board that's already open just
  gets switched to. Closing a tab asks Save / Don't Save / Cancel if dirty; a tab that
  isn't showing is closed (and saved) without switching to it (`with_parked` swaps its
  state in temporarily). Closing the last tab leaves the empty untitled board. Quitting
  asks for each dirty board in turn (hidden tabs by name, `QuitParked`), waits for
  background saves, Cancel keeps the app open (`request_quit`, `quit_answered`).
- **Session restore (like Chrome/Figma):** on launch `restore_session` reopens the boards
  from `session.json` in their tabs, puts each camera back, re-selects the active tab, and
  keeps the Recent order unchanged; missing files are skipped. The file is written on quit
  (exact views, after all Save questions) and whenever the set of open files or the active
  tab changes (`maybe_store_session`), so a crash still reopens the right boards. Only
  boards with a file are remembered (the untitled board gets the Save question on quit).
  Files passed on the command line open after the restored ones. **Tab switch transition:**
  clicking a tab / Ctrl+Tab darkens the board (black 55 %, 120 ms), switches, lightens
  (220 ms) (`switch_tab_animated`, `update_tab_fade` early in the frame, overlay painted
  first in egui's background layer). **HUD hovers** all fade over 150 ms (`ui::hover_t`).
  The File button is always drawn; the open menu (fades 180 ms) draws an identical
  glass button on top, so the button never blinks. **Autosave:** boards with a
  file (never the untitled one) save themselves 5 min after their last save if dirty
  (`AUTOSAVE_EVERY`, `maybe_autosave`), hidden tabs too (via `with_parked`); skipped while
  a note is being typed or something is being dragged; message "Autosaved <name>". Autosaves of hidden tabs finish in the
  background (`pump_parked_saves`). Tabs scroll with the mouse wheel when they don't
  fit; the last two visible tabs fade (56 % / 20 %) when more are hidden, as in the design.
- Two render passes: canvas into an **sRGB view**, egui into the plain (non-sRGB) surface
  view (egui wants non-sRGB).
- No C/C++ build dependencies (so the GNU toolchain works without Visual Studio). Don't
  add crates that need cc/cmake on Windows (that's why ffmpeg-sidecar was removed).
- **Frame cap 120 fps** (`MAX_FPS`): `frame()` skips a redraw that comes too soon and sets
  `redraw_deferred`; `about_to_wait` uses `ControlFlow::WaitUntil` for the next slot.
  Present mode stays AutoVsync (his monitor is 180 Hz, so pacing alternates 1-2 vsyncs).
- **Unsaved changes:** closing a tab or the app goes through
  `ask_unsaved(AfterAsk::CloseTab | Quit)`: "Save / Don't Save / Cancel" (rfd `AsyncMessageDialog`, custom
  buttons) on its **own thread**, answer polled each frame, quit via `exit_requested` in
  main.rs. A dialog shown on the render thread stays *invisible* (Windows shows dialogs only
  when the thread's queue goes idle; the redraw loop never lets it). File dialogs use
  `set_parent(window)` so the board is disabled while they're open.
- **Double-click on a note = edit**, opened on mouse *release* (`edit_on_release`). Opening
  on the press made the release count as a click outside the brand-new editor, so egui
  (`SurrenderFocusOn::Clicks`) dropped focus and the editor closed. Backup: the editor
  re-requests focus for its first 3 frames (`NoteEdit::focus_frames`). Double-click on
  empty board does nothing (T is the only way to create a note).

## Gotchas learned the hard way
- PowerShell scripts must be **ASCII-only, UTF-8 with BOM, CRLF** — Windows PowerShell 5
  misreads UTF-8 without BOM (an em dash broke the script).
- egui `Area`s size themselves from the previous frame → call `ui.set_max_width(...)`
  so text editors/status messages can grow instead of wrapping.
- egui 0.38: `Id::new` is deprecated (use `Id::unique`), `TextEdit::frame` takes a `Frame`,
  `Margin` uses i8, textures delta must be drained (`TexturesDelta` panics if dropped).
- wgpu 30: `queue.present(frame)`, `CurrentSurfaceTexture` enum, `Option<&BindGroupLayout>`
  in pipeline layouts, `immediate_size`, `multiview_mask`.
- Shortcuts use physical key codes (work with the Ukrainian layout).
- Unsigned app → SmartScreen "More info → Run anyway".

## Storyboarding (from 0.6.16)
- Agreed order with Illia: 1) note colours + frames (done), 2) drawing (done, 0.6.18),
  3) duplicate / present / export PNG + PDF; later an animatic.
- **Drawing** (`src/draw.rs`): Pen (B) and Eraser (E) in the tool strip (`ToolState::pen`).
  Each press-to-release = one item: a solid item with `Item::stroke` (points relative to its box
  as u16, width relative to box w + h, so scaling scales it) and `color` = ink (linear). The line
  so far shows while the button is held (`Drag::Draw`, `App::live_stroke`); on release it's
  simplified (RDP, 0.25 px at the drawing zoom: nothing jumps) and pushed. Drawn by the GPU as
  round-ended pieces (`render::Seg`, `shaders/stroke.wgsl`, `BatchKey::Segs`, interleaved with
  the quads in draw order; points < 0.75 px apart on screen are skipped). 400 lines of 400
  points on screen: 120 fps. Ctrl+scroll = size (`Prefs::pen_size`, `eraser_size`; Illia:
  plain scroll keeps zooming), Shift = straight line, Alt+click picks the pen colour, colour row beside the strip
  (`ui::draw_pen_colors`, own colour = colour wheel popup), circle cursor (`draw_pen_cursor`).
  Clicks hit a line only near it (`Board::hit_test` tol 4 px); selected lines drag by their
  whole box. The eraser removes whole strokes (one undo step per drag). Mouse only (no pressure).
  Live: `FEAT_DRAW`; no pen when the server lacks it (`Online::can_draw`); the server never
  sends strokes to apps without it (`send_remote`, `without_strokes`: they'd show frames) and
  keeps the line when such an app moves one. Older apps opening an `.elmb` with lines show
  them as coloured rectangles. Test steps: `pen:draw|erase|off`, `size:`, `ink:<hex>`,
  `shift:1`, `scribble:<n>`.
- `src/frames.rs`: a frame = solid-colour item (`Item::is_frame`), white 1920 x 1080, so files,
  live boards and older versions know it. Frames always stay below the rest
  (`Board::bring_to_front` / `send_to_back`). What lies on one is found by place
  (`with_contents`) and moves, scales, copies and deletes with it. Numbers = reading order.
- `ui::draw_tools` = strip on the left (its button opens it, `Prefs::tools`). R = frame tool,
  Shift+click = several, V / Esc = back. A box selects a frame only when it's all inside;
  Ctrl+drag starts a box on a frame.
- Note colours: circles above selected notes or the one being typed (`ui::draw_note_colors`,
  `notes::COLORS`). Stored in `Note::color` with alpha 254 = "solid backdrop in this colour,
  ink black or white" (`notes::look`), so no new field in files or the protocol; 0.6.15 and
  older show letters in that colour.
- Test copies with ELMNTL_TEST_DO ignore the real mouse and keyboard.

## Controls (current)
Scroll = zoom to cursor (eased: `tools::Motion` glides to the target zoom, log-space,
~70 ms; trackpad pinch / Ctrl+scroll stay direct) · a thrown pan (middle/right/Space drag
released while moving) glides on and slows down (`Motion::glide`, any click stops it) · middle/right drag or Space+drag = pan · click/shift/box select ·
sides and corners of the selection = scale, ratio kept (`tools::box_handle`) · Ctrl+drag a side or corner of a photo = crop · Ctrl+V = paste image/files/text (text → note; a single link →
download it) · Ctrl+C = copy the selected image (top one if several) at full original
size with transparency (`copy_selection`: original bytes -> `media::decode_full` on a
thread -> arboard, which writes PNG + DIBv5 on Windows; a note copies its text; clips
can't) · T = new note or
edit selected note · Enter or double-click = edit a note · Esc/click away = finish note ·
P = play/pause selected clips · Shift+P = all · ←/→ = frame step · Shift+←/→ = ±1 s ·
Home = start · Ctrl+S / Ctrl+Shift+S = save / save a copy · Ctrl+O / Ctrl+N · Ctrl+Z/Y ·
Ctrl+A/D · Delete · ] [ = front/back · F = fit · 0 = 100% · B = pen · E = eraser · F1 = help.
(F7/F8/F9 stress tests were unbound: Illia has F-keys bound to other apps; the
`stress_*` functions remain in app.rs.)
Selected clip's control bar: play/pause · frame step · timeline · speed (1 / 0.5 /
0.25 / 0.1x; per clip, saved in the board as `speed` on the media record; `VideoState::
set_speed` keeps the moment, decoders pace at fps x speed). "Crop" button on the clip's
top-right corner opens the crop editor (only play/pause, sound on/off for the new clip,
preview speed; the board never plays sound). Clicking or dragging the
timeline pauses at that frame and it **stays paused on release** (Illia's request; Shift+←/→
jumps still keep a playing clip playing).
Top left: **File** panel (New project · Open file · Save file · Save a copy · recent
boards, folder right-aligned). Top right: board tabs (click = switch, dot = unsaved, x or
middle-click = close → asks to save; Ctrl+W close, Ctrl+Tab / Ctrl+Shift+Tab or
Ctrl+PgDn/PgUp switch). Bottom left: Pause all/Play all when there are clips. Downloads: Ctrl+V a post link (more links queue up; progress in the notification area;
Esc with nothing selected = cancel). Bottom centre: zoom pill (fixed width,
click = fit, hover = items/fps), status messages in the lilac notification box above it.
Bottom right: version + logo. Help is F1 only.
Closing a tab or the app with unsaved changes asks Save / Don't Save / Cancel.

## Status / history
- v0.1 canvas + images · v0.2 video, proxies, `.elmb`, installer config ·
  v0.2.1 one-click Windows build script · v0.3 playback controls (pause all, timeline
  scrub, frame step), notes, async decoders · v0.3.1 notes: removed double-click, editor
  frame is the selection box, backdrop on finished notes · v0.3.2 project moved to
  `BOARD WORKSPACE`, direct build workflow (dev-run.ps1, shortcuts → target\release),
  double-click edits notes (fixed focus bug), Save/Don't Save/Cancel dialog (the old
  close prompt was invisible), Recent boards menu, 120 fps cap, version/zoom/items moved
  bottom-left and fps bottom-right, timeline scrub stays paused on release, dev-run
  closes the app gracefully; then the HUD was redone from his Figma design (File menu,
  board tab, logo + version, zoom pill, Rubik font, lilac accent, #0d0d0d canvas), then real tabs: several boards open at once; no tab until a board has a file; zoom pill
at 140 % (fixed width, sized for "6400 %"); session restore on launch; Rubik notes.
  Then the v0.4 HUD redesign (frosted glass, layout above) + download from socials via the
  ELMNTL Grab helper (Paste pill / Ctrl+V of a link).
- Illia's feedback on v0.3: works well; slight freeze when zooming far out/in across many
  clips (async decoder fix shipped in 0.3 — confirm with him).

## Known limitations / ideas not done yet
- macOS: double-clicking an `.elmb` launches the app but doesn't open the board (winit has
  no open-file event); Cmd+O / drag works. Mac build untested.
- Audio is not played.
- Zero-copy GPU video decode not implemented (frames go GPU→CPU→GPU); fine with proxies.
- Double-clicking an `.elmb` while the app is running starts a second app window instead
  of opening a tab in the running one (no single-instance handoff yet).
- (Outdated since 0.6: see `grab_setup.rs`.) Download from socials needs the ELMNTL Grab helper installed (it comes with the
  extension); teammates without it get a message. Logins (Instagram, X...) come from his
  Zen profile cookies (`browser: "zen"`), not Helium (yt-dlp can't read Helium's); if he's
  logged out there, login-only posts fail with the helper's login hint. Quality is always
  "full" (the extension's half option isn't offered). Quitting during a download stops it.
- Possible next features he mentioned earlier: PSD export.
