//! The user's configuration file, in TOML.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub capture: Capture,
    pub hotkeys: Hotkeys,
    pub voice: Voice,
    pub output: Output,
    pub sources: Sources,
    pub agents: Vec<Agent>,
    pub routes: Vec<Route>,
    pub routing: Routing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capture {
    pub screenshot_on_click: bool,
    pub screenshot_on_window_change: bool,
    /// Circling with the pointer, without a button or key, makes a mark.
    pub circle_without_button: bool,
    /// Hold these keys and drag to draw a mark, for example "ctrl+shift".
    pub mark_modifier: String,
    /// No screenshots or element data while one of these apps is in front.
    /// Matched as a case-insensitive part of the app name.
    pub exclude_apps: Vec<String>,
}

/// Whether `app` is one of the apps that `capture.exclude_apps` names.
pub fn excludes(exclude_apps: &[String], app: &str) -> bool {
    let app = app.to_lowercase();
    exclude_apps.iter().any(|x| !x.is_empty() && app.contains(&x.to_lowercase()))
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            screenshot_on_click: true,
            screenshot_on_window_change: true,
            circle_without_button: true,
            mark_modifier: "ctrl+shift".into(),
            exclude_apps: ["1password", "bitwarden", "keepass", "lastpass", "keychain access"]
                .map(String::from)
                .to_vec(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hotkeys {
    pub toggle: String,
    pub stop_without_sending: String,
    pub undo: String,
    pub note: String,
    pub thumbs_up: String,
    pub thumbs_down: String,
    pub snapshot: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            toggle: "ctrl+alt+shift+f".into(),
            stop_without_sending: "ctrl+alt+shift+x".into(),
            undo: "ctrl+alt+shift+z".into(),
            note: "ctrl+alt+shift+n".into(),
            thumbs_up: "ctrl+alt+shift+up".into(),
            thumbs_down: "ctrl+alt+shift+down".into(),
            snapshot: "ctrl+alt+shift+s".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Voice {
    /// Listen while a session runs. See the README for where audio is processed.
    pub enabled: bool,
    /// Such as "de-CH". Empty means the language of the system.
    pub language: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Output {
    /// Where sessions are stored. Empty means `~/Pointback`.
    pub dir: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sources {
    /// Folders with the original files of the work under review.
    pub roots: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    Copilot,
    /// GitHub Copilot Chat in VS Code, through `code chat`.
    Vscode,
    /// Any other program, given by `command`.
    Command,
    /// Only put a short prompt on the clipboard.
    Clipboard,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Delivery {
    /// A terminal window with an interactive agent, so the person can answer.
    #[default]
    Terminal,
    /// Run without a window and save the reply into the bundle.
    Background,
    /// Put the prompt on the clipboard.
    Clipboard,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Approach {
    /// Summarize, ask and plan; change nothing until the person agrees.
    #[default]
    ClarifyFirst,
    /// Also implement points that are settled, unambiguous and easy to undo.
    StartObvious,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub name: String,
    pub kind: AgentKind,
    /// Working folder of the agent.
    pub project: String,
    pub delivery: Delivery,
    pub approach: Approach,
    /// Continue the agent's latest conversation in `project` for later rounds.
    pub continue_session: bool,
    /// Program and arguments for `kind = "command"`. "{prompt}" and
    /// "{handoff}" are replaced.
    pub command: Vec<String>,
    /// Extra arguments for the agent's command line.
    pub extra_args: Vec<String>,
}

/// Send marks that match all non-empty fields to `agent`. Matching is a
/// case-insensitive substring test, except `path`, which is a folder prefix of
/// a document or source file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Route {
    pub app: String,
    pub title: String,
    pub url: String,
    pub path: String,
    pub agent: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    /// Agent for marks that no route matches. Empty means clipboard.
    pub default_agent: String,
    /// Hand off when a session stops.
    pub send_on_stop: bool,
}

impl Default for Routing {
    fn default() -> Self {
        Self { default_agent: String::new(), send_on_stop: true }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    /// Read `path`. A missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    fn validate(&self) -> Result<(), String> {
        for (i, a) in self.agents.iter().enumerate() {
            if a.name.is_empty() {
                return Err("every [[agents]] entry needs a name".into());
            }
            if self.agents[..i].iter().any(|b| b.name == a.name) {
                return Err(format!("agent name '{}' is used twice", a.name));
            }
            if a.kind == AgentKind::Command && a.command.is_empty() {
                return Err(format!("agent '{}' has kind 'command' but no command", a.name));
            }
        }
        let known = |name: &str| self.agents.iter().any(|a| a.name == name);
        for r in &self.routes {
            if !known(&r.agent) {
                return Err(format!("route points to unknown agent '{}'", r.agent));
            }
        }
        let default = &self.routing.default_agent;
        if !default.is_empty() && !known(default) {
            return Err(format!("routing.default_agent is unknown: '{default}'"));
        }
        for h in [
            &self.hotkeys.toggle,
            &self.hotkeys.stop_without_sending,
            &self.hotkeys.undo,
            &self.hotkeys.note,
            &self.hotkeys.thumbs_up,
            &self.hotkeys.thumbs_down,
            &self.hotkeys.snapshot,
        ] {
            let chord = Chord::parse(h)?;
            if chord.key.is_empty() {
                return Err(format!("hotkey '{h}' has no key"));
            }
        }
        let mark = Chord::parse(&self.capture.mark_modifier)?;
        if !mark.key.is_empty() || !(mark.ctrl || mark.alt || mark.shift || mark.meta) {
            return Err("capture.mark_modifier must be modifier keys only".into());
        }
        Ok(())
    }

    /// `%APPDATA%\Pointback\config.toml` or
    /// `~/Library/Application Support/Pointback/config.toml`.
    pub fn default_path() -> PathBuf {
        if cfg!(windows) {
            let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(home_dir);
            base.join("Pointback").join("config.toml")
        } else if cfg!(target_os = "macos") {
            home_dir().join("Library/Application Support/Pointback/config.toml")
        } else {
            home_dir().join(".config/pointback/config.toml")
        }
    }

    pub fn sessions_dir(&self) -> PathBuf {
        if self.output.dir.is_empty() {
            home_dir().join("Pointback")
        } else {
            expand_home(&self.output.dir)
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Replace a leading "~" with the home folder.
pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home_dir().join(rest.trim_start_matches(['/', '\\']))
        }
        _ => PathBuf::from(path),
    }
}

/// A parsed key combination. `key` is lowercase ("f", "up", "f8", "space") or
/// empty for modifiers only. `meta` is the Windows or Command key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

impl Chord {
    pub fn parse(text: &str) -> Result<Chord, String> {
        let mut chord = Chord::default();
        for part in text.split('+').map(|p| p.trim().to_lowercase()) {
            match part.as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "alt" | "option" => chord.alt = true,
                "shift" => chord.shift = true,
                "cmd" | "command" | "win" | "meta" => chord.meta = true,
                key if chord.key.is_empty() && is_key_name(key) => chord.key = key.into(),
                _ => return Err(format!("cannot read key combination '{text}'")),
            }
        }
        Ok(chord)
    }
}

fn is_key_name(k: &str) -> bool {
    matches!(k, "up" | "down" | "left" | "right" | "space" | "escape" | "tab" | "enter")
        || (k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()))
        || k.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=12).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.capture.mark_modifier, "ctrl+shift");
        assert!(c.routing.send_on_stop);
    }

    #[test]
    fn rejects_unknown_route_target() {
        let err = Config::parse("[[routes]]\nagent = \"nobody\"\n").unwrap_err();
        assert!(err.contains("nobody"), "{err}");
    }

    #[test]
    fn rejects_misspelled_keys() {
        assert!(Config::parse("[capture]\nmark_modifer = \"ctrl\"\n").is_err());
    }

    #[test]
    fn parses_chords() {
        let c = Chord::parse("Ctrl+Alt+Shift+Up").unwrap();
        assert!(c.ctrl && c.alt && c.shift && !c.meta);
        assert_eq!(c.key, "up");
        assert!(Chord::parse("ctrl+banana").is_err());
    }
}
