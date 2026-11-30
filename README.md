<p align="center">
  <img src="data/icons/hicolor/scalable/apps/io.github.ken.Ken.svg" width="128" alt="Ken">
</p>

<h1 align="center">Ken</h1>

<p align="center">A lightweight video and audio trimmer and merger for Linux and Windows.</p>

<p align="center">
  <a href="https://github.com/nvhai245/ken/releases/latest"><img src="https://img.shields.io/github/v/release/nvhai245/ken" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/nvhai245/ken" alt="License"></a>
</p>

<p align="center">
  <img src="docs/screenshot.png" alt="Ken" width="100%">
</p>

## Features

- Import any format FFmpeg can read
- Arrange and trim clips on a five-track timeline with snapping
- Per-track mute, hide and volume
- Live preview with synchronized audio and frame scrubbing
- Export the whole timeline or a selected range to MP4, MP3 or the source format

## Install

Download the latest version from the [Releases page](https://github.com/nvhai245/ken/releases/latest):

- **Linux:** `Ken-<version>-linux-x86_64.AppImage`
- **Windows:** `Ken-<version>-windows-x86_64-portable.zip`

Releases bundle a slim build of FFmpeg 9.1 that includes all native codecs and formats plus
x264, x265, LAME, Opus, libvpx and dav1d, without network protocols, devices or hardware
acceleration. No other dependencies are required.

## Building

Requires Rust, GTK 4 and libadwaita 1.6+.

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev
scripts/fetch-ffmpeg.sh
cargo run --release
```

## License

[GPL-3.0-or-later](LICENSE)
