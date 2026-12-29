//! Which files may be looked at, and reading them within limits.

use crate::config::expand_home;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Markdown,
    Html,
    Latex,
    Rst,
    Drawio,
    Svg,
    Mermaid,
    Code,
    Data,
    Text,
}

/// `None` for files that are not searched (binary or unknown formats).
pub fn format_of(path: &Path) -> Option<Format> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.contains(".min.") || matches!(name.as_str(), "package-lock.json" | "npm-shrinkwrap.json" | "pnpm-lock.yaml") {
        return None;
    }
    Some(match name.rsplit_once('.')?.1 {
        "md" | "markdown" | "mdx" | "qmd" | "rmd" => Format::Markdown,
        "html" | "htm" | "xhtml" | "vue" | "svelte" | "astro" | "erb" | "ejs" | "hbs" | "handlebars" | "njk"
        | "twig" | "liquid" | "php" | "cshtml" | "razor" | "xml" | "xaml" | "fxml" | "ui" | "resx" => Format::Html,
        "tex" | "ltx" => Format::Latex,
        "rst" => Format::Rst,
        "drawio" | "dio" => Format::Drawio,
        "svg" => Format::Svg,
        "mmd" | "mermaid" => Format::Mermaid,
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "py" | "rb" | "java" | "kt" | "swift" | "cs" | "rs" | "go"
        | "c" | "cc" | "cpp" | "h" | "hpp" | "m" | "mm" | "dart" | "qml" => Format::Code,
        "json" | "yaml" | "yml" | "toml" | "po" | "properties" | "strings" | "arb" | "csv" => Format::Data,
        "txt" | "adoc" | "org" | "typ" => Format::Text,
        _ => return None,
    })
}

/// Search order: the work itself, then data files, then tests.
pub fn rank(path: &Path, format: Format) -> (u8, usize) {
    let test = path.components().any(|c| {
        let c = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        matches!(c.as_str(), "test" | "tests" | "__tests__" | "spec" | "fixtures" | "testdata")
            || c.contains(".test.")
            || c.contains(".spec.")
    });
    let class = if test { 2 } else { u8::from(format == Format::Data) };
    (class, path.components().count())
}

/// Regular files under the roots, shallow ones first. Symlinks (and Windows
/// junctions) are never followed, so there are no loops and no way out.
pub fn walk(roots: &[PathBuf], deadline: Instant) -> Vec<PathBuf> {
    const SKIP: &[&str] = &[
        "node_modules", "target", "build", "dist", "out", "bin", "obj", "vendor", "coverage", "venv", "__pycache__",
        "Pods", "DerivedData",
    ];
    let mut dirs: Vec<(PathBuf, usize)> = roots.iter().map(|r| (native(&expand(r)), 0)).collect();
    let mut files = Vec::new();
    let (mut next, mut seen) = (0, 0);
    while next < dirs.len() && seen < MAX_ENTRIES && Instant::now() < deadline {
        let (dir, depth) = dirs[next].clone();
        next += 1;
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().take(MAX_ENTRIES - seen).collect();
        seen += entries.len();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') {
                continue;
            }
            if kind.is_file() {
                files.push(entry.path());
            } else if kind.is_dir() && depth < MAX_DEPTH && !SKIP.contains(&name.as_ref()) {
                dirs.push((entry.path(), depth + 1));
            }
        }
    }
    files
}

pub fn expand(path: &Path) -> PathBuf {
    path.to_str().map_or_else(|| path.to_path_buf(), expand_home)
}

/// A share or device path. Merely asking whether it exists contacts its server,
/// which on Windows may hand over the person's credentials and can stall for
/// long, so only a share that is a configured root may be asked about.
pub fn remote(path: &Path, roots: &[PathBuf]) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
    let path = plain(path);
    path.starts_with("//")
        && (path.split('/').any(|part| part == "..")
            || !roots.iter().any(|root| {
                let root = plain(&expand(root));
                let root = root.trim_end_matches('/');
                root.starts_with("//") && path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
            }))
}

/// Whether a path that an application or a window title reports may pass for
/// the person's document without being under a root. A web page chooses its own
/// title, so keys, settings and other hidden or unknown files must not.
pub fn plausible(path: &Path) -> bool {
    const UNREAD: &[&str] = &[
        "doc", "docx", "odt", "rtf", "pages", "pdf", "ppt", "pptx", "odp", "key", "xls", "xlsx", "ods", "numbers",
        "png", "jpg", "jpeg", "gif", "webp", "psd", "ai", "fig", "sketch", "indd", "afdesign",
    ];
    let hidden = path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    !hidden && !remote(path, &[]) && (format_of(path).is_some() || UNREAD.contains(&extension.as_str()))
}

/// Is `path`, with all links resolved, inside one of the roots and not hidden?
pub fn inside(path: &Path, roots: &[PathBuf]) -> bool {
    let Ok(real) = path.canonicalize() else { return false };
    roots.iter().filter_map(|r| expand(r).canonicalize().ok()).any(|root| {
        real.strip_prefix(&root).is_ok_and(|rel| !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')))
    })
}

/// The content of a text file, unless it is too large, binary or not regular.
pub fn read_text(path: &Path, max: u64) -> Option<String> {
    // Checked before opening: opening a pipe would block.
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
    fs::File::open(path).ok()?.take(max).read_to_end(&mut bytes).ok()?;
    let utf16 = |from: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|&c| from(c)).collect();
        Some(String::from_utf16_lossy(&units))
    };
    match bytes.get(..2) {
        Some([0xff, 0xfe]) => return utf16(u16::from_le_bytes),
        Some([0xfe, 0xff]) => return utf16(u16::from_be_bytes),
        _ => {}
    }
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    Some(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// A local file from a path or `file://` URL. Other addresses give `None`.
pub fn local_path(address: &str) -> Option<PathBuf> {
    let is_url = address.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:"));
    let path = if is_url {
        let rest = &address[5..];
        let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
        match rest.strip_prefix("//") {
            None => percent_decode(rest),
            Some(rest) => {
                let slash = rest.find('/')?;
                let (host, path) = rest.split_at(slash);
                match host {
                    "" | "localhost" => percent_decode(path),
                    // Some apps write "file://C:/x".
                    drive if drive.len() == 2 && drive.ends_with(':') => format!("{drive}{}", percent_decode(path)),
                    host => format!("//{host}{}", percent_decode(path)),
                }
            }
        }
    } else if address.contains("://") {
        return None;
    } else {
        address.to_string()
    };
    // "/C:/x" is how a URL writes a Windows path.
    let b = path.as_bytes();
    let drive = b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':';
    let path = expand_home(if drive { &path[1..] } else { &path });
    path.is_absolute().then(|| native(&path))
}

/// The same path written with the system's separators.
fn native(path: &Path) -> PathBuf {
    path.components().collect()
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|&c| (c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a window title says about files.
pub struct TitleNames {
    /// Parts that may be a file name or path, the most likely first.
    pub names: Vec<String>,
    /// Less likely: the last word of a part ("Editing notes.md").
    pub words: Vec<String>,
    /// All parts, to tell apart files of the same name by their folder.
    pub parts: Vec<String>,
}

/// Read titles such as "● chapter2.md - thesis - Visual Studio Code".
pub fn title_names(title: &str) -> TitleNames {
    let mut t = title.to_string();
    for separator in [" \u{2014} ", " \u{2013} ", " | ", " \u{b7} ", " \u{2022} "] {
        t = t.replace(separator, " - ");
    }
    let mut out = TitleNames { names: Vec::new(), words: Vec::new(), parts: Vec::new() };
    for part in t.split(" - ") {
        let part = part.trim().trim_start_matches(['*', '\u{25cf}', '\u{2022}', ' ']).trim_end_matches(['*', '\u{25cf}', ' ']);
        let mut forms = vec![part];
        // "name [+]", "name (Read-Only)", Vim's "name (~/folder)".
        if let Some(i) = part.rfind(" (").or_else(|| part.rfind(" [")) {
            if part.ends_with([')', ']']) {
                forms.push(part[..i].trim_end_matches(['*', ' ', '+', '=']));
                out.parts.push(part[i + 2..part.len() - 1].to_string());
            }
        }
        for form in forms {
            out.parts.push(form.to_string());
            if form.contains('.') {
                out.names.push(form.to_string());
                if let Some((_, word)) = form.rsplit_once(' ') {
                    if word.contains('.') {
                        out.words.push(word.to_string());
                    }
                }
            }
        }
    }
    out
}
