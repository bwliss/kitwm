pub mod edge_resize;
pub mod move_grab;
pub use edge_resize::{EdgeResizeGrab, ResizeSpec, ZoneMask};
pub use move_grab::MoveSurfaceGrab;

pub mod resize_grab;
pub use resize_grab::ResizeSurfaceGrab;

/// How far a tiled window's titlebar must be dragged before it leaves the
/// layout, so a click or a shaky hand doesn't pull it out.
const DRAG_THRESHOLD: f64 = 8.0;

#[must_use]
pub fn past_drag_threshold(
    from: smithay::utils::Point<f64, smithay::utils::Logical>,
    to: smithay::utils::Point<f64, smithay::utils::Logical>,
) -> bool {
    (to.x - from.x).hypot(to.y - from.y) >= DRAG_THRESHOLD
}
