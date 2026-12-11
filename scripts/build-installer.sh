#!/bin/sh
# macOS: builds dist/ELMNTL Board_<version>_<arch>.dmg with ffmpeg bundled.
# Run from the project folder:  sh scripts/build-installer.sh
set -e
sh "$(dirname "$0")/fetch-ffmpeg.sh"
command -v cargo-packager >/dev/null 2>&1 || cargo install cargo-packager --locked
cargo packager --release --formats dmg
echo "Done. Installer is in the dist folder."
