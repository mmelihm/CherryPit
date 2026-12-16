#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

cargo build --release -p updater-gui

APPDIR="$ROOT_DIR/dist/CherryPit.AppDir"
rm -rf "$APPDIR"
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

printf "#!/usr/bin/env bash\nHERE=\"\$(dirname \"\$(readlink -f \"\${0}\")\")\"\nexport LD_LIBRARY_PATH=\"\${HERE}/usr/lib:\${LD_LIBRARY_PATH:-}\"\nexec \"\${HERE}/usr/bin/cherrypit\" \"\$@\"\n" > "$APPDIR/AppRun"
chmod +x "$APPDIR/AppRun"

TOOL="$ROOT_DIR/dist/appimagetool-x86_64.AppImage"
if [[ ! -x "$TOOL" ]]; then
    curl -fL "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" -o "$TOOL"
    chmod +x "$TOOL"
fi

ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" "$APPDIR" "$ROOT_DIR/dist/CherryPit-x86_64.AppImage"
rm -rf "$APPDIR"
echo "HAZIR: $ROOT_DIR/dist/CherryPit-x86_64.AppImage"
