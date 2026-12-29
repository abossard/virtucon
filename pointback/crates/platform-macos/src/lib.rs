//! The macOS backend. Event handling, speech segmentation, agent start, the
//! choice of how to take a screenshot and the small helpers make no OS calls and are built and tested everywhere.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(unix)]
mod agent;
mod helpers;
mod input;
mod shot;
mod text;
mod utterance;

#[cfg(target_os = "macos")]
mod ax;
#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod overlay;
#[cfg(target_os = "macos")]
mod perms;
#[cfg(target_os = "macos")]
mod screen;
#[cfg(target_os = "macos")]
mod selftest;
#[cfg(target_os = "macos")]
mod speech;
#[cfg(target_os = "macos")]
mod tap;
#[cfg(target_os = "macos")]
mod ui;
#[cfg(target_os = "macos")]
mod worker;

#[cfg(target_os = "macos")]
pub use app::{launch, run, selftest, set_clipboard};

#[cfg(target_os = "macos")]
mod app {
    use crate::{agent, perms, tap, ui, worker};
    use objc2::rc::autoreleasepool;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSString;
    use pointback_core::config::{home_dir, Config};
    use pointback_core::handoff::LaunchPlan;
    use std::io::IsTerminal;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;

    /// Run the tray or menu bar app until the person quits. `config_path` is the
    /// file `config` came from.
    pub fn run(config: Config, config_path: PathBuf) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("the app must run on the main thread")?;
        // An app started from the Finder lacks the folders of agent programs.
        // Set this before any thread exists.
        let shell = (!std::io::stdin().is_terminal()).then(agent::login_shell_path).flatten();
        let current = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", agent::search_path(&current, shell.as_deref(), &home_dir()));

        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let (tx, rx) = std::sync::mpsc::channel();
        ui::install(mtm, tx.clone(), config_path.clone(), &config);

        let have = perms::check();
        perms::request(have);
        tap::configure(config.clone(), tx.clone());
        tap::ensure();
        if !have.all() || !tap::INSTALLED.load(Ordering::Relaxed) {
            ui::show_permissions_soon();
        }
        // The app started with the defaults then; say so now, not only when a
        // session is started.
        if let Err(e) = Config::load(&config_path) {
            ui::show_problem(format!(
                "The config file has an error, so no session can start until it is fixed.\n\n{e}"
            ));
        }
        std::thread::Builder::new()
            .name("pointback-worker".into())
            .spawn(move || worker::run(config, config_path, rx, tx))
            .map_err(|e| format!("could not start the worker: {e}"))?;
        app.run();
        Ok(())
    }

    /// Start an agent outside a running app (`pointback send`).
    pub fn launch(plan: &LaunchPlan) -> Result<(), String> {
        autoreleasepool(|_| agent::launch(plan))
    }

    pub fn set_clipboard(text: &str) -> Result<(), String> {
        autoreleasepool(|_| {
            let board = NSPasteboard::generalPasteboard();
            board.clearContents();
            // SAFETY: reading an exported constant.
            let ok = board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
            ok.then_some(()).ok_or_else(|| "could not write to the clipboard".into())
        })
    }

    /// Check against the real OS that windows, elements, capture and overlay
    /// work, writing a session into `dir`. Prints one line per check.
    pub fn selftest(dir: &Path) -> Result<(), String> {
        crate::selftest::run(dir)
    }
}
