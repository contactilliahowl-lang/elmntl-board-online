Put ffmpeg (ffmpeg.exe on Windows) here before building an installer so it ships with the app.
scripts/fetch-ffmpeg.ps1 (Windows) or scripts/fetch-ffmpeg.sh (macOS) does it for you.
Without it, the app finds ffmpeg on PATH/Homebrew or downloads it on first launch.
