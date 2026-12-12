# Moves the server's boards to another folder (drive). The studio link stays the same.
# The old folder isn't touched: delete its boards yourself when all is well.
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\move-boards.ps1 -To "D:\ELMNTL BOARD SERVER"
param(
    [Parameter(Mandatory)][string]$To,
    [string]$AppDir = "$env:LOCALAPPDATA\ELMNTL Board Online"
)
$ErrorActionPreference = 'Stop'
$cfgFile = Join-Path $AppDir 'server.json'
$exe = Join-Path $AppDir 'server\ELMNTL Board Server.exe'
$cfg = [IO.File]::ReadAllText($cfgFile) | ConvertFrom-Json
$from = $cfg.root
$To = [IO.Path]::GetFullPath($To).TrimEnd('\')
if ($from.TrimEnd('\') -eq $To) { Write-Host 'The boards are already there.'; exit 0 }
if ((Test-Path -LiteralPath $To) -and (Get-ChildItem -LiteralPath $To -Force)) { throw "$To isn't empty" }
New-Item -ItemType Directory -Force $To | Out-Null

function Get-Boards { Get-ChildItem -LiteralPath $from -Directory -Force | Where-Object { (Test-Path -LiteralPath (Join-Path $_.FullName 'board.json')) -or (Test-Path -LiteralPath (Join-Path $_.FullName 'backups')) } }
function Copy-Boards {
    foreach ($b in Get-Boards) {
        robocopy $b.FullName (Join-Path $To $b.Name) /MIR /COPY:DAT /DCOPY:DAT /R:3 /W:1 /NFL /NDL /NJH /NJS /NP | Out-Null
        if ($LASTEXITCODE -ge 8) { throw "Couldn't copy $($b.FullName)" }
    }
}
function Get-Running { Get-Process | Where-Object { $_.Path -eq $exe } }
# Names and sizes (board.json: contents) have to be the same in both places.
function Compare-Boards {
    foreach ($b in Get-Boards) {
        $new = Join-Path $To $b.Name
        $a = @(Get-ChildItem -LiteralPath $b.FullName -Recurse -File -Force)
        if ($a.Count -ne @(Get-ChildItem -LiteralPath $new -Recurse -File -Force).Count) { return "different number of files in $($b.Name)" }
        foreach ($f in $a) {
            $g = $new + $f.FullName.Substring($b.FullName.Length)
            if (-not (Test-Path -LiteralPath $g) -or (Get-Item -LiteralPath $g -Force).Length -ne $f.Length) { return "$g is missing or incomplete" }
            if ($f.Extension -eq '.json' -and (Get-FileHash -LiteralPath $f.FullName).Hash -ne (Get-FileHash -LiteralPath $g).Hash) { return "$g is different" }
        }
    }
}

$need = (Get-Boards | Get-ChildItem -Recurse -File -Force | Measure-Object Length -Sum).Sum
$free = (New-Object IO.DriveInfo ([IO.Path]::GetPathRoot($To))).AvailableFreeSpace
if ($free -lt $need + 5GB) { throw 'Not enough free space there' }

Write-Host ("Copying {0:N2} GB (the server keeps running)..." -f ($need / 1GB))
Copy-Boards

$wasRunning = [bool](Get-Running)
$t = Get-Date
if ($wasRunning) {
    Write-Host 'Stopping the server for a moment...'
    [IO.File]::WriteAllText((Join-Path $AppDir 'server\quit'), '')
    while (Get-Running) {
        if (((Get-Date) - $t).TotalSeconds -gt 30) { throw "The server doesn't stop. Nothing was changed." }
        Start-Sleep -Milliseconds 200
    }
}
try {
    Copy-Boards
    $bad = Compare-Boards
    if ($bad) { throw $bad }
    $cfg.root = $To
    Copy-Item -LiteralPath $cfgFile "$cfgFile.before-move" -Force
    $studio = Join-Path $from 'studio.json'
    if (Test-Path -LiteralPath $studio) { Copy-Item -LiteralPath $studio $To -Force }
    [IO.File]::WriteAllText("$cfgFile.tmp", ($cfg | ConvertTo-Json))   # (no BOM)
    Move-Item -LiteralPath "$cfgFile.tmp" $cfgFile -Force
} finally {
    # Also if something failed: then it goes on from the old folder.
    if ($wasRunning) { Start-Process -FilePath $exe -ArgumentList '--server', '--tray' -WorkingDirectory (Split-Path $exe) }
}
Write-Host ("Server started again after {0:N1} s, boards in {1}" -f ((Get-Date) - $t).TotalSeconds, $To)

Write-Host 'Comparing every file with the original...'
$bad = $null
foreach ($b in Get-Boards) {
    $media = Join-Path $b.FullName 'media'
    if (-not (Test-Path -LiteralPath $media)) { continue }
    foreach ($f in Get-ChildItem -LiteralPath $media -File -Force) {
        $g = Join-Path (Join-Path (Join-Path $To $b.Name) 'media') $f.Name
        if (-not (Test-Path -LiteralPath $g) -or (Get-FileHash -LiteralPath $f.FullName).Hash -ne (Get-FileHash -LiteralPath $g).Hash) { $bad = $g; Write-Host "DIFFERENT: $g" }
    }
}
if ($bad) { Write-Host 'Some files are different: keep the old folder.'; exit 1 }
Write-Host "All files are identical. DONE. The old copy is still in $from"
