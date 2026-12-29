//! Which accessibility elements a gesture touched.

use crate::geom::{Point, Rect};
use crate::model::{Element, Gesture};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Touched elements, most specific and most covered first.
    pub elements: Vec<Element>,
    /// Arrow tail and head.
    pub from: Option<Element>,
    pub to: Option<Element>,
}

/// The area to ask the platform about. An underline reaches upwards into the
/// text above it, an arrow covers both ends.
pub fn query_area(_gesture: Gesture, _strokes: &[Vec<Point>]) -> Rect {
    todo!()
}

/// Pick the touched elements among `candidates`.
pub fn select(_gesture: Gesture, _strokes: &[Vec<Point>], _candidates: &[Element]) -> Selection {
    todo!()
}

/// Short label such as `button "Save"`.
pub fn describe(_element: &Element) -> String {
    todo!()
}
