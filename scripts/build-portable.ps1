# ELMNTL Board - one-click portable build for Windows.
#
# What it does (first run ~5-10 min, later runs ~1 min):
#   1. Installs Rust if missing (uses VS C++ Build Tools if present, else GNU + MinGW binutils)
#   2. Builds the app
#   3. Downloads ffmpeg (once) and bundles it
#   4. Makes dist\ELMNTL-Board-Online-win64.zip - a portable copy you can send to mates
#
#   5. Makes dist\ELMNTL-Board-Online-Setup.exe (installer) and the small zip for in-app updates
#
# Run via "Build and Install.bat" in the project folder.
param([switch]$NoOpen)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # PowerShell 5's progress bar makes downloads 10x slower
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $root
function Step($text) { Write-Host "`n==> $text" -ForegroundColor Cyan }

# Download with Windows' built-in curl.exe (shows progress, gives up on a stalled
# server after 30 s). Falls back to Invoke-WebRequest on very old Windows.
function Download($url, $out) {
    $curl = Join-Path $env:SystemRoot "System32\curl.exe"
    if (Test-Path $out) { Remove-Item $out -Force }
    if (Test-Path $curl) {
        & $curl -L --fail --retry 2 --connect-timeout 20 --speed-limit 50000 --speed-time 30 -A "elmntl-board-build" -o $out $url
        return ($LASTEXITCODE -eq 0 -and (Test-Path $out))
    }
    try { Invoke-WebRequest -UseBasicParsing $url -OutFile $out; return $true } catch { return $false }
}

# Extract only the files we need from a zip (much faster than Expand-Archive).
function Extract-Files($zip, $destDir, [scriptblock]$want) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    New-Item -ItemType Directory -Force $destDir | Out-Null
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($e in $archive.Entries) {
            if ($e.Name -and (& $want $e)) {
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($e, (Join-Path $destDir $e.Name), $true)
            }
        }
    } finally {
        $archive.Dispose()
    }
}

# --- 1. Rust + build tools --------------------------------------------------
Step "Checking Rust and build tools"
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) { $env:Path = "$cargoBin;$env:Path" }

# Prefer Microsoft's C++ Build Tools if they're installed (the standard Rust setup
# on Windows). Otherwise use the GNU toolchain plus a tiny bit of MinGW.
$useMsvc = $false
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vs) { $useMsvc = $true }
}
if ($useMsvc) {
    $toolchain = "stable-x86_64-pc-windows-msvc"
    Write-Host "Found Visual Studio C++ Build Tools - using the MSVC toolchain."
} else {
    $toolchain = "stable-x86_64-pc-windows-gnu"
    Write-Host "No Visual Studio C++ Build Tools - using the GNU toolchain."
}

if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
    Write-Host "Installing Rust (one time)..."
    $init = Join-Path $env:TEMP "rustup-init.exe"
    $hostTriple = $toolchain -replace '^stable-', ''
    if (-not (Download "https://static.rust-lang.org/rustup/dist/$hostTriple/rustup-init.exe" $init)) { throw "Couldn't download Rust" }
    & $init -y --default-host $hostTriple --default-toolchain $toolchain --profile minimal
    if ($LASTEXITCODE -ne 0) { throw "Rust install failed" }
    $env:Path = "$cargoBin;$env:Path"
} else {
    & rustup toolchain install $toolchain --profile minimal --no-self-update
    if ($LASTEXITCODE -ne 0) { throw "Couldn't install the Rust toolchain $toolchain" }
}

if (-not $useMsvc) {
    # The GNU toolchain needs dlltool.exe + as.exe (GNU binutils) for the Windows
    # system crates. Rust doesn't ship a working pair, so take just those (and
    # their DLLs) from the standalone WinLibs MinGW build - not its gcc, which
    # would clash with Rust's own bundled linker.
    $binutils = Join-Path $env:LOCALAPPDATA "ELMNTL Board build tools\binutils"
    if (-not ((Test-Path (Join-Path $binutils "dlltool.exe")) -and (Test-Path (Join-Path $binutils "as.exe")))) {
        Write-Host "Downloading MinGW binutils (one time, ~270 MB download, keeps ~10 MB)..."
        $headers = @{ "User-Agent" = "elmntl-board-build" }
        $releases = Invoke-RestMethod -UseBasicParsing -Headers $headers "https://api.github.com/repos/brechtsanders/winlibs_mingw/releases?per_page=30"
        $asset = $null
        foreach ($r in $releases) {
            $asset = $r.assets | Where-Object { $_.name -match '^winlibs-x86_64-posix-seh-gcc-[\d.]+-mingw-w64ucrt-[\d.]+-r\d+\.zip$' } | Select-Object -First 1
            if ($asset) { break }
        }
        if (-not $asset) { throw "Couldn't find the WinLibs MinGW download on GitHub" }
        Write-Host "Using $($asset.name)"
        $mzip = Join-Path $env:TEMP "winlibs-mingw.zip"
        if (-not (Download $asset.browser_download_url $mzip)) { throw "MinGW download failed - check your internet and run again" }
        Extract-Files $mzip $binutils {
            param($e)
            $e.FullName -like "mingw64/bin/*" -and $e.FullName.Split('/').Count -eq 3 -and
                ($e.Name -eq "dlltool.exe" -or $e.Name -eq "as.exe" -or $e.Name -like "*.dll")
        }
        Remove-Item $mzip -Force
        if (-not (Test-Path (Join-Path $binutils "dlltool.exe"))) { throw "dlltool.exe wasn't in the MinGW download" }
    }
    $env:Path = "$binutils;$env:Path"
    & (Join-Path $binutils "dlltool.exe") --version | Select-Object -First 1
}

# --- 2. Build --------------------------------------------------------------
Step "Building ELMNTL Board (first build takes a few minutes)"
# Windows locks a running exe - close ELMNTL Board so cargo can replace it. Closed like the
# X button, so unsaved changes get the Save / Don't Save / Cancel question.
Get-Process -Name "elmntl-board-online" -ErrorAction SilentlyContinue | ForEach-Object {
    Write-Host "Closing ELMNTL Board - if it asks about unsaved changes, answer it."
    $_.CloseMainWindow() | Out-Null
    if (-not $_.WaitForExit(120000)) { throw "ELMNTL Board is still open - save or close it, then run this again." }
}
& cargo "+$toolchain" build --release
if ($LASTEXITCODE -ne 0) { throw "Build failed - scroll up for the error" }
$builtExe = Join-Path $root "target\release\elmntl-board-online.exe"
if (-not (Test-Path $builtExe)) { throw "Build finished but $builtExe is missing" }

# --- 3. ffmpeg -------------------------------------------------------------
Step "Getting ffmpeg"
$vendor = Join-Path $root "vendor\ffmpeg"
$ffmpeg = Join-Path $vendor "ffmpeg.exe"
if (-not (Test-Path $ffmpeg)) {
    $zip = Join-Path $env:TEMP "ffmpeg-download.zip"
    $sources = @(
        "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
        "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"
    )
    $got = $false
    foreach ($url in $sources) {
        Write-Host "Downloading ffmpeg from $url"
        if (Download $url $zip) { $got = $true; break }
        Write-Host "That server was too slow or unreachable - trying the next one." -ForegroundColor Yellow
    }
    if (-not $got) { throw "Couldn't download ffmpeg - check your internet and run again" }
    Write-Host "Extracting ffmpeg.exe..."
    Extract-Files $zip $vendor { param($e) $e.Name -eq "ffmpeg.exe" }
    Remove-Item $zip -Force
    if (-not (Test-Path $ffmpeg)) { throw "ffmpeg.exe wasn't in the download" }
} else {
    Write-Host "Already have it."
}

# --- 4. Assemble the app folder -------------------------------------------
Step "Assembling the app"
$stage = Join-Path $root "dist\ELMNTL Board Online"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force (Join-Path $stage "ffmpeg") | Out-Null
Copy-Item $builtExe (Join-Path $stage "ELMNTL Board Online.exe")
Copy-Item $ffmpeg (Join-Path $stage "ffmpeg\ffmpeg.exe")
Copy-Item (Join-Path $root "assets\icon.ico") (Join-Path $stage "icon.ico")
Copy-Item (Join-Path $root "licenses") (Join-Path $stage "licenses") -Recurse
@"
ELMNTL Board
============
Easiest: run ELMNTL-Board-Online-Setup.exe instead (installs it, Start menu + Settings > Apps).
This folder also works as is: double-click "ELMNTL Board Online.exe" (it can live anywhere).

- Drop images, GIFs and videos onto the board, or paste with Ctrl+V.
- Save with Ctrl+S, send the .elmb file. Open boards with Ctrl+O or by dropping them in.
- F1 shows all shortcuts.
- Work together live: File > Join studio and paste the studio link (once).
- To host boards yourself: File > Share online. The board server keeps running by the clock
  when the app is closed.

If Windows SmartScreen says "Windows protected your PC": click "More info" -> "Run anyway"
(the app isn't code-signed).
"@ | Set-Content -Encoding UTF8 (Join-Path $stage "README.txt")

# Portable zip for sending (includes ffmpeg).
$zipOut = Join-Path $root "dist\ELMNTL-Board-Online-win64.zip"
if (Test-Path $zipOut) { Remove-Item $zipOut -Force }
Compress-Archive -Path $stage -DestinationPath $zipOut

# Lightweight update zip (exe + icon + README only, about 8x smaller, for in-app updates).
$updateStage = Join-Path $root "dist\_update_stage\ELMNTL Board Online"
if (Test-Path (Split-Path $updateStage)) { Remove-Item (Split-Path $updateStage) -Recurse -Force }
New-Item -ItemType Directory -Force $updateStage | Out-Null
Copy-Item $builtExe (Join-Path $updateStage "ELMNTL Board Online.exe")
Copy-Item (Join-Path $root "assets\icon.ico") (Join-Path $updateStage "icon.ico")
Copy-Item (Join-Path $stage "README.txt") (Join-Path $updateStage "README.txt")
$updateZipOut = Join-Path $root "dist\ELMNTL-Board-Online-update-win64.zip"
if (Test-Path $updateZipOut) { Remove-Item $updateZipOut -Force }
Compress-Archive -Path $updateStage -DestinationPath $updateZipOut
Remove-Item (Split-Path $updateStage) -Recurse -Force

# Sign update archives with Ed25519 if the signing key is present on this machine.
$signKey = if ($env:ELMNTL_SIGNING_KEY) { $env:ELMNTL_SIGNING_KEY } else { Join-Path $env:USERPROFILE ".elmntl-release-key.hex" }
$signExe = Join-Path $root "target\release\elmntl-sign.exe"
if ((Test-Path $signKey) -and (Test-Path $signExe)) {
    & $signExe sign $signKey $zipOut
    if ($LASTEXITCODE -ne 0) { throw "Failed to sign $zipOut" }
    & $signExe sign $signKey $updateZipOut
    if ($LASTEXITCODE -ne 0) { throw "Failed to sign $updateZipOut" }
} elseif (-not (Test-Path $signKey)) {
    Write-Host "Note: signing key not found at $signKey (zips left unsigned; release.ps1 requires a signed build)." -ForegroundColor Yellow
}

# Installer: the setup program with the zip appended ([zip][length u64 LE]["ELMSETUP"]).
$setupExe = Join-Path $root "target\release\elmntl-online-setup.exe"
if (-not (Test-Path $setupExe)) { throw "Build finished but $setupExe is missing" }
$setupOut = Join-Path $root "dist\ELMNTL-Board-Online-Setup.exe"
Copy-Item $setupExe $setupOut -Force
$zipBytes = [IO.File]::ReadAllBytes($zipOut)
$fs = [IO.File]::Open($setupOut, [IO.FileMode]::Append)
try {
    $fs.Write($zipBytes, 0, $zipBytes.Length)
    $len = [BitConverter]::GetBytes([UInt64]$zipBytes.Length)
    $fs.Write($len, 0, 8)
    $magic = [Text.Encoding]::ASCII.GetBytes("ELMSETUP")
    $fs.Write($magic, 0, 8)
} finally {
    $fs.Dispose()
}

# --- 5. Keep the dev build runnable --------------------------------------
# Hardlink ffmpeg.exe so we don't duplicate 105 MB on disk (falls back to copy across volumes).
$devFfmpeg = Join-Path $root "target\release\ffmpeg\ffmpeg.exe"
if (-not (Test-Path $devFfmpeg)) {
    New-Item -ItemType Directory -Force (Split-Path $devFfmpeg) | Out-Null
    try {
        New-Item -ItemType HardLink -Path $devFfmpeg -Target $ffmpeg | Out-Null
    } catch {
        Copy-Item $ffmpeg $devFfmpeg
    }
}

Step "Done!"
Write-Host "For your mates: $setupOut  (installs it, shows in Settings > Apps)"
Write-Host "Portable zip:   $zipOut"
Write-Host "Update zip:     $updateZipOut  (lightweight, used by in-app updates)"
if (-not $NoOpen) { Start-Process explorer.exe -ArgumentList "/select,`"$setupOut`"" }
