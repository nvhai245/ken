//! Real-time preview playback.
//!
//! * Audio: one ffmpeg PCM decoder per clip, mixed in a thread and played
//!   through `cpal`. The number of frames actually played is the master clock.
//! * Video: one ffmpeg rawvideo decoder for the top-most visible clip (the
//!   next one is pre-started shortly before a cut). The UI calls
//!   [`Engine::tick`] every frame and displays what it returns.

mod audio;
mod engine;
mod scrub;

pub use engine::{Engine, Tick};
pub use scrub::Scrubber;

/// Preview decode width (height follows the canvas aspect ratio).
pub const PREVIEW_WIDTH: u32 = 640;
