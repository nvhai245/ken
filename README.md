# Ken

A lightweight video and audio **trimmer and merger** for GNOME, written in Rust
with GTK 4 and libadwaita. All media work is done by bundled `ffmpeg` /
`ffprobe` executables.

- Import any number of files: anything FFmpeg can read (file dialog, drag and drop, or `ken file…`)
- **5-track timeline**: drag clips left/right and between tracks, trim either edge,
  snapping to clip edges and the playhead (hold <kbd>Shift</kbd> to bypass), and
  per-track mute, hide and volume (0–200 %), with undo/redo
- **Export range**: drag the start and end handles under the time ruler (or press
  <kbd>I</kbd> / <kbd>O</kbd> at the playhead) to export only part of the timeline
- **Live preview** with synchronized audio and frame scrubbing: moving the
  playhead during playback shows frames as you drag, then plays on from there
- **Export** the timeline (or the selected range) into one file: keep a source's original format, or use
  MP4 (H.264/AAC) for video or MP3 for audio-only projects

Compositing rule: the top-most visible track wins (every clip is letterboxed to
the output canvas, which comes from the first video clip). Audio from all unmuted
tracks is mixed.

## Shortcuts

| Key | Action |
| --- | --- |
| <kbd>Space</kbd> | Play / pause |
| <kbd>←</kbd> / <kbd>→</kbd> | Step one frame (<kbd>Shift</kbd>: one second) |
| <kbd>Home</kbd> / <kbd>End</kbd> | Go to start / end |
| <kbd>Delete</kbd> | Delete selected clip |
| <kbd>Ctrl</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>X</kbd> | Copy / cut selected clip |
| <kbd>Ctrl</kbd>+<kbd>V</kbd> | Paste at the playhead, on the selected clip's track (right-click a track to paste there) |
| <kbd>S</kbd> | Toggle snapping |
| <kbd>I</kbd> / <kbd>O</kbd> | Start / end the export range at the playhead |
| <kbd>Alt</kbd>+<kbd>X</kbd> | Reset the export range |
| <kbd>Ctrl</kbd>+scroll | Zoom timeline |
| <kbd>Ctrl</kbd>+<kbd>O</kbd> / <kbd>Ctrl</kbd>+<kbd>E</kbd> | Import / Export |
| <kbd>Ctrl</kbd>+<kbd>Z</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> | Undo / Redo |

## Building

Requirements (Debian/Ubuntu names):

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev
curl https://sh.rustup.rs -sSf | sh        # Rust stable
scripts/fetch-ffmpeg.sh                     # full GPL ffmpeg/ffprobe build -> vendor/
cargo run
```

Debug builds look for ffmpeg in this order:
1. `$KEN_FFMPEG_DIR`
2. next to the executable
3. `vendor/ffmpeg/<platform>/bin/` (shared build from `scripts/fetch-ffmpeg.sh`)
4. `PATH` (with a warning)

Release builds skip the `vendor/` step.

The release packages ship a slim ffmpeg instead, compiled by
`scripts/build-ffmpeg.sh` (see the script for the packages it needs). It keeps
all of ffmpeg's built-in codecs, formats and filters plus x264, x265, LAME,
Opus, libvpx and dav1d, and leaves out network protocols, capture devices,
hardware acceleration and other external libraries. To develop against it, run
it instead of `fetch-ffmpeg.sh`.

```sh
cargo test --workspace     # unit tests + ffmpeg integration tests
```

## AppImage

```sh
scripts/build-appimage.sh  # -> Ken-x86_64.AppImage
```

This builds the release binary, places `ffmpeg`/`ffprobe` next to it in the
AppDir, and bundles GTK 4 and libadwaita with
[linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) and its GTK plugin
(both downloaded into `target/appimage/tools`).

For reproducible builds, pin FFmpeg:
`FFMPEG_URL=… FFMPEG_SHA256=… scripts/fetch-ffmpeg.sh`.

## Layout

```
core/            ken-core: GUI-free logic (unit-tested, reusable for Windows)
  src/model/     project, tracks, clips, edit ops, snapping, undo history
  src/ffmpeg/    locating binaries, ffprobe parsing, frame/PCM/waveform decoders, encoders
  src/export/    timeline -> ffmpeg filter graph, background export with progress
  src/playback/  audio mixer + cpal output (master clock), video scheduler, scrubber
src/             GTK app: window, media bin, preview, timeline canvas, export dialog
data/            desktop file, metainfo, icons, GResources (CSS, symbolic icons)
scripts/         fetch-ffmpeg.sh, build-appimage.sh
```

Developer hooks: `KEN_DEBUG_SNAPSHOT=out.png` renders the window to a PNG and
quits. `KEN_DEBUG_ACTIONS=play-pause@2000,export@5000` triggers actions after a
delay. `KEN_DEBUG_AUTOPLACE=1` puts each imported file on its own track.

## Windows

Nothing in the code is Linux-only:
- binary names get `.exe` on Windows, and child processes start without a console window
- audio goes through cpal (WASAPI)
- `scripts/fetch-ffmpeg.sh` already supports `PLATFORM=windows-x86_64`

A Windows build needs GTK 4 / libadwaita from gvsbuild or MSYS2.

## License

GPL-3.0-or-later. The bundled FFmpeg builds are GPL-licensed; see
`usr/share/licenses/ffmpeg` in the AppImage.
