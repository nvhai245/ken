//! The editing model: imported media, tracks and clips.

mod edit;
mod history;
mod project;

pub use edit::{snap_span, snap_to};
pub use history::History;
pub use project::*;
