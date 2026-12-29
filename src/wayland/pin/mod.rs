//! Floating always-on-top pin windows (`Layer::Top`), self-drawn right-click context menu
//! (`Layer::Overlay`), and detached in-place annotation toolbar (`Layer::Top`).

mod menu;
mod render;
mod toolbar_surface;
mod window;

#[cfg(test)]
mod tests;

pub use menu::{ContextMenu, MenuEntry};
pub use toolbar_surface::PinToolbarSurface;
pub use window::{PinSurface, PinWindow};

/// Logical shadow padding on each side of a [`PinWindow`] surface.
pub const PIN_SHADOW_PAD: i32 = 18;

/// Convert Wayland pointer scroll axis values into a signed step count
/// (`> 0.0` = scroll up / zoom in / brighter, `< 0.0` = scroll down / zoom out / dimmer).
pub fn scroll_steps(value120: i32, discrete: i32, absolute: f64) -> Option<f32> {
    if value120 != 0 {
        Some(-(value120 as f32) / 120.0)
    } else if discrete != 0 {
        Some(-(discrete as f32))
    } else if absolute.abs() > 0.01 {
        Some((-(absolute as f32) / 15.0).clamp(-3.0, 3.0))
    } else {
        None
    }
}
