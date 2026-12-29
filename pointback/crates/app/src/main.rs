use pointback_core::config::Config;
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
    for delivery in handoff::prepare(config, &session, dir)? {
        println!("{}: {}", delivery.agent, delivery.handoff_file.display());
        deliver(&delivery)?;
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn deliver(delivery: &handoff::Delivery) -> Result<(), String> {
    if let Some(text) = &delivery.clipboard {
        platform::set_clipboard(text)?;
        println!("  prompt copied to the clipboard");
    }
    match &delivery.plan {
        Some(plan) => platform::launch(plan),
        None => Ok(()),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn deliver(delivery: &handoff::Delivery) -> Result<(), String> {
    if let Some(plan) = &delivery.plan {
        println!("  run: {}", handoff::posix_script(plan));
    }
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
    #[test]
    fn example_config_is_valid() {
        pointback_core::config::Config::parse(super::EXAMPLE_CONFIG).unwrap();
    }
}
