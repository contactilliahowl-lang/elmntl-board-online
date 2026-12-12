# ELMNTL Board Server: design

Status: approved by Illia on 2026-12-12.

## Why

Illia hosts boards for teammates from his own PC. Today:

- every board has its own link, and the link changes when a board is renamed, moved or saved
  under another name, or when the port or addresses change;
- hosting lives inside the app window, so closing, updating or restarting the app drops everyone;
- a teammate who restarts their app has to join again by link.

What he asked for: something separate that he launches once, and that keeps hosting whether or
not the board is open on his side. Teammates get a link once.

## Goals

1. Hosting runs as its own program. The board app can be closed, updated or crash without
   anyone being disconnected.
2. One permanent link for the studio, covering all shared boards.
3. Teammates open the app and are back in their live boards without doing anything.
4. A dropped connection always comes back by itself, with nothing missing.
5. When something does fail, there is a log that says what happened.

## Non-goals

- Accounts, or different rights per person. Whoever has the link can open and edit every
  shared board.
- Hosting anywhere other than Illia's PC. The PC has to be on.
- A screen for restoring older versions of a board (backups are kept, see Storage).
- Encrypting the traffic. It is unencrypted today and stays so in this version. Worth its own
  step later, because the permanent link travels over the same connection.

## Anti-goals

- Anyone losing work because two copies of a board drifted apart.
- Videos copied more often than needed on the host PC.
- A server that silently moves to another port and can't be reached.

## Approaches considered

- **A. Separate server program, reached directly (picked by Illia, 2026-12-12).** Uses the port
  he already forwarded and his public address. Nothing for teammates to install. Needs the PC
  on and the public address to stay the same, or a web name pointing at it.
- **B. Tailscale.** No open port and a fixed address, but every teammate installs it and is
  added to his network. Hosting would still have to leave the app window.
- **C. Cloudflare Tunnel.** No open port and a fixed web address, but needs a domain there, and
  all video passes through their servers.

## What Illia sees

**ELMNTL Board Server** has its own Start menu shortcut and a small window:

    ELMNTL Board Server                              _  x
    ( o ) Online - reachable from the internet
    Studio link   elmntl://<address>/K7Q2XM9P4T   [Copy]

    Shared boards                        People
      Finals 2026          412 files     Anna, Max
      Sponsor refs          58 files     -

    [ ] Start with Windows      [Open folder]  [Reset link]

- Closing the window leaves it running by the clock (tray icon). Quit is in the tray menu and
  asks first when people are connected.
- "Start with Windows" is off until he turns it on.
- If port 47800 is taken, it says so and names the program using it. It never moves to another
  port.
- Only one server runs at a time; launching it again shows the open window.

**Sharing a board** (File > Share online): the board is copied to the server, with progress,
and his tab becomes the live board. If the server isn't running, the app starts it.

**His .elmb file** stays as it was at that moment. From then on the live board is the one on the
server. Opening the old file later offers "Open live version". File > Save a copy makes an
.elmb of the live board at any time.

**Stop sharing** (in the server window, per board) disconnects that board after a
confirmation. It stays in the list, greyed out, with "Share again"; nothing is deleted.

If he opens a live board while the server is off, the app offers "Start server".

## What teammates see

- They paste the studio link once (File > Join studio, or Ctrl+V). The app remembers it.
- File then shows **Studio boards**: the shared boards, with who is in each. Click to open.
- Live boards are tabs like any other: several at once, and they reopen on the next launch.
- The bar on a live board shows Live / Reconnecting, and Disconnect.
- The "save a copy?" question comes once per board, the first time it is opened.
- Disconnect, offline copies and "Push update to main" keep working as now.

## Rules

**Connection**

- Reconnecting never gives up, except after Disconnect, a reset link, a board that is no
  longer shared, or versions that can't talk to each other. Each has its own clear message.
- It runs in hidden tabs too, not only the tab that is showing.
- Edits made during a drop are added on reconnect, as today. Edits made after Disconnect wait
  for Push.
- A change counts as received only once it is on the server's disk. Until then the sender's app
  keeps it and sends it again, so a server crash can't turn fresh edits into deletions.
- After a reconnect, missing files are asked for again. An interrupted upload is sent again. A
  large file continues where it stopped, in both directions.
- On Illia's PC the app connects to the server directly (localhost) and reads media from the
  server's folder, so there is no second copy.

**Studio link**

- `elmntl://<address>/<code>`: a public address or a web name, and a 10-character code. The
  port is only in the link when it isn't 47800.
- The code is made once and stays until "Reset link", which disconnects everyone.
- Illia can type a web name instead of the number address. If the public address ever changes,
  the server window says so.
- In the office, where the public address may not work from inside the network, the app finds
  the server by a local network search.
- Repeated wrong codes from one address are slowed down.

**Storage**

- One folder, chosen on first launch (default `Documents\ELMNTL Board Server`), with a folder
  per board: the board data and its media files.
- Board data is written within 2 seconds of a change, so that a crash never leaves a broken
  file. Once an hour, if something changed, a backup of the board data is kept (the last 48).
- Media files are stored once per board and are not deleted automatically.
- Before copying a board in, the server checks there is enough free space.

**Updates**

- The server is the same program as the app, started in server mode, so the existing updater
  and installer cover it. (The updater already on people's PCs only replaces that one file.)
- It updates by itself when nobody is connected, otherwise from a button. A server restart
  takes a few seconds and everyone reconnects.
- Versions that can't talk to each other say which side has to update.
- `dev-run.ps1` must never stop the server. The server runs from its own copy of the program
  (`%LOCALAPPDATA%\ELMNTL Board Online\server\ELMNTL Board Server.exe`), refreshed from the
  app when it's started, so builds, the installer and app updates never hit a file in use.

**Log:** the app and the server each write a small log of connects, drops and reasons (no
codes), kept to a few MB. Open folder leads to it.

## Moving over

- This is version 0.5.0. Everyone updates, and gets the studio link once. Old links stop working.
- Sharing from inside the app window goes away.
- Offline copies teammates already have stay on their PCs and can still be opened and saved.

## Done when

1. With two teammates connected, Illia closes, updates and reopens the app: nobody is disconnected.
2. The server is stopped and started: everyone is back within 20 seconds, without a click.
3. The connection is cut in the middle of a large video, both ways: the file completes afterwards.
4. A teammate restarts their app: their live boards reopen by themselves.
5. A board is shared, its .elmb is renamed and moved, the server restarted: the link still works.
6. A live board in a hidden tab reconnects and stays up to date.
7. The server process is killed while people edit: at most 2 seconds of changes are missing on
   the server, and they come back from the teammates' apps.
8. Two people on different networks and one in the office edit the same board for an hour.
   (1 to 7 can be tested on one PC. 8 needs real teammates.)

## Left to the builder

How the server window is drawn and how light it is in the tray, the file formats inside the
server's folder, the network messages, how the connection moves out of the drawing loop, and
the order of the work.
