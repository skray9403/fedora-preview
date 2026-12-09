#!/usr/bin/env bash
set -euo pipefail

BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/applications"

mkdir -p "$BIN_DIR" "$APP_DIR"
install -m 755 preview-app "$BIN_DIR/preview-app"
install -m 755 preview-ml-worker "$BIN_DIR/preview-ml-worker"
install -m 644 io.github.fedora_preview.App.desktop "$APP_DIR/io.github.fedora_preview.App.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" || true
fi

echo "Installed Fedora Preview to $BIN_DIR and desktop entry to $APP_DIR."
echo "Make sure $BIN_DIR is in your PATH."
