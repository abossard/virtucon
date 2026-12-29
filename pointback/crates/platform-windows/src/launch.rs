//! Starting an agent. Arguments may contain text from the session (window
//! titles, file names), so no shell ever parses them unescaped.

use crate::win;
use pointback_core::handoff::{self, LaunchPlan};
use std::fs::File;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{
    CreateProcessW, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};

pub fn start(plan: &LaunchPlan) -> Result<(), String> {
    let failed = |e: String| format!("cannot start {}: {e}", plan.agent);
    let program = handoff::find_program(&plan.program)
        .or_else(|| Some(PathBuf::from(&plan.program)).filter(|p| p.is_file()))
        .ok_or_else(|| failed(format!("'{}' was not found on PATH", plan.program)))?;
    if !plan.cwd.is_dir() {
        return Err(failed(format!("folder {} does not exist", plan.cwd.display())));
    }
    let (exe, tail) = resolve(&program, &plan.args).map_err(failed)?;
    if plan.terminal {
        new_console(&exe, &tail, &plan.cwd).map_err(failed)
    } else {
        background(&exe, &tail, plan).map_err(failed)
    }
}

/// The executable to run and the rest of its command line.
fn resolve(program: &Path, args: &[String]) -> Result<(PathBuf, String), String> {
    let extension = program.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if extension != "cmd" && extension != "bat" {
        return Ok((program.to_path_buf(), command_tail(args)));
    }
    // npm installs agents as .cmd shims. Running their target directly keeps
    // multi-line prompts intact, which cmd.exe cannot carry.
    let dir = program.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(program).unwrap_or_default();
    if let Some(shim) = npm_shim(&text) {
        let inside = |relative: &str| dir.join(relative);
        match shim {
            Shim::Exe(target) if inside(&target).is_file() => return Ok((inside(&target), command_tail(args))),
            Shim::Node(mut node_args) if node_args.last().is_some_and(|s| inside(s).is_file()) => {
                let local = dir.join("node.exe");
                let node = if local.is_file() { Some(local) } else { handoff::find_program("node") };
                if let Some(node) = node {
                    if let Some(script) = node_args.last_mut() {
                        *script = inside(script).to_string_lossy().into_owned();
                    }
                    node_args.extend_from_slice(args);
                    return Ok((node, command_tail(&node_args)));
                }
            }
            _ => {}
        }
    }
    let script = program.to_string_lossy();
    if script.contains('"') {
        return Err("batch file name contains a quote".into());
    }
    let comspec = std::env::var_os("ComSpec").map(PathBuf::from).ok_or("ComSpec is not set")?;
    Ok((comspec, batch_tail(&script, args)))
}

#[derive(Debug, PartialEq)]
enum Shim {
    /// Target executable, relative to the shim's folder.
    Exe(String),
    /// Node options followed by the script, the script relative to the folder.
    Node(Vec<String>),
}

/// Read the target out of a shim written by npm (`cmd-shim`).
fn npm_shim(text: &str) -> Option<Shim> {
    if !text.contains("find_dp0") {
        return None;
    }
    let line = text.lines().rev().find(|l| l.contains("%*"))?;
    let line = &line[..line.find("%*")?];
    let relative = |token: &str| {
        let rest = token.strip_prefix("\"%dp0%").or_else(|| token.strip_prefix("\"%~dp0"))?;
        let rest = rest.strip_suffix('"')?.trim_start_matches('\\');
        (!rest.is_empty() && !rest.contains(['%', '"'])).then(|| rest.to_string())
    };
    if let Some(at) = line.find("\"%_prog%\"") {
        let mut tokens: Vec<&str> = line[at + "\"%_prog%\"".len()..].split_whitespace().collect();
        let script = relative(tokens.pop()?)?;
        if tokens.iter().any(|t| t.contains(['%', '"', '&', '|', '<', '>', '^'])) {
            return None;
        }
        let mut node_args: Vec<String> = tokens.into_iter().map(String::from).collect();
        node_args.push(script);
        Some(Shim::Node(node_args))
    } else {
        relative(line.trim()).filter(|t| t.to_ascii_lowercase().ends_with(".exe")).map(Shim::Exe)
    }
}

/// Quote arguments the way the C runtime splits them again.
fn command_tail(args: &[String]) -> String {
    let mut out = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\r', '"']) {
            out.push_str(arg);
            continue;
        }
        out.push('"');
        let mut slashes = 0;
        for c in arg.chars() {
            if c == '\\' {
                slashes += 1;
            } else {
                if c == '"' {
                    out.extend(std::iter::repeat_n('\\', slashes + 1));
                }
                slashes = 0;
            }
            out.push(c);
        }
        out.extend(std::iter::repeat_n('\\', slashes));
        out.push('"');
    }
    out
}

/// Command line for `cmd.exe` running a batch file. Every argument is quoted,
/// quotes are doubled and `%` is broken up so that nothing is expanded (the
/// method of Rust's standard library). Line breaks cannot pass through cmd.
fn batch_tail(script: &str, args: &[String]) -> String {
    let mut out = String::from("/e:ON /v:OFF /d /c \"");
    for (i, arg) in std::iter::once(script).chain(args.iter().map(String::as_str)).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push('"');
        let mut slashes = 0;
        for c in arg.chars() {
            let c = if matches!(c, '\r' | '\n' | '\0') { ' ' } else { c };
            if c == '\\' {
                slashes += 1;
            } else {
                if c == '"' {
                    out.extend(std::iter::repeat_n('\\', slashes));
                    out.push('"');
                } else if c == '%' {
                    out.push_str("%%cd:~,");
                }
                slashes = 0;
            }
            out.push(c);
        }
        out.extend(std::iter::repeat_n('\\', slashes));
        out.push('"');
    }
    out.push('"');
    out
}

/// A visible console of its own. Done with `CreateProcessW` because the
/// standard library would hand our own console handles to the child.
fn new_console(exe: &Path, tail: &str, cwd: &Path) -> Result<(), String> {
    let app = win::wide(&exe.to_string_lossy());
    let cwd = win::wide(&cwd.to_string_lossy());
    let mut line = win::wide(&format!("\"{}\" {tail}", exe.display()));
    let startup = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut process = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            win::pcwstr(&app),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NEW_CONSOLE,
            None,
            win::pcwstr(&cwd),
            &startup,
            &mut process,
        )
        .map_err(|e| e.to_string())?;
        let _ = CloseHandle(process.hProcess);
        let _ = CloseHandle(process.hThread);
    }
    Ok(())
}

/// No window; everything the agent prints goes into the reply file.
fn background(exe: &Path, tail: &str, plan: &LaunchPlan) -> Result<(), String> {
    let mut command = Command::new(exe);
    command.raw_arg(tail).current_dir(&plan.cwd).creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::null());
    match &plan.reply_file {
        Some(path) => {
            let failed = |e: std::io::Error| format!("{}: {e}", path.display());
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(failed)?;
            }
            let file = File::create(path).map_err(failed)?;
            command.stderr(file.try_clone().map_err(failed)?).stdout(file);
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    command.spawn().map(drop).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn quotes_like_the_c_runtime() {
        let args = words(&["-p", "say \"hi\"", r"C:\dir with space\", r#"a\"b"#, ""]);
        assert_eq!(command_tail(&args), r#"-p "say \"hi\"" "C:\dir with space\\" "a\\\"b" """#);
    }

    #[test]
    fn batch_arguments_cannot_break_out() {
        let tail = batch_tail("C:\\x.cmd", &words(&["a\" & calc & \"", "%PATH%\nnext"]));
        assert_eq!(
            tail,
            r#"/e:ON /v:OFF /d /c ""C:\x.cmd" "a"" & calc & """ "%%cd:~,%PATH%%cd:~,% next"""#
        );
    }

    #[test]
    fn reads_npm_shims() {
        let node = "@ECHO off\r\nCALL :find_dp0\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \
                    \"%_prog%\"  \"%dp0%\\node_modules\\pkg\\cli.js\" %*\r\n";
        assert_eq!(npm_shim(node), Some(Shim::Node(words(&["node_modules\\pkg\\cli.js"]))));
        let exe = "CALL :find_dp0\r\n\"%dp0%\\node_modules\\pkg\\bin\\claude.exe\"   %*\r\n";
        assert_eq!(npm_shim(exe), Some(Shim::Exe("node_modules\\pkg\\bin\\claude.exe".into())));
        assert_eq!(npm_shim("\"%~dp0..\\Code.exe\" %*"), None);
    }

    /// Run a real batch file: nothing in an argument is executed, and what
    /// arrives is what Rust's own escaping would deliver.
    #[test]
    fn runs_a_batch_file_like_the_standard_library() {
        let dir = std::env::temp_dir().join(format!("pb-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("echo args.cmd");
        // Quoted, as a shim passes them on with %*.
        std::fs::write(&script, "@echo off\r\necho %1 %2\r\n").unwrap();
        let args = words(&["x & echo INJECTED", "100% sure %PATH%"]);
        let (exe, tail) = resolve(&script, &args).unwrap();
        let ours = Command::new(exe).raw_arg(tail).output().unwrap();
        let theirs = Command::new(&script).args(&args).output().unwrap();
        let text = String::from_utf8_lossy(&ours.stdout).into_owned();
        assert_eq!(text, String::from_utf8_lossy(&theirs.stdout));
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("\"x & echo INJECTED\""), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
