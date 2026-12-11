# Downloads a static ffmpeg build into vendor\ffmpeg (once).
$ErrorActionPreference = "Stop"
$dest = Join-Path $PSScriptRoot "..\vendor\ffmpeg"
if (Test-Path (Join-Path $dest "ffmpeg.exe")) { Write-Host "ffmpeg already in vendor\ffmpeg"; exit 0 }
$zip = Join-Path $env:TEMP "ffmpeg-essentials.zip"
Write-Host "Downloading ffmpeg..."
Invoke-WebRequest "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip" -OutFile $zip
$tmp = Join-Path $env:TEMP "ffmpeg-unpack"
if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force }
Expand-Archive $zip -DestinationPath $tmp
$exe = Get-ChildItem $tmp -Recurse -Filter ffmpeg.exe | Select-Object -First 1
Copy-Item $exe.FullName (Join-Path $dest "ffmpeg.exe")
Write-Host "ffmpeg ready in vendor\ffmpeg"
