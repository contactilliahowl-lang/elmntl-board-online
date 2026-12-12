#!/bin/bash
# ELMNTL Grab - helper installer for macOS (works for Chrome and Zen)
cd "$(dirname "$0")"

PY=""
for c in python3.14 python3.13 python3.12 python3.11 python3.10 \
         /opt/homebrew/bin/python3 /usr/local/bin/python3 \
         /Library/Frameworks/Python.framework/Versions/Current/bin/python3 python3; do
  p=$(command -v "$c" 2>/dev/null) || continue
  if "$p" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)' 2>/dev/null; then PY="$p"; break; fi
done

if [ -z "$PY" ]; then
  echo "ELMNTL Grab needs Python 3.10 or newer, and this Mac doesn't have it yet."
  echo
  if command -v brew >/dev/null 2>&1; then
    read -p "Install it now with Homebrew (brew install python)? [Y/n] " a
    if [ "$a" != "n" ] && [ "$a" != "N" ]; then
      brew install python && PY=$(brew --prefix)/bin/python3
    fi
  fi
  if [ -z "$PY" ]; then
    echo "Opening python.org - install the latest macOS version, then run this file again."
    open "https://www.python.org/downloads/macos/"
    echo; read -p "Press Enter to close..." _; exit 1
  fi
fi

echo "Using $PY ($("$PY" --version))"
"$PY" install.py "$@"
echo
read -p "Press Enter to close..." _
