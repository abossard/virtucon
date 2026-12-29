//! Recognising mouse gestures from pointer paths.

use crate::geom::Point;
use crate::model::{Gesture, Millis};

/// Name the shape of one gesture made of one or more strokes.
pub fn classify(_strokes: &[Vec<Point>]) -> Gesture {
    todo!()
}

/// If the newest part of a free pointer movement (no button held) drew a loop
/// around something, return that loop. `trail` is (time, position), oldest
/// first. Must be conservative: ordinary pointer travel is never a loop.
pub fn detect_loop(_trail: &[(Millis, Point)]) -> Option<Vec<Point>> {
    todo!()
}
