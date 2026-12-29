//! Routing marks to agents and preparing what each agent receives.

use crate::config::Config;
use crate::model::Session;
use std::path::{Path, PathBuf};

/// One program to start.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchPlan {
    pub agent: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Run in a visible terminal window.
    pub terminal: bool,
    /// For runs without a window: where the output goes.
    pub reply_file: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Delivery {
    pub agent: String,
    pub marks: Vec<u32>,
    pub handoff_file: PathBuf,
    pub plan: Option<LaunchPlan>,
    /// Text for the clipboard when nothing is launched.
    pub clipboard: Option<String>,
}

/// Split a finished session by route, write each agent's handoff folder and
/// return what to start. `bundle_dir` is the folder written by `bundle::write`.
pub fn prepare(_config: &Config, _session: &Session, _bundle_dir: &Path) -> Result<Vec<Delivery>, String> {
    todo!()
}

/// Full path of `name` on PATH, honouring PATHEXT on Windows.
pub fn find_program(_name: &str) -> Option<PathBuf> {
    todo!()
}

/// A POSIX shell script that runs the plan in its folder.
pub fn posix_script(_plan: &LaunchPlan) -> String {
    todo!()
}
