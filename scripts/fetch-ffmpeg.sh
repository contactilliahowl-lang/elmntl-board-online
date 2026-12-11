#!/bin/sh
# Copies ffmpeg into vendor/ffmpeg (uses Homebrew's if present, else installs it).
set -e
DEST="$(dirname "$0")/../vendor/ffmpeg"
[ -x "$DEST/ffmpeg" ] && { echo "ffmpeg already in vendor/ffmpeg"; exit 0; }
FF="$(command -v ffmpeg || true)"
if [ -z "$FF" ]; then
  command -v brew >/dev/null 2>&1 || { echo "Install Homebrew (brew.sh) or put an ffmpeg binary in vendor/ffmpeg"; exit 1; }
  brew install ffmpeg
  FF="$(command -v ffmpeg)"
fi
echo "Note: Homebrew's ffmpeg links to Homebrew libraries. For a fully standalone app,"
echo "drop a static build (e.g. from https://www.osxexperts.net) into vendor/ffmpeg instead."
cp "$FF" "$DEST/ffmpeg"
echo "ffmpeg ready in vendor/ffmpeg"
