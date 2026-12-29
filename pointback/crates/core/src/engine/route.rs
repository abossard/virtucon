//! What the engine has to know about a window before anything is handed off:
//! whether it is private, which agent it belongs to and where its originals are.

use crate::config::{expand_home, Config};
use crate::handoff::matches;
use crate::model::{Mark, WindowInfo};
use std::path::PathBuf;

/// One of the apps nothing may be read from.
pub(super) fn excluded(config: &Config, window: &WindowInfo) -> bool {
    let app = window.app.to_lowercase();
    config.capture.exclude_apps.iter().any(|x| !x.is_empty() && app.contains(&x.to_lowercase()))
}

/// The agent the first matching route names for this window and these files.
pub(super) fn routed<'a>(config: &'a Config, window: Option<&WindowInfo>, paths: &[&str]) -> Option<&'a str> {
    config.routes.iter().find(|r| matches(r, window, paths)).map(|r| r.agent.as_str())
}

/// Where this window's content goes. Empty means the clipboard.
pub(super) fn destination<'a>(config: &'a Config, window: Option<&WindowInfo>) -> &'a str {
    let paths: Vec<&str> = window.and_then(|w| w.document.as_deref()).into_iter().collect();
    routed(config, window, &paths).unwrap_or(&config.routing.default_agent)
}

pub(super) fn mark_destination<'a>(config: &'a Config, mark: &Mark) -> &'a str {
    let window = mark.window.as_ref();
    let paths: Vec<&str> =
        [window.and_then(|w| w.document.as_deref()), mark.text.as_ref().and_then(|t| t.document.as_deref())]
            .into_iter()
            .flatten()
            .chain(mark.sources.iter().map(|s| s.path.as_str()))
            .collect();
    routed(config, window, &paths).unwrap_or(&config.routing.default_agent)
}

/// Where the originals of what a window shows may be: `sources.roots`, and the
/// project of the agent the window goes to. Another agent's files must not end
/// up in its marks. When it goes to no particular agent, every project counts.
pub(super) fn source_roots(config: &Config, window: Option<&WindowInfo>) -> Vec<PathBuf> {
    let owner = destination(config, window);
    let projects = config.agents.iter().filter(|a| owner.is_empty() || a.name == owner).map(|a| &a.project);
    let mut roots: Vec<PathBuf> = Vec::new();
    for root in config.sources.roots.iter().chain(projects).filter(|r| !r.is_empty()) {
        let root = expand_home(root);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}
