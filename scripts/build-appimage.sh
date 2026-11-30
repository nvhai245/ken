#!/usr/bin/env bash
# Build Ken-x86_64.AppImage: release binary + bundled ffmpeg/ffprobe + GTK4 /
# libadwaita (via linuxdeploy and its GTK plugin).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

APP_ID=io.github.ken.Ken
FF="$ROOT/vendor/ffmpeg/linux-x86_64"
BUILD="$ROOT/target/appimage"
APPDIR="$BUILD/AppDir"
TOOLS="$BUILD/tools"

[[ -x "$FF/bin/ffmpeg" && -x "$FF/bin/ffprobe" ]] || "$ROOT/scripts/fetch-ffmpeg.sh"

cargo build --release

rm -rf "$APPDIR"
install -Dm755 target/release/ken            "$APPDIR/usr/bin/ken"
install -Dm755 "$FF/bin/ffmpeg"              "$APPDIR/usr/bin/ffmpeg"
install -Dm755 "$FF/bin/ffprobe"             "$APPDIR/usr/bin/ffprobe"
# Shared ffmpeg libraries, under their soname (libavcodec.so.63); the binaries
# find them through RPATH $ORIGIN/../lib.
for so in "$FF"/lib/*.so.*; do
  name=$(basename "$so")
  if [[ "$name" =~ \.so\.[0-9]+$ ]]; then
    install -Dm755 "$so" "$APPDIR/usr/lib/$name"
  fi
done
install -Dm644 "data/$APP_ID.desktop"        "$APPDIR/usr/share/applications/$APP_ID.desktop"
install -Dm644 "data/$APP_ID.metainfo.xml"   "$APPDIR/usr/share/metainfo/$APP_ID.metainfo.xml"
install -Dm644 "data/icons/hicolor/scalable/apps/$APP_ID.svg" \
               "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -Dm644 "data/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg" \
               "$APPDIR/usr/share/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg"
install -Dm644 LICENSE                       "$APPDIR/usr/share/licenses/ken/LICENSE"
[[ -f "$FF/LICENSE.txt" ]] && install -Dm644 "$FF/LICENSE.txt" "$APPDIR/usr/share/licenses/ffmpeg/LICENSE.txt"
[[ -f "$FF/SOURCE" ]] && install -Dm644 "$FF/SOURCE" "$APPDIR/usr/share/licenses/ffmpeg/SOURCE"

mkdir -p "$TOOLS"
if [[ ! -x "$TOOLS/linuxdeploy-x86_64.AppImage" ]]; then
  curl -fL --retry 3 -o "$TOOLS/linuxdeploy-x86_64.AppImage" \
    https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage
  chmod +x "$TOOLS/linuxdeploy-x86_64.AppImage"
fi
if [[ ! -x "$TOOLS/linuxdeploy-plugin-gtk.sh" ]]; then
  curl -fL --retry 3 -o "$TOOLS/linuxdeploy-plugin-gtk.sh" \
    https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/master/linuxdeploy-plugin-gtk.sh
  chmod +x "$TOOLS/linuxdeploy-plugin-gtk.sh"
fi
if [[ ! -s "$TOOLS/runtime-x86_64" ]]; then
  curl -fL --retry 3 -o "$TOOLS/runtime-x86_64" \
    https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64
fi

export PATH="$TOOLS:$PATH"
export LDAI_RUNTIME_FILE="$TOOLS/runtime-x86_64"  # appimagetool would otherwise download it itself
export APPIMAGE_EXTRACT_AND_RUN=1   # no FUSE needed to run linuxdeploy itself
export DEPLOY_GTK_VERSION=4
export NO_STRIP=1                   # newer toolchains emit sections linuxdeploy's strip can't handle
# Lets linuxdeploy resolve the ffmpeg libraries' dependencies on each other.
export LD_LIBRARY_PATH="$APPDIR/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

LD=("$TOOLS/linuxdeploy-x86_64.AppImage" --appdir "$APPDIR"
    --executable "$APPDIR/usr/bin/ken"
    --desktop-file "$APPDIR/usr/share/applications/$APP_ID.desktop"
    --icon-file "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg")

# 1) Populate the AppDir (libraries, GTK data, AppRun hooks).
"${LD[@]}" --plugin gtk

# 2) The GTK plugin forces the X11 backend; GTK4 works fine on Wayland.
HOOK="$APPDIR/apprun-hooks/linuxdeploy-plugin-gtk.sh"
[[ -f "$HOOK" ]] && sed -i '/GDK_BACKEND=x11/d' "$HOOK"

# 3) Pack.
cd "$BUILD"
OUTPUT="Ken-x86_64.AppImage" "${LD[@]}" --output appimage
mv -f "$BUILD/Ken-x86_64.AppImage" "$ROOT/Ken-x86_64.AppImage"
echo "Built $ROOT/Ken-x86_64.AppImage"
