#![cfg(windows)]
//! Windows backend of Pointback.
//!
//! The main thread owns everything visible (tray, overlay, note box). A thread
//! of their own runs the input hooks. A worker thread owns the engine and all
//! slow OS calls (UI Automation, capture, speech). This crate only records; it
//! does not interpret.

mod capture;
mod clipboard;
mod hooks;
mod keys;
mod launch;
mod platform;
mod selftest;
mod text;
mod uia;
mod ui;
mod voice;
mod win;
mod worker;

use pointback_core::config::Config;
use pointback_core::handoff::LaunchPlan;
use std::path::{Path, PathBuf};

/// Run the tray or menu bar app until the person quits. `config` was read from
/// `config_path`, or holds the defaults if that failed.
pub fn run(config: Config, config_path: PathBuf) -> Result<(), String> {
    ui::run(config, config_path)
}

/// Start an agent outside a running app (`pointback send`).
pub fn launch(plan: &LaunchPlan) -> Result<(), String> {
    launch::start(plan)
}

pub fn set_clipboard(text: &str) -> Result<(), String> {
    clipboard::set(text)
}

/// Check against the real OS that windows, elements, capture and overlay work,
/// writing a session into `dir`. Prints one line per check.
pub fn selftest(dir: &Path) -> Result<(), String> {
    selftest::run(dir)
}
