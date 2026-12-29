//! Linking what was marked to places in the original files.

use crate::model::{Element, SourceRef, TextContext, WindowInfo};
use std::path::PathBuf;

/// Find the marked text or element labels in the window's document and in the
/// files under `roots`, with line numbers, headings and diagram node ids.
pub fn locate(
    _roots: &[PathBuf],
    _window: Option<&WindowInfo>,
    _text: Option<&TextContext>,
    _elements: &[Element],
) -> Vec<SourceRef> {
    todo!()
}
