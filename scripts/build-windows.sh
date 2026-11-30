#!/usr/bin/env bash
# Build Ken-windows-x86_64-portable.zip: a portable folder with ken.exe, the GTK4 /
# libadwaita DLLs and data it needs, and bundled ffmpeg.exe / ffprobe.exe.
#
# Run from an MSYS2 UCRT64 shell with these packages installed:
#   pacman -S --needed git zip unzip mingw-w64-ucrt-x86_64-{rust,gcc,pkgconf,gtk4,libadwaita,librsvg}
#
# Layout (flat, so GLib/GTK treat the folder as their install prefix):
#   Ken/ken.exe, *.dll, ffmpeg.exe, ffprobe.exe (+ ffmpeg's avcodec-*.dll etc.)
#   Ken/lib/gdk-pixbuf-2.0/   image loaders (SVG icons)
#   Ken/share/                GSettings schemas, icon themes, licenses
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

APP_ID=io.github.ken.Ken
PREFIX=${MINGW_PREFIX:-/ucrt64}
FF="$ROOT/vendor/ffmpeg/windows-x86_64"
DIST="$ROOT/target/windows"
OUT="$DIST/Ken"
ZIP="Ken-windows-x86_64-portable.zip"

[[ -d "$PREFIX/bin" ]] || { echo "run this from an MSYS2 UCRT64 shell" >&2; exit 1; }
[[ -f "$FF/bin/ffmpeg.exe" && -f "$FF/bin/ffprobe.exe" ]] || PLATFORM=windows-x86_64 "$ROOT/scripts/fetch-ffmpeg.sh"

cargo build --release

rm -rf "$OUT"
mkdir -p "$OUT"
cp target/release/ken.exe "$FF/bin/ffmpeg.exe" "$FF/bin/ffprobe.exe" "$OUT/"
# Shared ffmpeg DLLs (avcodec-*.dll, ...) go next to ffmpeg.exe.
find "$FF/bin" -maxdepth 1 -name '*.dll' -exec cp {} "$OUT/" \;

# GTK data: pixbuf loaders, GSettings schemas, icon themes.
PIXBUF=lib/gdk-pixbuf-2.0/2.10.0
mkdir -p "$OUT/$PIXBUF" "$OUT/share/glib-2.0" "$OUT/share/icons"
cp -r "$PREFIX/$PIXBUF/loaders" "$OUT/$PIXBUF/"
cp -r "$PREFIX/share/glib-2.0/schemas" "$OUT/share/glib-2.0/"
glib-compile-schemas "$OUT/share/glib-2.0/schemas"
cp -r "$PREFIX/share/icons/Adwaita" "$PREFIX/share/icons/hicolor" "$OUT/share/icons/"
install -Dm644 "data/icons/hicolor/scalable/apps/$APP_ID.svg" "$OUT/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -Dm644 "data/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg" \
               "$OUT/share/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg"
gtk4-update-icon-cache -q -t -f "$OUT/share/icons/hicolor" || true
gtk4-update-icon-cache -q -t -f "$OUT/share/icons/Adwaita" || true

# loaders.cache with paths relative to the folder, so it works wherever it is unzipped.
(cd "$OUT" && "$PREFIX/bin/gdk-pixbuf-query-loaders.exe" "$PIXBUF"/loaders/*.dll) \
  | sed -e 's#\\\\#/#g' -e "s#\"[^\"]*/\\($PIXBUF/loaders/[^\"]*\\)\"#\"\\1\"#" \
  > "$OUT/$PIXBUF/loaders.cache"

# Every DLL from the MSYS2 prefix that the executables and loaders depend on.
mapfile -t BINS < <(find "$OUT" -maxdepth 1 -name '*.exe' ! -name 'ff*.exe'; find "$OUT/lib" -name '*.dll')
ldd "${BINS[@]}" | awk -v p="$PREFIX/bin/" 'index($3, p) == 1 { print $3 }' | sort -u | while read -r dll; do
  cp -n "$dll" "$OUT/"
done
# The loaders' dependencies may pull in more DLLs; repeat until nothing new appears.
while :; do
  new=$(ldd "$OUT"/*.dll | awk -v p="$PREFIX/bin/" 'index($3, p) == 1 { print $3 }' | sort -u |
        while read -r dll; do [[ -e "$OUT/$(basename "$dll")" ]] || echo "$dll"; done)
  [[ -z "$new" ]] && break
  for dll in $new; do cp "$dll" "$OUT/"; done
done

install -Dm644 LICENSE "$OUT/share/licenses/ken/LICENSE"
[[ -f "$FF/LICENSE.txt" ]] && install -Dm644 "$FF/LICENSE.txt" "$OUT/share/licenses/ffmpeg/LICENSE.txt"
[[ -f "$FF/SOURCE" ]] && install -Dm644 "$FF/SOURCE" "$OUT/share/licenses/ffmpeg/SOURCE"

rm -f "$ROOT/$ZIP"
(cd "$DIST" && zip -qr9 "$ROOT/$ZIP" Ken)
echo "Built $ROOT/$ZIP ($(find "$OUT" -maxdepth 1 -name '*.dll' | wc -l) DLLs)"
