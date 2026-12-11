# Windows: builds dist\ELMNTL Board_<version>_x64-setup.exe with ffmpeg bundled.
# Run from the project folder:  powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
$ErrorActionPreference = "Stop"
& "$PSScriptRoot\fetch-ffmpeg.ps1"
if (-not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
    cargo install cargo-packager --locked
}
cargo packager --release --formats nsis
Write-Host "`nDone. Installer is in the dist folder." -ForegroundColor Green
