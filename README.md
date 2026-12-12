# ELMNTL Board

Infinite moodboard for images, GIFs and lots of videos playing at once — saved as one
`.elmb` file you can send to your mates.
Rust: winit (window), wgpu (GPU: DX12/Vulkan on Windows, Metal on Mac), egui (UI), ffmpeg (video).

## Download

| | Direct download |
|---|---|
| **ELMNTL Board Online** (Windows app) | [**Download installer**](https://github.com/contactilliahowl-lang/elmntl-board-online/releases/latest/download/ELMNTL-Board-Online-Setup.exe) · [portable zip](https://github.com/contactilliahowl-lang/elmntl-board-online/releases/latest/download/ELMNTL-Board-Online-win64.zip) |
| **ELMNTL Grab** (Chrome extension: download media from X, Instagram, YouTube, Behance...) | [**Download extension**](https://github.com/contactilliahowl-lang/elmntl-board-online/releases/download/grab-v1.5.3/ELMNTL-Grab-Chrome.zip) · [how to install](https://github.com/contactilliahowl-lang/elmntl-board-online/releases/tag/grab-v1.5.3) |

Pasting post links straight onto a board (Ctrl+V) works without the extension. The extension
adds buttons in the browser: download, half size, and on Behance "send to board".

## Status

| Phase | What | Status |
|---|---|---|
| 0 | Project, window, GPU | ✅ |
| 1 | Infinite canvas: pan/zoom, dot grid, select/move/scale, undo/redo | ✅ |
| 2 | PNG / JPG / WebP / BMP / animated GIF, drag-drop, paste, background loading, mipmaps | ✅ |
| 3 | Video (MP4/MOV/WebM/MKV) with autoplay in view + quality tiers + proxies | ✅ |
| 4 | Stress test: 50 FHD clips (F7) + live stats | ✅ |
| 5 | `.elmb` single-file save/open (append saves, autosave, crash recovery) | ✅ |
| 6 | UI: toolbar, shortcuts panel, drop overlay, pause badges, window/exe icon | ✅ |
| 7 | Installer config (Windows NSIS / macOS DMG), `.elmb` file association, bundled ffmpeg | ✅ |
| 0.3 | Video playback controls: pause/play all, timeline scrubbing, frame stepping | ✅ |
| 0.3 | Notes: text objects that scale smoothly, edit in place, Cyrillic support | ✅ |
| 0.3 | No more hitches when zooming across many clips (decoders start/stop off the UI thread) | ✅ |

## Install on Windows (one double-click)

Double-click **`Build and Install.bat`** in this folder. It:

1. installs Rust if needed (GNU toolchain — **no Visual Studio required**),
2. builds the app (first time a few minutes, after that about a minute),
3. downloads ffmpeg once and bundles it,
4. installs to `%LOCALAPPDATA%\Programs\ELMNTL Board` (no admin),
5. adds **Desktop + Start Menu shortcuts** and makes `.elmb` files open with the app,
6. creates **`dist\ELMNTL-Board-win64.zip`** — a portable copy for your mates: unzip,
   double-click `ELMNTL Board.exe`, nothing else to install.

Run it again any time you get a new version of the code — it updates the installed app.
If SmartScreen warns about an unknown app: More info → Run anyway (it isn't code-signed).

## Run from source (developers)

`cargo run --release` in this folder. ffmpeg is found next to the app, on PATH or in Homebrew,
or downloaded once on first launch (status shows in the toolbar).

## Make an installer (optional)

- **Windows:** `powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1`
  → NSIS setup .exe in `dist\` (needs Visual Studio Build Tools).
- **macOS:** `sh scripts/build-installer.sh` → `dist/ELMNTL Board_*.dmg`.
  Unsigned apps: first launch needs right-click → Open. On macOS, double-clicking an `.elmb`
  launches the app but doesn't open the board yet — use Cmd+O or drag the file onto the window.

## Controls

| Action | Input |
|---|---|
| Zoom | Mouse wheel (to cursor) · pinch · Ctrl/Cmd + trackpad scroll |
| Pan | Middle-drag · Right-drag · Space + drag · trackpad two-finger scroll |
| Select | Click · Shift+click add/remove · drag on empty space for box select |
| Move / Scale | Drag selection · drag a corner handle |
| Add media | Drop files/folders · Ctrl/Cmd+V (image, copied files, paths) · Ctrl/Cmd+O |
| Save / Save a copy | Ctrl/Cmd+S · Ctrl/Cmd+Shift+S |
| New board | Ctrl/Cmd+N |
| Pause / play selected videos · all videos | P · Shift+P (or the Pause all / Play all button) |
| Step one frame (selected video) | Left / Right |
| Jump 1 s / back to start | Shift+Left / Right · Home |
| Scrub | drag the timeline under the selected clip |
| New note | T · or paste text with Ctrl/Cmd+V |
| Edit note | Select it, then T or Enter (Esc or click away to finish) |
| Undo / Redo | Ctrl/Cmd+Z · Ctrl/Cmd+Shift+Z or Ctrl+Y |
| Select all / Duplicate / Delete | Ctrl/Cmd+A · Ctrl/Cmd+D · Delete |
| Front / back | `]` / `[` |
| Fit all (or selection) / 100% | F / 0 |
| Shortcuts panel | F1 or the `?` button |
| Stress tests | F7 = 50 FHD clips · F8 = 100 images · F9 = 10,000 items |

Shortcuts use physical key positions, so they work with the Ukrainian layout active.

## How video stays fast

Each clip picks a quality tier from how big it is on screen, every frame:

| On-screen height | Tier | Source |
|---|---|---|
| < 48 px | poster (no decoding) | last frame stays |
| 48–200 px | 180p | proxy |
| 200–420 px | 360p | proxy |
| > 420 px | full | original, GPU decode (max 6 at once, biggest first) |

- Proxies (180p + 360p, short keyframe interval) are made in the background on import and
  cached by content hash, so re-opening a board — even one a mate sent — reuses them.
- Until a clip's proxy exists it decodes the original scaled down (max 12 at once), then
  switches to the proxy automatically.
- Off-screen clips stop decoding and keep their last frame; they resume in sync.
- Switching down uses 0.75× thresholds so clips don't flicker between tiers while zooming,
  and the old tier keeps playing until the new one has its first frame (no black flash).
- Each playing clip is one small ffmpeg process (~17 MB). 50 clips ≈ 0.9 GB.

## Notes

Notes are text objects: the box sizes itself to the text, and scaling it (corner handles or
zoom) is smooth because the text is drawn into a texture and scaled like an image. When you
zoom in past its resolution it's re-rendered sharper in the background. Font: Ubuntu (built
in, covers Latin and Cyrillic incl. ґ ї є). Editing happens in place with the same font and
size, so nothing jumps when you finish. Text edits are undoable and saved in the board.

## Video controls

Select one clip to get its control bar: play/pause, previous/next frame, time, a timeline
you can drag (frame-accurate preview while dragging) and the frame number. Clicking the
timeline while playing jumps and keeps playing; dragging pauses and resumes on release.
Paused clips remember their frame in the saved board.

Hover the fps number to see the slowest frame in the last second (helps spot stutters).
`RUST_LOG=elmntl_board=debug` logs a per-stage breakdown of any frame over 150 ms.

## The `.elmb` file

One file: header → original media files byte-for-byte → board JSON → footer.

- **Save (Ctrl+S)** appends only new media + the layout, so re-saving a 5 GB board is instant.
- **Save a copy (Ctrl+Shift+S)** writes a fresh, compact file — the one to send.
- Duplicate media is stored once (blake3 hash). Videos play from a cached extract.
- Autosave every 2 minutes once a board has a file. If the app crashes mid-save, opening the
  file falls back to the last complete save.
- Closing or opening another board with unsaved changes asks first.

## Cache

`%LOCALAPPDATA%\ELMNTL Board` (Windows) · `~/Library/Caches/ELMNTL Board` (macOS):
`proxies/`, `media/` (videos extracted from boards), `stress-clips/`, `ffmpeg/` (auto-download).
Safe to delete any time — it's rebuilt on demand.

## Code map

```
src/
  main.rs      event loop entry
  app.rs       app state, events, per-frame loop, video LOD, import, save/open
  tools.rs     mouse/keyboard interaction
  board.rs     items, R-tree spatial index, undo/redo, revision tracking
  camera.rs    world <-> screen math (f64 = effectively infinite board)
  media.rs     background image decoding, mipmaps, GIF animation, media store
  video.rs     tiers, decode sessions, background prep/proxy jobs
  ffmpeg.rs    find/download ffmpeg, probe, posters, proxies, decoders
  project.rs   .elmb format (save/append/load/recover) + tests
  render.rs    wgpu pipelines
  ui.rs        egui HUD, help, overlays
  shaders/     grid.wgsl, quad.wgsl
assets/        app icon
scripts/       installer builds + ffmpeg fetch
```

`cargo test` runs the file-format round-trip (append, dedupe, crash recovery) and the probe parser.
