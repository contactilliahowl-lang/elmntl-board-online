# ELMNTL Board Server Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Illia asked for it to be built straight after approving the design, so it is executed inline, without a second sign-off.

**Goal:** Boards are hosted by a separate program that keeps running without the board app, behind one permanent link, and dropped connections always recover completely.

**Architecture:** The same exe started with `--server` runs the host: one TCP port, many boards ("rooms"), each saved to its own folder. Apps hold one light "lobby" connection per studio (board list) and one connection per live tab. Illia's own app is a client like any other, over localhost, reading media straight from the server's folder.

**Tech Stack:** Rust 2024, std TCP/UDP, crossbeam, serde_json, blake3, winit/wgpu/egui, `tray-icon` (Windows and macOS only).

**Spec:** docs/superpowers/specs/2026-12-12-board-server-design.md

## Global Constraints

- No crates that need a C compiler on Windows. PowerShell scripts: ASCII, BOM, CRLF.
- Port 47800 only, never another one. Protocol version 3. App version 0.5.0.
- Studio code: 10 characters from `ABCDEFGHJKLMNPQRSTUVWXYZ23456789`. Never logged.
- Board data on disk within 2 s of a change. Backups hourly when changed, last 48.
- Default board folder `Documents\ELMNTL Board Server`.
- Tests never touch Illia's settings: `ELMNTL_DATA_DIR` moves every settings/team/server folder, `ELMNTL_PORT` moves the port.
- Nothing is pushed or released without his go-ahead.

## Review Focus

1. Two boards with the same name: separate folders on the server and on teammates' PCs (Tasks 1, 4).
2. The same picture in two boards, or added by two people at once: one upload, both finish (Task 2).
3. The uploader leaves half way and somebody else has the file: they finish it (Task 2).
4. `board.json` unreadable after a power cut: the newest backup is used, the bad file is kept (Task 1).
5. A 0.4.2 app meets the new server: a readable "update" message, not a hang (Task 2).

## Files

| File | Job |
|---|---|
| `src/online/proto.rs` | messages v3, link format |
| `src/online/store.rs` (new) | one board on disk: load, save, backups, media, parts |
| `src/online/server.rs` | listener, rooms, lobby, uploads/downloads with resume |
| `src/online/client.rs` | one connection, resumable downloads and uploads |
| `src/online/net.rs` (new) | public address check, LAN search, free space, who holds the port |
| `src/online/config.rs` (new) | server settings, local server token, joined studios |
| `src/server_app.rs` (new) | `--server`: window, tray, single instance, self-update |
| `src/app/studio.rs` (new) | lobby connections, board list, sharing a board |
| `src/app/sync.rs` | one live tab: diffs, merge, team copy |
| `src/logfile.rs` (new) | log to stderr and a rotating file |

## Tasks

### Task 1: A board on disk (`store.rs`)

**Produces:** `BoardStore { dir, id, name, shared, items: Vec<ItemRec>, media: Vec<Stored> }`, `Stored { info: MediaInfo, file: Option<String> }`, `BoardStore::create(root, name) -> io::Result<Self>`, `BoardStore::load(dir) -> io::Result<Self>`, `load_all(root) -> Vec<BoardStore>`, `save(&self)`, `backup(&self, now, keep)`, `media_path(&str)`, `part_path(&str) -> PathBuf`, `finish_part(&key) -> io::Result<PathBuf>`.

- [ ] Test `boards_survive_reload`: create, add an item and a medium, save, `load_all` gives the same board.
- [ ] Test `same_name_gets_its_own_folder`.
- [ ] Test `broken_file_falls_back_to_backup`: garbage in `board.json`, `load` returns the backup, and `board.json.broken` exists.
- [ ] Test `keeps_last_backups`: 50 backups with `keep = 48` leaves the newest 48.
- [ ] Implement (write to `.tmp`, sync, rename); tests pass; commit.

### Task 2: Protocol v3, server and client with resume

**Produces:** `Hello { version, code, name, local_token, open: Option<String> }` (`open: None` = lobby); lobby messages `Boards`, `CreateBoard`, `Created`; board messages `Saved { seq }`, `NeedMedia { key, from }`, `MediaLost`, `MediaFailed`, `GetMedia { key, from }`; `Refused { reason, kind }` with `RefuseKind::{Code, Gone, AppOld, HostOld, Busy, Other}`. `server::start(Options { root, code, port, token }) -> io::Result<Server>`, `Server::{snapshot(), set_shared(id, bool), set_code(String), stop}`. `Conn::connect(Target, Hello, wake)`, `Conn::download(key, part, dest)`, `Conn::upload(key, src, from)`.

`Ack` means "in order, others see it". `Saved` means "on disk". Clients keep a change until `Saved` and send it again after a reconnect.

- [ ] Tests over real localhost sockets: two clients sync; list updates when a board is created; server stopped and started with the same folder has the items; `Saved` arrives within 2 s; download cut half way continues from the part's length and matches; upload cut half way continues via `NeedMedia.from`; uploader gone, second owner finishes; wrong code refused and the sixth try in a row is `Busy`; a version 2 Hello gets a reason that says to update; unshared board is `Gone`.
- [ ] Implement; tests pass; commit.

### Task 3: Network helpers, settings, log

**Produces:** `net::{check_public(port), lan_addresses(), find_on_lan(code), free_space(path), port_owner(port)}`, `config::{ServerConfig, LocalServer, Studios}`, `logfile::init(name)`.

- [ ] Tests: LAN search finds a server by code hash and ignores a wrong code; config and studios round-trip; same address with a new code replaces the old studio; the log rotates at 2 MB.
- [ ] Implement; tests pass; commit.

### Task 4: App side

**Consumes:** Tasks 2 and 3. **Produces:** `Doc.online` per tab, `App::studios`, `share_online`, `join_studio(link)`, `open_board(studio, id)`, `open_team_copy(path, live)`.

- [ ] One `Online` per live tab, swapped with the tab; hidden tabs tick when there is something to do.
- [ ] Reconnect keeps unsaved changes, asks again for missing files, re-announces files the server lacks. Never gives up except on Disconnect, `Code`, `Gone`, `AppOld`, `HostOld`.
- [ ] Team folder found by board id. Live tabs return after a restart (`session.json` `live`).
- [ ] File menu: Share online, Studio boards with people, Join studio. Old in-app hosting removed. Opening an .elmb that was shared offers the live version.
- [ ] Unit tests for the merge (`merge_offline`): unsaved add, move and delete survive; untouched items follow the server. Commit.

### Task 5: Server program

- [ ] `--server [--tray]`: first-run folder choice, status, link, boards and people, Stop sharing / Share again, web name, Start with Windows, Reset link, Open folder. Closing hides to the tray and frees the GPU. Quit asks when people are connected.
- [ ] A second launch shows the first one's window. Port taken: name the program, keep trying.
- [ ] Self-update when no board is open anywhere; restart when the exe was replaced by the app's updater. Commit.

### Task 6: Installer, scripts, docs

- [ ] Server shortcut, uninstall stops the server and removes the Run key, updater copes with the old exe still in use (`.old`, `.old2`, ...), `dev-run.ps1` leaves `--server` processes alone, CLAUDE.md. Commit.

### Task 7: Prove it with real copies

- [ ] Spec "Done when" 1 to 7 with isolated data folders, window captures of the server and both apps.
