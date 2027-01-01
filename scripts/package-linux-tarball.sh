#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

TARGET="${1:?Usage: package-linux-tarball.sh TARGET [BINARY] [OUTPUT]}"
[[ "$TARGET" =~ ^[[:alnum:]._-]+$ ]] || {
    echo "Invalid target triple: $TARGET" >&2
    exit 2
}
BINARY="${2:-target/$TARGET/release/updater-gui}"
OUTPUT="${3:-dist/CherryPit-$TARGET.tar.gz}"

if [[ ! -x "$BINARY" ]]; then
    echo "Executable not found: $BINARY" >&2
    exit 1
fi

BUILD_DIR="$(mktemp -d)"
trap 'rm -rf -- "$BUILD_DIR"' EXIT
STAGE_DIR="$BUILD_DIR/root"

install -Dm755 "$BINARY" "$STAGE_DIR/usr/bin/cherrypit"
install -Dm644 assets/cherrypit.svg "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps/cherrypit.svg"
install -Dm644 LICENSE "$STAGE_DIR/usr/share/licenses/cherrypit/LICENSE"
install -Dm644 /dev/stdin "$STAGE_DIR/usr/share/applications/cherrypit.desktop" <<'DESKTOP'
[Desktop Entry]
Name=CherryPit
Comment=Linux App Center & System Updater
Exec=cherrypit
Icon=cherrypit
Terminal=false
Type=Application
Categories=System;PackageManager;
DESKTOP
cat > "$STAGE_DIR/README-INSTALL.txt" <<'INSTALL'
CherryPit Linux binary

Extract this archive and run usr/bin/cherrypit. For a per-user installation:

install -Dm755 usr/bin/cherrypit "$HOME/.local/bin/cherrypit"
install -Dm644 usr/share/applications/cherrypit.desktop \
  "$HOME/.local/share/applications/cherrypit.desktop"
install -Dm644 usr/share/icons/hicolor/scalable/apps/cherrypit.svg \
  "$HOME/.local/share/icons/hicolor/scalable/apps/cherrypit.svg"

This archive is for the target architecture in its filename and requires a
glibc-based Linux system with its GUI runtime libraries.
INSTALL

mkdir -p "$(dirname "$OUTPUT")"
tar -C "$STAGE_DIR" -czf "$OUTPUT" README-INSTALL.txt usr
echo "Created $OUTPUT"
