#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release --locked -p updater-gui

DIST_DIR="$ROOT_DIR/dist"
mkdir -p "$DIST_DIR"
BUILD_DIR="$(mktemp -d "$DIST_DIR/.cherrypit-build.XXXXXX")"
trap 'rm -rf -- "$BUILD_DIR"' EXIT

APPDIR="$BUILD_DIR/CherryPit.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib" "$APPDIR/usr/share/icons/hicolor/scalable/apps"

cp target/release/updater-gui "$APPDIR/usr/bin/cherrypit"
chmod +x "$APPDIR/usr/bin/cherrypit"

cp assets/cherrypit.svg "$APPDIR/cherrypit.svg"
[ -f assets/cherrypit.png ] && cp assets/cherrypit.png "$APPDIR/cherrypit.png"
cp assets/cherrypit.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/cherrypit.svg"

printf "[Desktop Entry]\nName=CherryPit\nComment=Linux App Center & System Updater\nExec=cherrypit\nIcon=cherrypit\nTerminal=false\nType=Application\nCategories=System;PackageManager;\n" > "$APPDIR/cherrypit.desktop"

EXCLUDE_REGEX="(libc\.so|libm\.so|libdl\.so|librt\.so|libpthread\.so|ld-linux|libGL|libEGL|libvulkan|libdrm|libgbm|libwayland|libX11|libxcb|libxkbcommon|libfontconfig|libfreetype|libgcc_s|libstdc\+\+)"

ldd "$APPDIR/usr/bin/cherrypit" | awk "/=> \// {print \$3}" | while read -r lib; do
    base="$(basename "$lib")"
    if [[ ! "$base" =~ $EXCLUDE_REGEX ]]; then
        cp -nL "$lib" "$APPDIR/usr/lib/" 2>/dev/null || true
    fi
done

printf "#!/usr/bin/env bash\nHERE=\"\$(dirname \"\$(readlink -f \"\${0}\")\")\"\nexport LD_LIBRARY_PATH=\"\${HERE}/usr/lib\${LD_LIBRARY_PATH:+:\${LD_LIBRARY_PATH}}\"\nexec \"\${HERE}/usr/bin/cherrypit\" \"\$@\"\n" > "$APPDIR/AppRun"
chmod +x "$APPDIR/AppRun"

TOOL="$DIST_DIR/appimagetool-x86_64.AppImage"
APPIMAGETOOL_SHA256="e8c1169c4af66c3184d7ee110713d4be04befe671fa358e2c1591ee840553b03"
if [[ ! -x "$TOOL" ]]; then
    TOOL="$BUILD_DIR/appimagetool-x86_64.AppImage"
    curl -fL "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" -o "$TOOL"
    chmod +x "$TOOL"
fi
printf '%s  %s\n' "$APPIMAGETOOL_SHA256" "$TOOL" | sha256sum --check --status || {
    echo "appimagetool checksum mismatch; refusing to run it." >&2
    exit 1
}

OUTPUT="$BUILD_DIR/CherryPit-x86_64.AppImage"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" "$APPDIR" "$OUTPUT"
mv -- "$OUTPUT" "$DIST_DIR/CherryPit-x86_64.AppImage"
echo "HAZIR: $DIST_DIR/CherryPit-x86_64.AppImage"
