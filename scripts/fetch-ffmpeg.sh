#!/usr/bin/env bash
# Download shared GPL builds of ffmpeg + ffprobe (BtbN/FFmpeg-Builds) into
# vendor/ffmpeg/<platform>/, where Ken finds them in debug builds and where
# the packaging scripts pick them up. Shared builds keep the codecs in one set
# of libav* libraries used by both programs, instead of a full copy in each:
#
#   <platform>/bin/ffmpeg, ffprobe   (+ the *.dll libraries on Windows)
#   <platform>/lib/libav*.so.*       (Linux; the binaries look in $ORIGIN/../lib)
#
#   scripts/fetch-ffmpeg.sh                      # linux-x86_64, FFmpeg 9.1 branch
#   PLATFORM=windows-x86_64 scripts/fetch-ffmpeg.sh
#
# For reproducible builds pin an exact archive and its checksum:
#   FFMPEG_URL=https://github.com/BtbN/FFmpeg-Builds/releases/download/<tag>/<file> \
#   FFMPEG_SHA256=<sha256> scripts/fetch-ffmpeg.sh
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
PLATFORM=${PLATFORM:-linux-x86_64}
BASE=https://github.com/BtbN/FFmpeg-Builds/releases/download/latest

case "$PLATFORM" in
  linux-x86_64)   DEFAULT_URL="$BASE/ffmpeg-n9.1-latest-linux64-gpl-shared-9.1.tar.xz" ;;
  windows-x86_64) DEFAULT_URL="$BASE/ffmpeg-n9.1-latest-win64-gpl-shared-9.1.zip" ;;
  *) echo "unsupported platform: $PLATFORM" >&2; exit 1 ;;
esac
URL=${FFMPEG_URL:-$DEFAULT_URL}
DEST="$ROOT/vendor/ffmpeg/$PLATFORM"

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "Downloading $URL"
curl -fL --retry 3 --progress-bar -o "$TMP/archive" "$URL"

SUM=$(sha256sum "$TMP/archive" | cut -d' ' -f1)
if [[ -n "${FFMPEG_SHA256:-}" && "$SUM" != "$FFMPEG_SHA256" ]]; then
  echo "checksum mismatch: expected $FFMPEG_SHA256, got $SUM" >&2
  exit 1
fi

mkdir -p "$TMP/x"
case "$URL" in
  *.zip) unzip -q "$TMP/archive" -d "$TMP/x" ;;
  *)     tar -xf "$TMP/archive" -C "$TMP/x" ;;
esac

rm -rf "$DEST"
mkdir -p "$DEST/bin"
found=0
while IFS= read -r -d '' f; do
  cp "$f" "$DEST/bin/"
  found=$((found + 1))
done < <(find "$TMP/x" -path '*/bin/*' -type f \( -name ffmpeg -o -name ffprobe -o -name ffmpeg.exe -o -name ffprobe.exe \) -print0)
if [[ $found -lt 2 ]]; then
  echo "ffmpeg/ffprobe not found in archive" >&2
  exit 1
fi
# Shared libraries (static builds have none): DLLs go next to the programs,
# .so files (with their version symlinks) into lib/.
find "$TMP/x" -path '*/bin/*' -type f -name '*.dll' -exec cp {} "$DEST/bin/" \;
mapfile -t SOS < <(find "$TMP/x" -maxdepth 3 -path '*/lib/*' -name '*.so*')
if [[ ${#SOS[@]} -gt 0 ]]; then
  mkdir -p "$DEST/lib"
  cp -P "${SOS[@]}" "$DEST/lib/"
fi
chmod +x "$DEST"/bin/ffmpeg* "$DEST"/bin/ffprobe*
LICENSE=$(find "$TMP/x" -maxdepth 2 -name 'LICENSE*' | head -n1 || true)
[[ -n "$LICENSE" ]] && cp "$LICENSE" "$DEST/LICENSE.txt"
printf 'url=%s\nsha256=%s\n' "$URL" "$SUM" > "$DEST/SOURCE"

echo "Installed into $DEST (sha256 $SUM)"
if [[ "$PLATFORM" == linux-* ]]; then
  "$DEST/bin/ffmpeg" -hide_banner -version | head -n1
fi
