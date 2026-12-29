//! The session on disk: `session.json`, `timeline.jsonl`, `feedback.md`,
//! `drawing.svg`, `flow.mmd`, `shots/` and `crops/`.

use crate::model::Session;
use std::path::Path;

/// Write everything except images. Safe to call repeatedly during a session.
pub fn write(_session: &Session, _dir: &Path) -> std::io::Result<()> {
    todo!()
}

pub fn load(_dir: &Path) -> std::io::Result<Session> {
    todo!()
}

/// The session told in order, as Markdown. With `marks`, only those marks and
/// the remarks that are linked to them or to no mark.
pub fn narrative(_session: &Session, _marks: Option<&[u32]>) -> String {
    todo!()
}
