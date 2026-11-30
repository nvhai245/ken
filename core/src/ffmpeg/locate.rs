//! Locating the ffmpeg / ffprobe executables that ship with the app.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Result, anyhow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// `KEN_FFMPEG_DIR` environment variable.
    Env,
    /// Next to the application binary (AppImage `usr/bin`, Windows install dir).
    Bundled,
    /// `vendor/ffmpeg/<platform>` inside the source tree (debug builds only).
    Vendor,
    /// Found on `PATH` (development fallback).
    SystemPath,
}

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub source: Source,
}

fn exe(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub fn platform_dir() -> String {
    format!("{}-{}", env::consts::OS, env::consts::ARCH)
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn pair_in(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let ffmpeg = dir.join(exe("ffmpeg"));
    let ffprobe = dir.join(exe("ffprobe"));
    (is_executable(&ffmpeg) && is_executable(&ffprobe)).then_some((ffmpeg, ffprobe))
}

fn find() -> Result<Tools> {
    let mut candidates: Vec<(PathBuf, Source)> = Vec::new();

    if let Some(dir) = env::var_os("KEN_FFMPEG_DIR") {
        candidates.push((PathBuf::from(dir), Source::Env));
    }
    if let Ok(exe_path) = env::current_exe()
        && let Some(dir) = exe_path.parent()
    {
        candidates.push((dir.to_path_buf(), Source::Bundled));
        candidates.push((dir.join("../lib/ken"), Source::Bundled));
    }
    if let Some(appdir) = env::var_os("APPDIR") {
        candidates.push((PathBuf::from(appdir).join("usr/bin"), Source::Bundled));
    }
    if cfg!(debug_assertions) {
        let vendor = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../vendor/ffmpeg")
            .join(platform_dir());
        candidates.push((vendor.join("bin"), Source::Vendor));
        // Layout of older fetch-ffmpeg.sh runs (static binaries, no bin/).
        candidates.push((vendor, Source::Vendor));
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            candidates.push((dir, Source::SystemPath));
        }
    }

    for (dir, source) in candidates {
        if let Some((ffmpeg, ffprobe)) = pair_in(&dir) {
            let tools = Tools {
                ffmpeg,
                ffprobe,
                source,
            };
            if source == Source::SystemPath {
                log::warn!(
                    "using system ffmpeg from {} (bundled binaries not found)",
                    tools.ffmpeg.display()
                );
            } else {
                log::info!("using ffmpeg from {} ({source:?})", tools.ffmpeg.display());
            }
            return Ok(tools);
        }
    }
    Err(anyhow!(
        "Could not find the ffmpeg and ffprobe executables. \
         They should be shipped next to the application."
    ))
}

static TOOLS: OnceLock<Result<Tools, String>> = OnceLock::new();

/// The located ffmpeg tools (resolved once, then cached).
pub fn tools() -> Result<&'static Tools> {
    TOOLS
        .get_or_init(|| find().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| anyhow!(e.clone()))
}
