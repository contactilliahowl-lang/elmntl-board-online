// Windows only:
// - Embed an application manifest (pure Rust, works with the GNU toolchain). It turns on
//   Common Controls v6, which the "Save / Don't Save / Cancel" dialog (rfd TaskDialog with
//   custom buttons) needs. Without it the exe would fail to start, so this must not fail
//   silently.
// - Embed the app icon (shows in Explorer, taskbar, Alt+Tab). Needs windres/rc.exe; skipped
//   with a warning on the GNU toolchain if windres isn't installed.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // App updates: a read-only GitHub token for the private releases repo, kept out of git
    // in secrets/update-token.txt (scripts/set-update-token.ps1). No file = updates off.
    println!("cargo:rerun-if-changed=secrets");
    println!("cargo:rerun-if-changed=secrets/update-token.txt");
    if let Ok(t) = std::fs::read_to_string("secrets/update-token.txt") {
        let t = t.trim();
        if !t.is_empty() {
            println!("cargo:rustc-env=ELMNTL_UPDATE_TOKEN={t}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("ELMNTL.Board"))
            .expect("couldn't embed the Windows manifest");

        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "ELMNTL Board Online");
        res.set("FileDescription", "ELMNTL Board Online");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed icon: {e}");
        }
    }
}
