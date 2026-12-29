#![cfg(target_os = "macos")]

use pointback_core::config::Config;
use pointback_core::handoff::LaunchPlan;
use std::path::Path;

/// Run the tray or menu bar app until the person quits.
pub fn run(_config: Config) -> Result<(), String> {
    todo!()
}

/// Start an agent outside a running app (`pointback send`).
pub fn launch(_plan: &LaunchPlan) -> Result<(), String> {
    todo!()
}

pub fn set_clipboard(_text: &str) -> Result<(), String> {
    todo!()
}

/// Check against the real OS that windows, elements, capture and overlay work,
/// writing a session into `dir`. Prints one line per check.
pub fn selftest(_dir: &Path) -> Result<(), String> {
    todo!()
}
