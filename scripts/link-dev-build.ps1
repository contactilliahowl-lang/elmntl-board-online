# ELMNTL Board Online - Desktop + Start Menu shortcuts "ELMNTL Board Online" pointing at
# target\release\elmntl-board-online.exe in this folder. Run again if the folder moves.
# Doesn't touch the local "ELMNTL Board" shortcuts or the .elmb file association.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\link-dev-build.ps1

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$exeDir = Join-Path $root "target\release"
$appExe = Join-Path $exeDir "elmntl-board-online.exe"
$icon = Join-Path $root "assets\icon.ico"
if (-not (Test-Path $appExe)) { Write-Host "Note: $appExe doesn't exist yet - build first." -ForegroundColor Yellow }

$shell = New-Object -ComObject WScript.Shell
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
foreach ($dir in @([Environment]::GetFolderPath("Desktop"), $startMenu)) {
    $path = Join-Path $dir "ELMNTL Board Online.lnk"
    $lnk = $shell.CreateShortcut($path)
    $lnk.TargetPath = $appExe
    $lnk.WorkingDirectory = $exeDir
    $lnk.IconLocation = "$icon,0"
    $lnk.Description = "ELMNTL Board Online"
    $lnk.Save()
    Write-Host "Shortcut: $path"
}
