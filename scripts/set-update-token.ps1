# ELMNTL Board Online - save the read-only GitHub token that lets the app download updates.
# It goes into secrets\update-token.txt (never uploaded) and is built into the app.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\set-update-token.ps1

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$file = Join-Path $root "secrets\update-token.txt"
Write-Host "Paste the token (starts with github_pat_) and press Enter:"
$secure = Read-Host -AsSecureString
$token = [Runtime.InteropServices.Marshal]::PtrToStringAuto([Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)).Trim()
if (-not $token) { throw "Nothing pasted." }

# Check it can read the releases repo.
$headers = @{ Authorization = "Bearer $token"; "User-Agent" = "elmntl-board-online"; Accept = "application/vnd.github+json" }
try {
    $repo = Invoke-RestMethod -Headers $headers -Uri "https://api.github.com/repos/contactilliahowl-lang/elmntl-board-online"
    Write-Host "Token works: can read $($repo.full_name)" -ForegroundColor Green
} catch {
    throw "GitHub refused this token for the repo ($($_.Exception.Message)). Check: Repository access = elmntl-board-online, Permissions > Contents = Read-only."
}
New-Item -ItemType Directory -Force (Split-Path $file) | Out-Null
[IO.File]::WriteAllText($file, $token)
Write-Host "Saved to $file. Builds from now on can update themselves."
