# AGENTS.md

Guidance for AI coding agents working on **Ken**, a lightweight GTK4/libadwaita video and audio
trimmer/merger written in Rust. All media work goes through bundled `ffmpeg`/`ffprobe` executables
(CLI child processes, never linked libraries).

## Scope — keep it small

Ken is intentionally single-purpose: import files, arrange/trim them on ≤ 5 tracks, preview,
export one merged file. Do **not** add effects, transitions, titles, keyframes, color grading, etc.
unless explicitly asked. Limits live in `core/src/model/project.rs` (`NUM_TRACKS`,
`MIN_CLIP`).

## Layout

```
Cargo.toml            workspace root; package `ken` (GTK app)
build.rs              compiles data/resources → ken.gresource
core/                 crate `ken-core`: no GUI deps, all logic + tests
  src/time.rs         Time = i64 microseconds newtype (+ formatting, ffmpeg args)
  src/ffmpeg/         locate, proc (Command wrapper), probe, encoders, frames (decoders)
  src/model/          project (data), edit (pure edit ops + snapping), history (undo)
  src/export/         graph (Project → ffmpeg args, pure), run (spawn, progress, cancel)
  src/playback/       engine, audio (cpal mixer = master clock), scrub (single-frame worker)
  tests/              export_integration.rs (generates lavfi media, exports, checks with ffprobe)
src/                  GTK app
  main.rs             adw::Application, single instance, HANDLES_OPEN
  state.rs            AppState, Shared, Change bus, MediaAssets
  window.rs           window layout, actions/shortcuts, import, playback loop, debug hooks
  ui/                 media_bin, preview, timeline (custom-drawn), export_dialog
data/                 .desktop, metainfo, app icons, gresource (style.css, symbolic icons)
scripts/              fetch-ffmpeg.sh, build-ffmpeg.sh, build-appimage.sh, build-windows.sh
.github/workflows/    release.yml: on a published release, builds the AppImage + Windows zip and attaches them
vendor/ffmpeg/<os>-<arch>/   bundled ffmpeg, shared build: bin/ + lib/ (gitignored; fetched or built by script)
```

Rule of thumb: anything testable without a display belongs in `ken-core`. The `ken` crate should
only translate between widgets and core types.

## Build, test, run

```sh
scripts/fetch-ffmpeg.sh          # once: downloads a full ffmpeg/ffprobe build into vendor/ffmpeg/linux-x86_64
scripts/build-ffmpeg.sh          # or: compiles the slim build the releases ship (codec -dev packages, nasm, patchelf)
cargo build
cargo test --workspace           # unit tests + integration tests (need ffmpeg)
cargo clippy --workspace --all-targets
cargo fmt --all                  # rustfmt.toml: max_width = 120
cargo run -- file1.mp4 file2.mp3 # imports the given files
scripts/build-appimage.sh        # release AppImage → Ken-x86_64.AppImage (downloads linuxdeploy)
scripts/build-windows.sh         # in an MSYS2 UCRT64 shell: Ken-windows-x86_64-portable.zip
```

System deps (Debian/Ubuntu): `build-essential pkg-config libgtk-4-dev libadwaita-1-dev libasound2-dev`.
Rust edition 2024 (`gen` is a reserved keyword).

ffmpeg lookup order (`core/src/ffmpeg/locate.rs`): `KEN_FFMPEG_DIR` → exe dir → `exe_dir/../lib/ken`
→ `$APPDIR/usr/bin` → `vendor/ffmpeg/<os>-<arch>/bin` (debug builds) → `PATH` (warns).

## Key design rules

- **Time** is always `ken_core::time::Time` (µs). Never pass raw floats around; use
  `Time::ffmpeg_arg()` for ffmpeg command lines.
- **Child processes** go through `ffmpeg::proc` (`command()`, `ffmpeg()`, `ChildGuard`). This adds
  `-nostdin`, null stdin, kill-on-drop, stderr capture and `CREATE_NO_WINDOW` on Windows.
- **Compositing rule** (shared by preview and export): every clip is scaled + letterboxed to the
  canvas and opaque, so the **top-most visible track wins** (track 1 = top). The canvas comes from the
  first video clip. Preview and export must stay consistent; change both if you change one.
- **Edits** are pure functions in `model/edit.rs` operating on `&mut Project`. Clips on a track never
  overlap; moves fit into the nearest gap; trims clamp to source bounds, neighbours and `MIN_CLIP`.
- **Export range** (`Project::range_in`/`range_out`, `None` = timeline start/end) limits export only,
  not preview. The export graph works on `cropped_to_range()`.
- **Undo** is whole-project snapshots (`History`). In the UI, mutate via `Shared::edit` (one undo
  step) or `Shared::commit_from` (one step for a whole drag). Don't mutate `project` directly.
- **UI updates** flow through the `Change` bus (`Project`, `Seek`, `Selection`, `View`, `Assets`):
  call `Shared::notify`, subscribers redraw. Don't hold a `RefCell` borrow across `notify`.
- **Playback**: cpal audio output is the master clock; the mixer fills a `Mutex<VecDeque<f32>>`
  ~250 ms ahead. Track gains are atomics so mute/volume apply live; structural edits restart playback.
  Video uses one `VideoStream` per top clip, prefetching the next one 800 ms before a cut.
- **Bundled ffmpeg** (releases) is the slim build from `scripts/build-ffmpeg.sh`: native codecs/filters plus
  x264, x265, LAME, Opus, libvpx, dav1d; no network, devices (except `lavfi`) or hwaccel. If Ken starts using an
  ffmpeg feature that needs another external library, add it there; CI runs the core tests against that build.
- **Export graph** (`export/graph.rs`) is pure and unit tested: one input per clip with `-ss/-t`,
  `color` base + bottom-up `overlay`, audio `adelay` + `amix normalize=0`. Encoders are checked
  against `ffmpeg -encoders` (`encoders.rs`); fall back gracefully and add a plan warning.
- **Timeline** is a viewport-sized `DrawingArea` drawn with cairo/pango and its own
  `gtk::Adjustment` + scrollbar. Do not put a huge widget inside a `ScrolledWindow`.
- **GNOME HIG**: use libadwaita widgets (AdwDialog, AdwAlertDialog, AdwActionRow, StatusPage,
  Banner), symbolic icons, and libadwaita CSS variables in `style.css`. No hard-coded colors except
  the GNOME palette for clips.
- **Windows readiness**: use `PathBuf`, `cfg(windows)` for `.exe`/process flags; no Linux-only APIs.

## Verifying GUI changes

There is no headless UI test harness; use the debug hooks in `src/window.rs`:

- `KEN_DEBUG_SNAPSHOT=out.png` (+ `KEN_DEBUG_SNAPSHOT_DELAY=ms`) renders the window to a PNG and quits.
- `KEN_DEBUG_ACTIONS=name@ms,...` triggers actions (e.g. `play-pause@500,export@1500`) after delays.
- `KEN_DEBUG_AUTOPLACE=1` puts each imported file on its own track.

Example: `KEN_DEBUG_AUTOPLACE=1 KEN_DEBUG_SNAPSHOT=/tmp/k.png cargo run -- a.mp4 b.wav`

Gotchas:
- GApplication is single-instance: a stale `ken` process will swallow new launches. Kill it first.
- Closing the window doesn't work while a dialog is open; the snapshot hook uses `app.quit()`.
- Generate test media with lavfi (`-f lavfi -i testsrc=...`/`sine=...`) instead of committing files.

## Conventions

- Run `cargo fmt`, `cargo clippy` and `cargo test --workspace` before finishing.
- Add unit tests in `ken-core` for new model/graph logic; extend `export_integration.rs` for new
  export paths.
- Never commit `vendor/`, `target/` or `*.AppImage`.
- App id `io.github.ken.Ken` and resource path `/io/github/ken/Ken` are used in several places
  (main.rs, data/, gresource xml, scripts). Change all of them together.
- License: GPL-3.0-or-later (compatible with the bundled GPL ffmpeg build).
