use pointback_core::config::Config;
use pointback_core::handoff::{Delivery, LaunchPlan};
use pointback_core::{bundle, fake, handoff};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(target_os = "macos")]
use pointback_macos as platform;
#[cfg(windows)]
use pointback_windows as platform;

const EXAMPLE_CONFIG: &str = include_str!("../../../config.example.toml");

const HELP: &str = "\
pointback                      run in the tray (Windows) or menu bar (macOS)
pointback init                 write an example config file
pointback config               show the config file path
pointback list                 list stored sessions
pointback send <session-dir>   hand a stored session to its agents again
pointback demo <dir>           write a sample session, without touching the OS
pointback selftest <dir>       check capture, accessibility and overlay on this computer
pointback --config <file> ...  use another config file";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut config_path = Config::default_path();
    if args.first().is_some_and(|a| a == "--config") {
        if args.len() < 2 {
            eprintln!("--config needs a file");
            return ExitCode::from(2);
        }
        config_path = PathBuf::from(args.remove(1));
        args.remove(0);
    }
    match run(&config_path, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("pointback: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(config_path: &Path, args: &[String]) -> Result<(), String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        // A broken config file must not make a double-clicked app vanish, so
        // the app starts and reports the error when a session is started.
        [] => start(Config::load(config_path).unwrap_or_default(), config_path),
        ["init"] => init(config_path),
        ["config"] => {
            println!("{}", config_path.display());
            Ok(())
        }
        ["list"] => list(&Config::load(config_path)?),
        ["send", dir] => send(&Config::load(config_path)?, Path::new(dir)),
        ["demo", dir] => {
            let bundle = fake::demo(Path::new(dir))?;
            println!("{}", bundle.join("feedback.md").display());
            Ok(())
        }
        ["selftest", dir] => selftest(Path::new(dir)),
        ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => Err(format!("unknown command\n{HELP}")),
    }
}

fn init(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::write(path, EXAMPLE_CONFIG).map_err(failed)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn list(config: &Config) -> Result<(), String> {
    let root = config.sessions_dir();
    let mut dirs: Vec<PathBuf> = match std::fs::read_dir(&root) {
        Ok(entries) => entries.flatten().map(|e| e.path()).filter(|p| p.join("session.json").exists()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", root.display())),
    };
    dirs.sort();
    for dir in dirs {
        let session = bundle::load(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        println!("{}  {} marks, {} remarks", dir.display(), session.marks.len(), session.remarks.len());
    }
    Ok(())
}

fn send(config: &Config, dir: &Path) -> Result<(), String> {
    let session = bundle::load(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let deliveries = handoff::prepare(config, &session, dir)?;
    for delivery in deliveries.iter().filter(|d| d.error.is_none()) {
        println!("{}: {}", delivery.agent, delivery.handoff_file.display());
    }
    let failed = hand_over(&deliveries, copy, launch);
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// One clipboard text with all prompts, then every program. A failure stops
/// nothing else; all failures are returned.
fn hand_over(
    deliveries: &[Delivery],
    copy: impl FnOnce(&str) -> Result<(), String>,
    mut launch: impl FnMut(&LaunchPlan) -> Result<(), String>,
) -> Vec<String> {
    let mut failed: Vec<String> = deliveries.iter().filter_map(|d| d.error.clone()).collect();
    let prompts: Vec<&str> = deliveries.iter().filter_map(|d| d.clipboard.as_deref()).collect();
    if !prompts.is_empty() {
        failed.extend(copy(&prompts.join("\n\n")).err());
    }
    for delivery in deliveries {
        if let Some(plan) = &delivery.plan {
            failed.extend(launch(plan).err().map(|e| format!("{}: could not start: {e}", delivery.agent)));
        }
    }
    failed
}

#[cfg(any(windows, target_os = "macos"))]
fn copy(text: &str) -> Result<(), String> {
    platform::set_clipboard(text)?;
    println!("prompt copied to the clipboard");
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn launch(plan: &LaunchPlan) -> Result<(), String> {
    platform::launch(plan)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn copy(text: &str) -> Result<(), String> {
    println!("paste into your agent:\n{text}");
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch(plan: &LaunchPlan) -> Result<(), String> {
    println!("run: {}", handoff::posix_script(plan));
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn start(config: Config, path: &Path) -> Result<(), String> {
    platform::run(config, path.to_path_buf())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn start(_config: Config, _path: &Path) -> Result<(), String> {
    Err("screen capture and overlay need Windows or macOS; try `pointback demo <dir>`".into())
}

#[cfg(any(windows, target_os = "macos"))]
fn selftest(dir: &Path) -> Result<(), String> {
    platform::selftest(dir)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn selftest(_dir: &Path) -> Result<(), String> {
    Err("selftest needs Windows or macOS".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_is_valid() {
        Config::parse(EXAMPLE_CONFIG).unwrap();
    }

    #[test]
    fn every_prompt_is_copied_and_a_failure_stops_nothing() {
        let delivery = |agent: &str, clipboard: Option<&str>, program: Option<&str>, error: Option<&str>| Delivery {
            agent: agent.into(),
            marks: Vec::new(),
            handoff_file: PathBuf::new(),
            plan: program.map(|p| LaunchPlan {
                agent: agent.into(),
                program: p.into(),
                args: Vec::new(),
                cwd: PathBuf::new(),
                terminal: true,
                reply_file: None,
            }),
            clipboard: clipboard.map(String::from),
            error: error.map(String::from),
        };
        let deliveries = [
            delivery("a", Some("read a"), None, None),
            delivery("b", None, Some("broken"), None),
            delivery("c", None, None, Some("agent 'c': no project folder is configured")),
            delivery("d", Some("read d"), None, None),
            delivery("e", None, Some("fine"), None),
        ];
        let (mut copied, mut started) = (Vec::new(), Vec::new());
        let failed = hand_over(
            &deliveries,
            |text| {
                copied.push(text.to_string());
                Ok(())
            },
            |plan| {
                started.push(plan.program.clone());
                if plan.program == "broken" {
                    Err("not found".into())
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(copied, ["read a\n\nread d"]);
        assert_eq!(started, ["broken", "fine"]);
        assert_eq!(failed, ["agent 'c': no project folder is configured", "b: could not start: not found"]);
    }
}
