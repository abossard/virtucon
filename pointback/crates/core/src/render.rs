//! A small software renderer for the overlay and for marks on screenshots, so
//! both operating systems look the same.

use crate::geom::Rect;
use crate::model::{Image, Mark, Screenshot};
use crate::platform::Scene;
use std::path::Path;

pub struct Font {
    _private: (),
}

impl Font {
    /// A sans-serif font installed with the OS, if one is found.
    pub fn system() -> Option<Font> {
        todo!()
    }

    pub fn from_bytes(_bytes: Vec<u8>, _collection_index: u32) -> Result<Font, String> {
        todo!()
    }
}

/// Draw `scene` for the screen area `viewport` at `scale` pixels per screen
/// unit, on a transparent background. Straight alpha.
pub fn overlay(_scene: &Scene, _viewport: Rect, _scale: f64, _font: Option<&Font>) -> Image {
    todo!()
}

/// The screenshot with the given marks, their numbers and element boxes.
pub fn annotate(_shot: &Screenshot, _marks: &[Mark], _font: Option<&Font>) -> Image {
    todo!()
}

/// Cut out `area` (screen coordinates) plus `margin`, clipped to the image.
pub fn crop(_shot: &Screenshot, _area: Rect, _margin: f64) -> Image {
    todo!()
}

pub fn save_png(_image: &Image, _path: &Path) -> std::io::Result<()> {
    todo!()
}
