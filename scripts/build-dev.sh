#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PLUGIN_DIR="$ROOT_DIR/plugins/todo-plus"
BIN_DIR="$PLUGIN_DIR/.winc-bin"
PROFILE="${1:-debug}"

cd "$ROOT_DIR"

if [[ "$PROFILE" == "release" ]]; then
  cargo build --release
  SRC_BIN="$ROOT_DIR/target/release/winc-todo-plus"
else
  cargo build
  SRC_BIN="$ROOT_DIR/target/debug/winc-todo-plus"
fi

mkdir -p "$BIN_DIR"
# Atomic replace with a fresh inode so macOS Apple Silicon never hits stale cs_blob SIGKILL (-9).
TMP_BIN="$BIN_DIR/.winc-todo-plus.tmp.$$"
cp "$SRC_BIN" "$TMP_BIN"
chmod +x "$TMP_BIN"
mv -f "$TMP_BIN" "$BIN_DIR/winc-todo-plus"
echo "Installed binary to $BIN_DIR/winc-todo-plus"

WINC_BIN=""
if command -v winc >/dev/null 2>&1; then
  WINC_BIN="$(command -v winc)"
elif [[ -x "/Applications/Winc.app/Contents/MacOS/winc" ]]; then
  WINC_BIN="/Applications/Winc.app/Contents/MacOS/winc"
fi

if [[ -n "$WINC_BIN" ]]; then
  echo "Running: $WINC_BIN plugin check $PLUGIN_DIR"
  "$WINC_BIN" plugin check "$PLUGIN_DIR"
fi
