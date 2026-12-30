//! Pure-Rust vertical scroll capture: sticky-aware overlap stitcher and background PipeWire engine.

mod ambiguity;
mod canvas;
mod engine;
mod matcher;
mod relocate;
mod sticky;
mod stitcher;
#[cfg(test)]
mod tests;

pub use engine::{ScrollHandle, ScrollHint, ScrollStatus};
pub use stitcher::{MAX_SCROLL_BYTES, MAX_SCROLL_HEIGHT, ScrollFrameStatus, ScrollStitcher};
