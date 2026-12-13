# ELMNTL Board Online - publish a new version that everyone's app offers as an update.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\release.ps1 -Version 0.4.1 -Notes "What changed"
#
# 1. Sets the version in Cargo.toml.  2. Builds the portable zip.
# 3. Commits, tags vX.Y.Z and pushes to GitHub.  4. Creates the GitHub release with the zip.
# Apps that are open check every 6 hours (and on start) and show "Update to VX.Y.Z".

param([Parameter(Mandatory = $true)][string]$Version, [string]$Notes = "")
$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $root
$repo = "contactilliahowl-lang/elmntl-board-online"

if ($Version -notmatch '^\d+\.\d+\.\d+(-?[A-Za-z0-9]+)?$') { throw "Version must look like 0.7.0 or 0.7.0R" }
# Cargo.toml requires SemVer hyphen for suffixes (e.g. 0.7.0R -> 0.7.0-R).
$cargoVersion = $Version -replace '^(\d+\.\d+\.\d+)([A-Za-z])', '$1-$2'
# (git and gh print progress on stderr: don't let PowerShell 5 treat that as an error)
$ErrorActionPreference = "Continue"
$tags = gh release list --repo $repo --json tagName --jq ".[].tagName"
if ($LASTEXITCODE -ne 0) { throw "Can't reach GitHub with gh (run 'gh auth login')" }
if ($tags -contains "v$Version") { throw "v$Version is already released - pick a higher version." }

# 1. Version.
$toml = Join-Path $root "Cargo.toml"
$text = [IO.File]::ReadAllText($toml)
$re = [regex]'(?m)^version = "[^"]*"'
$text = $re.Replace($text, "version = `"$cargoVersion`"", 1)
[IO.File]::WriteAllText($toml, $text)
Write-Host "Version set to $Version (Cargo.toml: $cargoVersion)"

$signKey = if ($env:ELMNTL_SIGNING_KEY) { $env:ELMNTL_SIGNING_KEY } else { Join-Path $env:USERPROFILE ".elmntl-release-key.hex" }
if (-not (Test-Path $signKey)) { throw "Signing key missing at $signKey. Refusing to publish an unsigned release." }

# 2. Build the zips + signatures.
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "scripts\build-portable.ps1") -NoOpen
if ($LASTEXITCODE -ne 0) { throw "Build failed" }
$zip = Join-Path $root "dist\ELMNTL-Board-Online-win64.zip"
$zipSig = "$zip.sig"
$updateZip = Join-Path $root "dist\ELMNTL-Board-Online-update-win64.zip"
$updateZipSig = "$updateZip.sig"
$setup = Join-Path $root "dist\ELMNTL-Board-Online-Setup.exe"
foreach ($f in @($zip, $zipSig, $updateZip, $updateZipSig, $setup)) {
    if (-not (Test-Path $f)) { throw "Missing release artifact: $f" }
}

# 3. Commit + tag + push.
git add -A
git commit --allow-empty -m "Release v$Version" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "git commit failed" }
git tag "v$Version"
git push origin HEAD --follow-tags
if ($LASTEXITCODE -ne 0) { throw "git push failed" }

# 4. Release.
if (-not $Notes) { $Notes = "ELMNTL Board Online $Version" }
gh release create "v$Version" $setup $zip $zipSig $updateZip $updateZipSig --repo $repo --title "ELMNTL Board Online $Version" --notes $Notes
if ($LASTEXITCODE -ne 0) { throw "Creating the release failed" }
Write-Host "Released v$Version. Open apps will show the update popup within 10 minutes." -ForegroundColor Green
