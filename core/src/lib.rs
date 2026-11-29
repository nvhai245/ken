//! Ken core: project model, ffmpeg integration, export and playback logic.
//!
//! This crate is deliberately free of any GUI dependency so it can be unit
//! tested headless and reused by a future Windows front-end.

pub mod export;
pub mod ffmpeg;
pub mod model;
pub mod playback;
pub mod time;

pub use time::Time;
