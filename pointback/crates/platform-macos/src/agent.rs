//! Starting agent programs. An app opened from the Finder gets a PATH of
//! system folders only, so Homebrew, npm and similar folders are added.

use pointback_core::config::home_dir;
use pointback_core::handoff::{posix_script, LaunchPlan};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn launch(plan: &LaunchPlan) -> Result<(), String> {
    let path = search_path(&std::env::var("PATH").unwrap_or_default(), None, &home_dir());
    if plan.terminal {
        open_in_terminal(plan, &path)
    } else {
        run_in_background(plan, &path)
    }
}

/// Terminal.app (or whatever handles `.command` files) runs the plan.
fn open_in_terminal(plan: &LaunchPlan, path: &str) -> Result<(), String> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let file = std::env::temp_dir().join(format!("pointback-{}-{nanos}.command", std::process::id()));
    let failed = |e: std::io::Error| format!("{}: {e}", file.display());
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o700).open(&file).map_err(failed)?;
    out.write_all(command_file(&posix_script(plan), path).as_bytes()).map_err(failed)?;
    out.set_permissions(std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
    drop(out);
    let status = Command::new("/usr/bin/open").arg(&file).status().map_err(|e| format!("open: {e}"))?;
    status.success().then_some(()).ok_or_else(|| format!("could not open {} ({status})", file.display()))
}

/// The script with its own removal and the wider PATH after the `#!` line.
fn command_file(script: &str, path: &str) -> String {
    let (shebang, body) = match script.split_once('\n') {
        Some((first, rest)) if first.starts_with("#!") => (first, rest),
        _ => ("#!/bin/sh", script),
    };
    let quoted = path.replace('\'', r"'\''");
    format!("{shebang}\nrm -f -- \"$0\"\nexport PATH='{quoted}'\n{body}\n")
}

fn run_in_background(plan: &LaunchPlan, path: &str) -> Result<(), String> {
    let program = resolve(&plan.program, path)
        .ok_or_else(|| format!("agent '{}': program '{}' was not found", plan.agent, plan.program))?;
    let mut command = Command::new(program);
    command.args(&plan.args).current_dir(&plan.cwd).env("PATH", path).stdin(Stdio::null()).process_group(0);
    match &plan.reply_file {
        Some(reply) => {
            let create = |p: &Path| std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()));
            if let Some(dir) = reply.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            let mut errors = reply.clone().into_os_string();
            errors.push(".stderr.log");
            command.stdout(create(reply)?).stderr(create(Path::new(&errors))?);
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    let mut child = command.spawn().map_err(|e| format!("agent '{}': {e}", plan.agent))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn resolve(program: &str, path: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    let runnable = |p: &PathBuf| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    std::env::split_paths(path).map(|d| d.join(program)).find(runnable)
}

/// The login shell's folders, then `current`, then the usual install places.
pub fn search_path(current: &str, shell: Option<&str>, home: &Path) -> String {
    let mut extra: Vec<PathBuf> =
        ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"].map(PathBuf::from).to_vec();
    let in_home = [
        ".local/bin",
        ".claude/local",
        ".npm-global/bin",
        ".bun/bin",
        ".volta/bin",
        ".cargo/bin",
        ".asdf/shims",
        ".local/share/mise/shims",
        "Library/pnpm",
    ];
    extra.extend(in_home.map(|d| home.join(d)));
    // Newest Node installed with nvm.
    let versions = std::fs::read_dir(home.join(".nvm/versions/node")).into_iter().flatten().flatten();
    let number = |p: &PathBuf| -> Vec<u32> {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        name.trim_start_matches('v').split('.').filter_map(|n| n.parse().ok()).collect()
    };
    if let Some(newest) = versions.map(|e| e.path()).max_by_key(number) {
        extra.push(newest.join("bin"));
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    let listed = std::env::split_paths(shell.unwrap_or("")).chain(std::env::split_paths(current));
    let found = extra.into_iter().filter(|d| d.is_dir());
    for dir in listed.chain(found) {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).map_or_else(|_| current.to_string(), |p| p.to_string_lossy().into_owned())
}

/// PATH as the person's shell sets it up. Gives up after a few seconds.
pub fn login_shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let file = std::env::temp_dir().join(format!("pointback-path-{}", std::process::id()));
    let out = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file).ok()?;
    // Only PATH is printed, so no other variable reaches the disk. A file, not
    // a pipe: a profile may leave a process behind that keeps a pipe open.
    let mut child = Command::new(shell)
        .args(["-ilc", "echo; /usr/bin/printenv PATH"])
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    let printed = std::fs::read(&file).ok();
    let _ = std::fs::remove_file(&file);
    let printed = String::from_utf8_lossy(&printed?).into_owned();
    // The profile may have printed things of its own before.
    printed.lines().rev().find(|l| l.starts_with('/')).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(program: &str, args: &[&str], reply: Option<PathBuf>) -> LaunchPlan {
        LaunchPlan {
            agent: "test".into(),
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: std::env::temp_dir(),
            terminal: false,
            reply_file: reply,
        }
    }

    #[test]
    fn command_file_keeps_the_shebang_first() {
        let text = command_file("#!/bin/bash\necho hi\n", "/a:/it's");
        assert!(text.starts_with("#!/bin/bash\nrm -f -- \"$0\"\nexport PATH='/a:/it'\\''s'\necho hi\n"), "{text}");
        assert!(command_file("echo hi", "/a").starts_with("#!/bin/sh\n"));
    }

    #[test]
    fn search_path_keeps_order_without_repeats() {
        let path = search_path("/usr/bin:/bin", Some("/x:/usr/bin"), Path::new("/nonexistent"));
        assert!(path.starts_with("/x:/usr/bin:/bin"), "{path}");
    }

    #[test]
    fn background_run_writes_the_reply() {
        let reply = std::env::temp_dir().join(format!("pointback-test-{}/reply.md", std::process::id()));
        run_in_background(&plan("sh", &["-c", "echo done; echo oops >&2"], Some(reply.clone())), "/bin:/usr/bin")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(&reply).unwrap_or_default() != "done\n" && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read_to_string(&reply).unwrap(), "done\n");
        let _ = std::fs::remove_dir_all(reply.parent().unwrap());
        assert!(run_in_background(&plan("no-such-program-here", &[], None), "/bin").is_err());
    }
}
