# ELMNTL Board Online - dev loop: close the running app, rebuild, start the new build.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dev-run.ps1          (build + start)
#   ... dev-run.ps1 -Test        (also run cargo test before starting)
#   ... dev-run.ps1 -NoStart     (build only)
#
# The "ELMNTL Board Online" shortcuts point at target\release\elmntl-board-online.exe,
# so whatever this builds is what opens (.elmb files still open in the local app). Needs the toolchain that "Build and Install.bat"
# set up once (Rust + MinGW binutils for the GNU toolchain).

param([switch]$Test, [switch]$NoStart, [switch]$Force, [int]$WaitSeconds = 90)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $root

# Windows locks a running exe, so close it first. Close it like the X button does, so a
# board with unsaved changes shows "Save / Don't Save / Cancel" instead of losing work.
# -Force kills it without asking. ("ELMNTL Board Server" runs from its own copy of the exe
# under another name: it's never stopped here, and teammates stay connected.)
Get-Process -Name "elmntl-board-online" -ErrorAction SilentlyContinue | ForEach-Object {
    Write-Host "Closing running ELMNTL Board Online (pid $($_.Id))"
    if ($Force) {
        $_ | Stop-Process -Force
    } else {
        $_.CloseMainWindow() | Out-Null
        if (-not $_.WaitForExit(2000)) {
            Write-Host "It has unsaved changes - answer the Save / Don't Save / Cancel dialog in ELMNTL Board." -ForegroundColor Yellow
        }
    }
    if (-not $_.WaitForExit($WaitSeconds * 1000)) {
        throw "ELMNTL Board is still open (unsaved changes, or Cancel was chosen). Save or close it, then run this again."
    }
}

# Same toolchain choice as build-portable.ps1.
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) { $env:Path = "$cargoBin;$env:Path" }
$toolchain = "stable-x86_64-pc-windows-gnu"
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($vs) { $toolchain = "stable-x86_64-pc-windows-msvc" }
}
if ($toolchain -like "*gnu") {
    $binutils = Join-Path $env:LOCALAPPDATA "ELMNTL Board build tools\binutils"
    if (-not (Test-Path (Join-Path $binutils "dlltool.exe"))) { throw "MinGW binutils missing - run 'Build and Install.bat' once to set them up" }
    $env:Path = "$binutils;$env:Path"
}

& cargo "+$toolchain" build --release
if ($LASTEXITCODE -ne 0) { throw "Build failed" }
if ($Test) {
    & cargo "+$toolchain" test --release
    if ($LASTEXITCODE -ne 0) { throw "Tests failed" }
}

# The app looks for ffmpeg in an ffmpeg\ folder next to its exe.
$ffDst = Join-Path $root "target\release\ffmpeg\ffmpeg.exe"
$ffSrc = Join-Path $root "vendor\ffmpeg\ffmpeg.exe"
if (-not (Test-Path $ffDst) -and (Test-Path $ffSrc)) {
    New-Item -ItemType Directory -Force (Split-Path $ffDst) | Out-Null
    Copy-Item $ffSrc $ffDst
}

if (-not $NoStart) {
    $exe = Join-Path $root "target\release\elmntl-board-online.exe"
    Start-Process -FilePath $exe -WorkingDirectory (Split-Path $exe)
    Write-Host "Started $exe"
}
