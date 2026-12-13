//! ELMNTL Board Online setup: one exe with the app's zip appended (build-portable.ps1 adds
//! it: [zip][zip length, u64 LE]["ELMSETUP"]). Installs for this user (no admin), makes the
//! shortcuts and the Settings > Apps entry, then starts the app.
//! ELMNTL_SETUP_TEST_DIR=<folder>: only unpack into that folder (no questions, shortcuts,
//! registry or launch), for checks.
#![windows_subsystem = "windows"]

#[path = "../install.rs"]
mod install;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"ELMSETUP";
const TITLE: &str = "ELMNTL Board Online setup";

fn main() {
    let test_dir = std::env::var_os("ELMNTL_SETUP_TEST_DIR").map(PathBuf::from);
    if let Err(e) = run(test_dir) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(TITLE)
            .set_description(format!("Couldn't install: {e}"))
            .show();
    }
}

fn ask(text: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title(TITLE)
        .set_description(text)
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show()
        == rfd::MessageDialogResult::Ok
}

fn run(test_dir: Option<PathBuf>) -> Result<(), String> {
    let version = env!("CARGO_PKG_VERSION");
    let testing = test_dir.is_some();
    let dir = test_dir.unwrap_or_else(install::install_dir);
    if !testing
        && !ask(&format!(
            "Install ELMNTL Board Online V{version}?\n\nIt installs just for you (no admin needed), adds Start menu and Desktop shortcuts and shows up in Settings > Apps. Updates come through the app."
        ))
    {
        return Ok(());
    }
    // The app can't be replaced while it's open.
    let exe = dir.join(install::EXE_NAME);
    while exe.exists() && std::fs::OpenOptions::new().write(true).open(&exe).is_err() {
        if !ask("ELMNTL Board Online is open. Close it (save your boards first), then click OK.") {
            return Ok(());
        }
    }

    let work = std::env::temp_dir().join(format!("elmntl-setup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = unpack_into(&work, &dir);
    let _ = std::fs::remove_dir_all(&work);
    result?;
    if testing {
        return Ok(());
    }
    install::make_shortcuts(&dir).map_err(|e| format!("shortcuts: {e}"))?;
    install::register(&dir, version).map_err(|e| format!("Settings > Apps entry: {e}"))?;
    std::process::Command::new(&exe).current_dir(&dir).spawn().map_err(|e| format!("couldn't start the app: {e}"))?;
    Ok(())
}

/// Take the zip off the end of this exe, unpack it, copy the app folder into `dir`.
fn unpack_into(work: &Path, dir: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut f = File::open(&me).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut tail = [0u8; 16];
    f.seek(SeekFrom::Start(len.saturating_sub(16))).map_err(|e| e.to_string())?;
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    if &tail[8..] != MAGIC {
        return Err("this setup file is incomplete (download it again)".into());
    }
    let zip_len = u64::from_le_bytes(tail[..8].try_into().expect("8 bytes"));
    if zip_len.checked_add(16).is_none_or(|n| n > len) {
        return Err("this setup file is damaged (download it again)".into());
    }
    f.seek(SeekFrom::Start(len - 16 - zip_len)).map_err(|e| e.to_string())?;
    let zip = work.join("app.zip");
    let mut out = File::create(&zip).map_err(|e| e.to_string())?;
    std::io::copy(&mut f.take(zip_len), &mut out).map_err(|e| e.to_string())?;
    drop(out);

    let unpacked = work.join("app");
    std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    let mut tar = std::process::Command::new(install::system_program("tar.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar.creation_flags(0x0800_0000);
    }
    let st = tar.arg("-xf").arg(&zip).arg("-C").arg(&unpacked).status().map_err(|e| format!("tar: {e}"))?;
    if !st.success() {
        return Err("couldn't unpack the app".into());
    }
    let app_exe = find(&unpacked, install::EXE_NAME, 2).ok_or("the setup has no app in it")?;
    let from = app_exe.parent().expect("file has a folder");
    install::copy_tree(from, dir).map_err(|e| format!("couldn't copy into {}: {e}", dir.display()))
}

fn find(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
        if p.is_dir()
            && depth > 0
            && let Some(f) = find(&p, name, depth - 1)
        {
            return Some(f);
        }
    }
    None
}
