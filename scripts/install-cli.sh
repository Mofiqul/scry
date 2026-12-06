#!/bin/sh
# Puts a `scry` command on your PATH that runs the app's binary, so `scry <path>` opens a tab in the
# running Scry (or starts it). Usage: scripts/install-cli.sh [app path] [bin dir]
set -eu
APP="${1:-/Applications/Scry.app}"
BIN_DIR="${2:-/usr/local/bin}"
TARGET="$APP/Contents/MacOS/scry"
[ -x "$TARGET" ] || { echo "No Scry at $APP (build it with scripts/bundle.sh --install)"; exit 1; }
if [ -w "$BIN_DIR" ]; then
    ln -sf "$TARGET" "$BIN_DIR/scry"
else
    echo "Linking $BIN_DIR/scry needs administrator rights:"
    sudo ln -sf "$TARGET" "$BIN_DIR/scry"
fi
echo "Installed $BIN_DIR/scry -> $TARGET"
