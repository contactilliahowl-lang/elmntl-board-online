//! Installing for one user, no admin (like Figma or Discord): the app lives in
//! %LOCALAPPDATA%\Programs\ELMNTL Board Online, with Start menu + Desktop shortcuts and an
//! entry in Settings > Apps (HKCU uninstall key). The in-app updater replaces the exe in
//! place, so updates keep working there. Used by the setup program (src/bin/setup.rs) and
//! by the app itself (`--uninstall`, keeping the Apps entry's version current).
#![allow(dead_code)] // each program uses its half

use std::path::{Path, PathBuf};
use std::process::Command;

pub const APP_NAME: &str = "ELMNTL Board Online";
pub const EXE_NAME: &str = "ELMNTL Board Online.exe";
/// Programs that start with Windows, and the board server's name there.
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "ELMNTL Board Server";
const REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\ELMNTLBoardOnline";
/// elmntl:// links (invites to a board) open in this app; browsers ask first.
const LINK_KEY: &str = r"HKCU\Software\Classes\elmntl";

pub fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join(APP_NAME)
}

/// Resolve a Windows system binary from `%SystemRoot%\System32` so a malicious file sitting in
/// the current/downloads directory can never hijack `curl.exe`, `tar.exe`, `powershell.exe`, etc.
pub fn system_program(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot").filter(|s| !s.is_empty()) {
            // (explorer.exe is in the Windows folder itself)
            for p in [PathBuf::from(&root).join("System32").join(name), PathBuf::from(&root).join(name)] {
                if p.is_file() {
                    return p;
                }
            }
        }
    }
    PathBuf::from(name)
}

/// Open the folder a file is in, with the file picked (Explorer; Finder on a Mac).
pub fn show_in_folder(file: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let text = file.display().to_string();
        let mut cmd = Command::new(system_program("explorer.exe"));
        if text.contains('"') {
            cmd.arg(file.parent().unwrap_or(file)); // (can't be quoted; never happens on Windows)
        } else {
            cmd.raw_arg(format!("/select,\"{text}\""));
        }
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(file).spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(file.parent().unwrap_or(file)).spawn();
    }
}

/// Run a Windows system program without a console window popping up.
fn hidden(program: &str) -> Command {
    let mut c = Command::new(system_program(program));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn run(mut c: Command) -> Result<(), String> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn reg_add(name: &str, kind: &str, value: &str) -> Result<(), String> {
    let mut c = hidden("reg.exe");
    c.args(["add", REG_KEY, "/v", name, "/t", kind, "/d", value, "/f"]);
    run(c)
}

/// Is this app running from the installed folder?
pub fn running_installed() -> bool {
    let (Ok(exe), dir) = (std::env::current_exe(), install_dir()) else { return false };
    exe.parent().is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&dir.to_string_lossy()))
}

/// The entry in Settings > Apps.
pub fn register(dir: &Path, version: &str) -> Result<(), String> {
    let exe = dir.join(EXE_NAME);
    let size_kb = folder_size(dir) / 1024;
    reg_add("DisplayName", "REG_SZ", APP_NAME)?;
    reg_add("DisplayVersion", "REG_SZ", version)?;
    reg_add("Publisher", "REG_SZ", "ELMNTL WORKS")?;
    reg_add("DisplayIcon", "REG_SZ", &dir.join("icon.ico").to_string_lossy())?;
    reg_add("InstallLocation", "REG_SZ", &dir.to_string_lossy())?;
    reg_add("UninstallString", "REG_SZ", &format!("\"{}\" --uninstall", exe.display()))?;
    reg_add("NoModify", "REG_DWORD", "1")?;
    reg_add("NoRepair", "REG_DWORD", "1")?;
    reg_add("EstimatedSize", "REG_DWORD", &size_kb.min(u32::MAX as u64).to_string())?;
    Ok(())
}

/// After an in-app update: show the new version in Settings > Apps.
pub fn set_version(version: &str) {
    let mut q = hidden("reg.exe");
    q.args(["query", REG_KEY, "/v", "DisplayVersion"]);
    match q.output() {
        Ok(o) if o.status.success() => {
            if !String::from_utf8_lossy(&o.stdout).contains(version) {
                let _ = reg_add("DisplayVersion", "REG_SZ", version);
            }
        }
        _ => {}
    }
}

/// Let Windows open elmntl:// links with this exe (nothing to do when it already does).
pub fn register_links(exe: &Path) {
    let command = format!("{LINK_KEY}\\shell\\open\\command");
    let line = format!("\"{}\" \"%1\"", exe.display());
    let mut q = hidden("reg.exe");
    q.args(["query", &command, "/ve"]);
    if q.output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains(&exe.display().to_string())) {
        return;
    }
    let add = |key: &str, name: Option<&str>, value: &str| {
        let mut c = hidden("reg.exe");
        c.args(["add", key]);
        match name {
            Some(n) => c.args(["/v", n]),
            None => c.arg("/ve"),
        };
        c.args(["/t", "REG_SZ", "/d", value, "/f"]);
        run(c)
    };
    let r = add(LINK_KEY, None, "URL:ELMNTL Board Online")
        .and_then(|()| add(LINK_KEY, Some("URL Protocol"), ""))
        .and_then(|()| add(&command, None, &line));
    if let Err(e) = r {
        log::warn!("can't set up elmntl:// links: {e}");
    }
}

/// Does the board server start with Windows?
pub fn autostart() -> bool {
    let mut q = hidden("reg.exe");
    q.args(["query", RUN_KEY, "/v", RUN_NAME]);
    cfg!(windows) && q.output().is_ok_and(|o| o.status.success())
}

/// Start the board server (this exe) with Windows, or no longer.
pub fn set_autostart(exe: Option<&Path>) -> Result<(), String> {
    let mut c = hidden("reg.exe");
    match exe {
        Some(exe) => {
            let line = format!("\"{}\" --server --tray", exe.display());
            c.args(["add", RUN_KEY, "/v", RUN_NAME, "/t", "REG_SZ", "/d", &line, "/f"]);
        }
        None => {
            c.args(["delete", RUN_KEY, "/v", RUN_NAME, "/f"]);
        }
    }
    run(c)
}

/// Start menu + Desktop shortcuts, the board server's only in the Start menu (PowerShell's WScript.Shell; paths go in env vars so
/// spaces and quotes can't break the script).
pub fn make_shortcuts(dir: &Path) -> Result<(), String> {
    let mut c = hidden("powershell.exe");
    c.env("ELMNTL_EXE", dir.join(EXE_NAME)).env("ELMNTL_DIR", dir).env("ELMNTL_ICON", dir.join("icon.ico"));
    c.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$s = New-Object -ComObject WScript.Shell; \
         foreach ($f in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop'))) { \
           $l = $s.CreateShortcut((Join-Path $f 'ELMNTL Board Online.lnk')); \
           $l.TargetPath = $env:ELMNTL_EXE; $l.WorkingDirectory = $env:ELMNTL_DIR; \
           $l.IconLocation = $env:ELMNTL_ICON; $l.Description = 'ELMNTL Board Online'; $l.Save() }; \
         $l = $s.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'ELMNTL Board Server.lnk')); \
         $l.TargetPath = $env:ELMNTL_EXE; $l.Arguments = '--server'; $l.WorkingDirectory = $env:ELMNTL_DIR; \
         $l.IconLocation = $env:ELMNTL_ICON; $l.Description = 'Keeps shared boards online'; $l.Save()",
    ]);
    run(c)
}

/// The board server was set up on this PC: its Start menu shortcut.
pub fn server_shortcut(exe: &Path, icon: &Path) -> Result<(), String> {
    let mut c = hidden("powershell.exe");
    c.env("ELMNTL_EXE", exe).env("ELMNTL_DIR", exe.parent().unwrap_or(exe)).env("ELMNTL_ICON", icon);
    c.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$s = New-Object -ComObject WScript.Shell; \
         $l = $s.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'ELMNTL Board Server.lnk')); \
         $l.TargetPath = $env:ELMNTL_EXE; $l.Arguments = '--server'; $l.WorkingDirectory = $env:ELMNTL_DIR; \
         $l.IconLocation = $env:ELMNTL_ICON; $l.Description = 'Keeps shared boards online'; $l.Save()",
    ]);
    run(c)
}

fn remove_shortcuts() {
    let mut c = hidden("powershell.exe");
    c.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "foreach ($f in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('Desktop'))) { \
           foreach ($n in @('ELMNTL Board Online.lnk', 'ELMNTL Board Server.lnk')) { \
             Remove-Item -LiteralPath (Join-Path $f $n) -ErrorAction SilentlyContinue } }",
    ]);
    let _ = run(c);
}

/// Settings > Apps > Uninstall runs `"<exe>" --uninstall`: ask, then remove the shortcuts,
/// the Apps entry and the program folder (deleted a moment after this process ends).
/// Boards, team copies and settings stay.
pub fn run_uninstall(stop_server: impl FnOnce()) {
    let ok = rfd::MessageDialog::new()
        .set_title("Uninstall ELMNTL Board Online")
        .set_description(
            "Remove ELMNTL Board Online from this PC?\n\nThe board server on this PC stops too, if you use it. Your boards (.elmb files), shared boards and team copies stay.",
        )
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show();
    if ok != rfd::MessageDialogResult::Ok {
        return;
    }
    stop_server();
    let _ = set_autostart(None);
    remove_shortcuts();
    let mut c = hidden("reg.exe");
    c.args(["delete", REG_KEY, "/f"]);
    let _ = run(c);
    let mut c = hidden("reg.exe");
    c.args(["delete", LINK_KEY, "/f"]);
    let _ = run(c);
    let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    // Only ever delete the real install folder (pass path via env var to avoid cmd metacharacters).
    if let Some(dir) = dir.filter(|d| d.to_string_lossy().eq_ignore_ascii_case(&install_dir().to_string_lossy())) {
        let mut c = hidden("cmd.exe");
        c.current_dir(std::env::temp_dir())
            .env("ELMNTL_UNINSTALL_DIR", &dir)
            .args(["/c", "ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"%ELMNTL_UNINSTALL_DIR%\""]);
        let _ = c.spawn();
    }
}

fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    let p = e.path();
                    if p.is_dir() { folder_size(&p) } else { e.metadata().map_or(0, |m| m.len()) }
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Copy a folder's contents into another (overwriting).
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}
