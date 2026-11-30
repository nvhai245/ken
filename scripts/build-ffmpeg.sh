#!/usr/bin/env bash
# Build a slim, shared ffmpeg + ffprobe from source into vendor/ffmpeg/<platform>/
# (same layout as fetch-ffmpeg.sh: bin/ + lib/ on Linux, bin/ with DLLs on Windows).
# The release packages are built from this; fetch-ffmpeg.sh's full build is fine
# for development.
#
# Kept: every native demuxer, decoder, parser, filter, encoder and muxer, plus
#   x264, x265, LAME, Opus, libvpx, dav1d and zlib.
# Dropped: all other external libraries, network protocols (only file and pipe
#   remain), capture and output devices (only the lavfi input, which the tests
#   use to generate media), hardware acceleration and ffplay.
#
# Linux (Debian/Ubuntu):
#   apt install build-essential nasm pkg-config patchelf libx264-dev libx265-dev \
#     libmp3lame-dev libopus-dev libvpx-dev libdav1d-dev zlib1g-dev
# Windows (MSYS2 UCRT64 shell):
#   pacman -S --needed make diffutils mingw-w64-ucrt-x86_64-{gcc,pkgconf,nasm,x264,x265,lame,opus,libvpx,dav1d,zlib}
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSION=9.1
SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
URL="https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.xz"

case "$(uname -s)" in
  Linux)                PLATFORM=linux-x86_64 ;;
  MINGW*|MSYS*|CYGWIN*) PLATFORM=windows-x86_64 ;;
  *) echo "unsupported build host: $(uname -s)" >&2; exit 1 ;;
esac
DEST="$ROOT/vendor/ffmpeg/$PLATFORM"
BUILD="$ROOT/target/ffmpeg-build"

CONFIG=(
  --enable-gpl
  --enable-shared --disable-static
  --disable-autodetect          # use only the libraries listed here
  --disable-doc --disable-ffplay
  --disable-indevs --enable-indev=lavfi --disable-outdevs   # lavfi: test media
  --disable-network --disable-protocols --enable-protocol=file,pipe
  --disable-debug
  --enable-zlib
  --enable-libx264 --enable-libx265
  --enable-libmp3lame --enable-libopus --enable-libvpx --enable-libdav1d
)

mkdir -p "$BUILD"
cd "$BUILD"
if [[ ! -f "ffmpeg-$VERSION.tar.xz" ]]; then
  curl -fL --retry 3 -o "ffmpeg-$VERSION.tar.xz.part" "$URL"
  mv "ffmpeg-$VERSION.tar.xz.part" "ffmpeg-$VERSION.tar.xz"
fi
echo "$SHA256  ffmpeg-$VERSION.tar.xz" | sha256sum -c -
rm -rf "ffmpeg-$VERSION"
tar -xf "ffmpeg-$VERSION.tar.xz"
cd "ffmpeg-$VERSION"

./configure --prefix="$BUILD/install" "${CONFIG[@]}"
make -j"$(nproc)"
rm -rf "$BUILD/install"
make install

rm -rf "$DEST"
mkdir -p "$DEST/bin"
if [[ "$PLATFORM" == windows-* ]]; then
  cp "$BUILD"/install/bin/{ffmpeg,ffprobe}.exe "$BUILD"/install/bin/*.dll "$DEST/bin/"
  strip --strip-unneeded "$DEST"/bin/*.dll
else
  cp "$BUILD"/install/bin/{ffmpeg,ffprobe} "$DEST/bin/"
  mkdir -p "$DEST/lib"
  cp -P "$BUILD"/install/lib/*.so* "$DEST/lib/"
  strip --strip-unneeded "$DEST"/lib/*.so.*.*
  # Find the libav* libraries next to the binaries, wherever the folder ends up.
  patchelf --set-rpath '$ORIGIN/../lib' "$DEST"/bin/{ffmpeg,ffprobe}
  for so in "$DEST"/lib/*.so.*.*; do patchelf --set-rpath '$ORIGIN' "$so"; done
fi
cp COPYING.GPLv2 "$DEST/LICENSE.txt"
printf 'url=%s\nsha256=%s\nconfigure=%s\n' "$URL" "$SHA256" "${CONFIG[*]}" > "$DEST/SOURCE"

du -sh "$DEST"
"$DEST/bin/ffmpeg" -hide_banner -version | head -n1
