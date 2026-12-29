//! Linking what was marked to places in the original files.
//!
//! Only the window's own document and files under the configured roots are
//! read. The work is bounded: the engine calls this while the person waits.

mod diagram;
mod files;
mod headings;
mod text;

#[cfg(test)]
mod tests;

use crate::model::{Element, Heading, SourceRef, TextContext, WindowInfo};
use diagram::{Diagram, Edge};
use files::Format;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use text::{find, normalise, usable, View};

const BUDGET: Duration = Duration::from_millis(130);
/// Listing folders may use this much of the budget.
const WALK_BUDGET: Duration = Duration::from_millis(80);
const MAX_FILES: usize = 4_000;
const MAX_BYTES: usize = 24 << 20;
const MAX_FILE: u64 = 1 << 20;
/// The window's own document may be larger.
const MAX_DOCUMENT: u64 = 4 << 20;
const MAX_RESULTS: usize = 8;
/// A string found this often is not counted further.
const ENOUGH: u32 = 100;
const MAX_ELEMENTS: usize = 6;

/// Find the marked text or element labels in the window's document and in the
/// files under `roots`, with line numbers, headings and diagram node ids.
pub fn locate(
    roots: &[PathBuf],
    window: Option<&WindowInfo>,
    text: Option<&TextContext>,
    elements: &[Element],
) -> Vec<SourceRef> {
    let start = Instant::now();
    let title = files::title_names(window.map_or("", |w| w.title.as_str()));
    let mut search = Search::new(text, window, elements);

    let document = [
        window.and_then(|w| w.document.as_deref()),
        text.and_then(|t| t.document.as_deref()),
        window.and_then(|w| w.url.as_deref()),
    ]
    .into_iter()
    .flatten()
    .filter_map(files::local_path)
    // The order matters: nothing is asked about a share before it is allowed.
    .find(|p| !files::remote(p, roots) && p.is_file() && (files::plausible(p) || files::inside(p, roots)));

    let mut index = None;
    let list = |index: &mut Option<Vec<PathBuf>>| {
        if index.is_none() {
            *index = Some(files::walk(roots, Instant::now() + WALK_BUDGET));
        }
    };
    // The files the window is showing: its document, else those its title names.
    let preferred: Vec<PathBuf> = match &document {
        Some(d) => vec![d.clone()],
        None if title.names.is_empty() || roots.is_empty() => Vec::new(),
        None => {
            list(&mut index);
            named_files(&title, index.as_deref().unwrap_or_default(), roots)
        }
    };
    for path in &preferred {
        search.file(path, MAX_DOCUMENT, document.is_some());
    }

    // Everything not found there is looked for in the other files.
    search.settle();
    if search.open() && !roots.is_empty() {
        list(&mut index);
        let mut rest: Vec<(&PathBuf, Format)> =
            index.iter().flatten().filter_map(|p| Some((p, files::format_of(p)?))).collect();
        rest.sort_by_cached_key(|(p, f)| (files::rank(p, *f), p.as_os_str().to_owned()));
        let done: HashSet<PathBuf> = preferred.iter().filter_map(|p| p.canonicalize().ok()).collect();
        let check_done = !done.is_empty();
        for (path, _) in rest.into_iter().take(MAX_FILES) {
            if start.elapsed() > BUDGET || search.bytes > MAX_BYTES {
                break;
            }
            if check_done && preferred.iter().any(|p| p.file_name() == path.file_name())
                && path.canonicalize().is_ok_and(|c| done.contains(&c))
            {
                continue;
            }
            search.file(path, MAX_FILE, false);
        }
    }
    search.results(&preferred)
}

/// Whether a document that an application reports may be named to the agent as
/// a file. Web addresses are no files and pass.
pub(crate) fn plausible_document(document: &str) -> bool {
    match files::local_path(document) {
        Some(path) => files::plausible(&path),
        // Not absolute, such as "\Users\x" on Windows, can still name a file.
        None => document.contains("://") || files::plausible(Path::new(document)),
    }
}

/// Files under the roots that the window title names.
fn named_files(title: &files::TitleNames, index: &[PathBuf], roots: &[PathBuf]) -> Vec<PathBuf> {
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let mut found: Vec<PathBuf> = Vec::new();
    for names in [&title.names, &title.words] {
        for name in names {
            if name.contains(['/', '\\']) {
                // A full path in the title, accepted only inside the roots.
                if let Some(p) = files::local_path(name) {
                    if !files::remote(&p, roots) && p.is_file() && files::inside(&p, roots) {
                        return vec![p];
                    }
                } else {
                    found.extend(index.iter().filter(|p| p.ends_with(name)).cloned());
                }
                continue;
            }
            let wanted = name.to_lowercase();
            found.extend(index.iter().filter(|p| lower(p).as_ref() == Some(&wanted)).cloned());
        }
        if !found.is_empty() {
            break;
        }
    }
    // "main.rs - server - Editor": prefer the one in a folder the title names.
    let hints: Vec<String> = title.parts.iter().map(|p| p.to_lowercase()).collect();
    let score = |p: &PathBuf| {
        let folders = p.parent().into_iter().flat_map(Path::components);
        folders
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .filter(|c| hints.iter().any(|h| h == c || h.ends_with(&format!("/{c}")) || h.ends_with(&format!("\\{c}"))))
            .count()
    };
    let best = found.iter().map(score).max().unwrap_or(0);
    found.retain(|p| score(p) == best);
    found.truncate(5);
    found
}

struct Needle {
    text: String,
    key: String,
    found: Found,
}

/// The best hits of one needle: a better score replaces all weaker ones.
#[derive(Default)]
struct Found {
    score: u8,
    count: u32,
    hits: Vec<Hit>,
}

struct Hit {
    path: String,
    line: u32,
    headings: Vec<Heading>,
    node: Option<String>,
    kind: &'static str,
    page: u32,
}

impl Found {
    fn add(&mut self, score: u8, hit: impl FnOnce() -> Hit) {
        if score > self.score {
            *self = Found { score, ..Found::default() };
        }
        if score == self.score {
            self.count += 1;
            if self.hits.len() < 3 {
                self.hits.push(hit());
            }
        }
    }
}

impl Needle {
    /// Whether further files may still add something.
    fn wanted(&self, is_text: bool, clues: bool) -> bool {
        // Surroundings may still single out a later occurrence of marked text.
        self.found.count < ENOUGH || (is_text && clues)
    }
}

/// One thing to find, with fallback spellings.
struct Target {
    /// Marked text, as opposed to an element name.
    is_text: bool,
    needles: Vec<Needle>,
    settled: bool,
}

impl Target {
    fn new(is_text: bool, spellings: Vec<String>) -> Target {
        let mut needles: Vec<Needle> = Vec::new();
        for s in spellings {
            if usable(&s) && !needles.iter().any(|n| n.text == s) {
                needles.push(Needle { key: text::prefilter_key(&s), text: s, found: Found::default() });
            }
        }
        Target { is_text, needles, settled: false }
    }

    /// Marked text takes the first spelling that was found, an element the
    /// most specific one (label or identifier).
    fn best(&self) -> Option<&Needle> {
        let mut found = self.needles.iter().filter(|n| n.found.count > 0);
        if self.is_text {
            found.next()
        } else {
            found.min_by_key(|n| n.found.count)
        }
    }
}

struct Search<'a> {
    targets: Vec<Target>,
    context: Option<&'a TextContext>,
    before: String,
    after: String,
    /// Edges of the diagrams that had hits.
    edges: Vec<(String, Edge, Option<String>)>,
    bytes: usize,
    /// Diagram files with a compressed page that could not be read.
    unread: HashSet<String>,
}

impl<'a> Search<'a> {
    fn new(context: Option<&'a TextContext>, window: Option<&WindowInfo>, elements: &[Element]) -> Search<'a> {
        let mut targets = Vec::new();
        if let Some(t) = context {
            targets.push(Target::new(true, text_spellings(&t.text)));
        }
        let title = normalise(window.map_or("", |w| w.title.as_str()));
        let mut names = HashSet::new();
        for e in elements {
            if names.len() >= MAX_ELEMENTS {
                break;
            }
            // Containers carry names that say nothing about one place.
            if matches!(e.role.as_str(), "window" | "pane" | "toolbar" | "menu" | "document" | "web" | "tree" | "table" | "list") {
                continue;
            }
            let value = e.value.as_deref().filter(|_| !e.secure && matches!(e.role.as_str(), "text" | "heading" | "cell" | "listitem"));
            let name = normalise(if e.name.is_empty() { value.unwrap_or("") } else { &e.name });
            let name = if name == title { String::new() } else { shorten(&name) };
            let id = e.identifier.as_deref().map(normalise).unwrap_or_default();
            let id = if id.len() >= 4 && id.chars().any(char::is_alphabetic) { id } else { String::new() };
            let target = Target::new(false, vec![id.clone(), name.clone()]);
            if !target.needles.is_empty() && names.insert((name, id)) {
                targets.push(target);
            }
        }
        targets.retain(|t| !t.needles.is_empty());
        let part = |s: Option<&str>| normalise(s.unwrap_or(""));
        Search {
            targets,
            context,
            before: part(context.map(|t| t.before.as_str())),
            after: part(context.map(|t| t.after.as_str())),
            edges: Vec::new(),
            bytes: 0,
            unread: HashSet::new(),
        }
    }

    /// Can one occurrence of the marked text be told from another?
    fn has_clues(&self) -> bool {
        !self.before.is_empty() || !self.after.is_empty() || self.context.is_some_and(|c| !c.headings.is_empty())
    }

    /// What has been found so far is not looked for in further files.
    fn settle(&mut self) {
        for t in &mut self.targets {
            t.settled = t.best().is_some();
        }
    }

    fn open(&self) -> bool {
        let clues = self.has_clues();
        self.targets.iter().any(|t| !t.settled && t.needles.iter().any(|n| n.wanted(t.is_text, clues)))
    }

    fn file(&mut self, path: &Path, max: u64, is_document: bool) {
        // The window's own document is read as text even with another extension.
        let other = || (is_document && !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))).then_some(Format::Text);
        let Some(format) = files::format_of(path).or_else(other) else { return };
        if !self.open() {
            return;
        }
        let Some(mut content) = files::read_text(path, max) else { return };
        let name = path.display().to_string();
        // Before the cheap test below: compressed pages show no labels.
        let drawio = format == Format::Drawio || format == Format::Html && diagram::is_drawio(&content);
        if drawio {
            let (expanded, failed) = diagram::expand(&content);
            if failed {
                self.unread.insert(name.clone());
            }
            if let std::borrow::Cow::Owned(expanded) = expanded {
                content = expanded;
            }
        }
        self.bytes += content.len();
        // Minified bundles: a line number would mean nothing.
        let generated = !drawio
            && matches!(format, Format::Code | Format::Data | Format::Html)
            && content.len() > 50_000
            && content.len() / (content.bytes().filter(|&b| b == b'\n').count() + 1) > 1_000;
        if generated && !is_document {
            return;
        }
        let clues = self.has_clues();
        let mut relevant = self.targets.iter().filter(|t| !t.settled).flat_map(|t| {
            t.needles.iter().filter(move |n| n.wanted(t.is_text, clues))
        });
        if !relevant.any(|n| content.contains(&n.key)) {
            return;
        }
        match format {
            Format::Drawio | Format::Svg | Format::Html if format != Format::Html || drawio => {
                let parsed = if format == Format::Svg { diagram::svg(&content) } else { diagram::drawio(&content) };
                match parsed {
                    Some(d) => {
                        self.diagram(&name, d);
                    }
                    None => self.plain(&name, &content, format, is_document, &HashSet::new()),
                }
            }
            Format::Mermaid => {
                let matched = self.diagram(&name, diagram::mermaid(&content, false));
                // Titles, notes and other diagram types are plain text.
                self.plain(&name, &content, format, is_document, &matched);
            }
            _ => self.plain(&name, &content, format, is_document, &HashSet::new()),
        }
    }

    /// Match labels. Returns which needles (target, spelling) were found.
    fn diagram(&mut self, path: &str, d: Diagram) -> HashSet<(usize, usize)> {
        let mut matched = HashSet::new();
        for (ti, t) in self.targets.iter_mut().enumerate().filter(|(_, t)| !t.settled) {
            let is_text = t.is_text;
            for (ni, n) in t.needles.iter_mut().enumerate() {
                for item in &d.items {
                    let exact = item.label == n.text;
                    if exact || find(&item.label, &n.text).next().is_some() {
                        matched.insert((ti, ni));
                        // An element's name should be the whole label.
                        n.found.add(u8::from(exact && !is_text), || Hit {
                            path: path.into(),
                            line: item.line,
                            headings: page_heading(d.pages.get(&item.page)),
                            node: item.id.clone(),
                            kind: if item.edge { "diagram-edge" } else { "diagram-node" },
                            page: item.page,
                        });
                    }
                }
            }
        }
        if !matched.is_empty() {
            let pages = d.pages;
            self.edges.extend(d.edges.into_iter().map(|e| {
                let page = pages.get(&e.page).cloned();
                (path.to_string(), e, page)
            }));
        }
        matched
    }

    fn plain(&mut self, path: &str, content: &str, format: Format, is_document: bool, skip: &HashSet<(usize, usize)>) {
        let clues = self.has_clues();
        let raw = View::new(content);
        let mut stripped: Option<View> = None;
        let mut chapters: Option<Vec<(u32, Heading)>> = None;
        let mut mermaid: Option<Diagram> = None;
        let mut edges_added = false;
        for (ti, t) in self.targets.iter_mut().enumerate().filter(|(_, t)| !t.settled) {
            let is_text = t.is_text;
            for (ni, n) in t.needles.iter_mut().enumerate() {
                if !n.wanted(is_text, clues) || skip.contains(&(ti, ni)) || !content.contains(&n.key) {
                    continue;
                }
                let mut view = &raw;
                let mut places: Vec<usize> = find(&view.text, &n.text).take(200).collect();
                if places.is_empty() {
                    view = stripped.get_or_insert_with(|| {
                        View::new(&match format {
                            Format::Markdown | Format::Rst => text::strip_markdown(content),
                            Format::Latex => text::strip_latex(content),
                            Format::Html | Format::Code => text::strip_html(content),
                            _ => String::new(),
                        })
                    });
                    places = find(&view.text, &n.text).take(200).collect();
                }
                for at in places {
                    let line = view.line_at(at);
                    // Parsed once per file, and only if a hit needs it.
                    let mut path_here = || {
                        headings::path_at(chapters.get_or_insert_with(|| headings::headings(content, format)), line)
                    };
                    let (head, tail) = (view.text[..at].trim_end(), view.text[at + n.text.len()..].trim_start());
                    let score = if is_text {
                        // The surroundings tell repeated passages apart.
                        let c = self.context;
                        let same_heading = c.and_then(|c| c.headings.last()).is_some_and(|h| {
                            path_here().last().is_some_and(|p| p.title == normalise(&h.title))
                        });
                        2 * u8::from(!self.before.is_empty() && head.ends_with(last_chars(&self.before, 20)))
                            + 2 * u8::from(!self.after.is_empty() && tail.starts_with(first_chars(&self.after, 20)))
                            + u8::from(same_heading)
                            + u8::from(is_document && c.and_then(|c| c.line) == Some(line))
                    } else {
                        // A label stands in quotes or between tags.
                        u8::from(head.ends_with(['"', '\'', '`', '>']) && tail.starts_with(['"', '\'', '`', '<']))
                    };
                    let diagram = match format {
                        Format::Markdown if content.contains("mermaid") => {
                            Some(&*mermaid.get_or_insert_with(|| diagram::mermaid(content, true)))
                        }
                        _ => None,
                    };
                    let item = diagram.and_then(|d| {
                        d.items.iter().find(|i| i.line == line && find(&i.label, &n.text).next().is_some())
                    });
                    n.found.add(score, || Hit {
                        path: path.into(),
                        line,
                        headings: path_here(),
                        node: item.and_then(|i| i.id.clone()),
                        kind: match item {
                            Some(i) if i.edge => "diagram-edge",
                            Some(_) => "diagram-node",
                            None => "text-match",
                        },
                        page: item.map_or(0, |i| i.page),
                    });
                    edges_added |= item.is_some();
                }
            }
        }
        if let Some(d) = mermaid.filter(|_| edges_added) {
            self.edges.extend(d.edges.into_iter().map(|e| (path.to_string(), e, None)));
        }
    }

    fn results(&self, preferred: &[PathBuf]) -> Vec<SourceRef> {
        let mut found = Vec::new();
        let mut nodes = HashSet::new();
        for t in &self.targets {
            let Some(n) = t.best() else { continue };
            // A very common string: one candidate is enough.
            let show = if n.found.count > 10 { 1 } else { 3 };
            for h in n.found.hits.iter().take(show) {
                if let (Some(node), "diagram-node") = (&h.node, h.kind) {
                    nodes.insert((h.path.as_str(), h.page, node.as_str()));
                }
                found.push(SourceRef {
                    path: h.path.clone(),
                    line: Some(h.line),
                    headings: h.headings.clone(),
                    matched: n.text.clone(),
                    node_id: h.node.clone(),
                    kind: h.kind.into(),
                    matches: n.found.count,
                });
            }
        }

        // The window's own files come first, narrowed to those with a hit.
        let names: Vec<String> = preferred.iter().map(|p| p.display().to_string()).collect();
        let hit: Vec<String> = names.iter().filter(|n| found.iter().any(|r| &r.path == *n)).cloned().collect();
        let shown = if hit.is_empty() { names } else { hit };
        let mut out: Vec<SourceRef> = shown
            .iter()
            .take(3)
            .map(|path| SourceRef {
                path: path.clone(),
                kind: "document".into(),
                // Said for a document only; `matched` is empty otherwise.
                matched: if self.unread.contains(path) { "compressed diagram, not read".into() } else { String::new() },
                matches: shown.len() as u32,
                ..SourceRef::default()
            })
            .collect();

        // Text first, then edges between two found nodes, then element names.
        let text_hits = self.targets.first().filter(|t| t.is_text).and_then(Target::best);
        let text_hits = text_hits.map_or(0, |n| n.found.hits.len().min(if n.found.count > 10 { 1 } else { 3 }));
        let elements = found.split_off(text_hits);
        out.extend(found);
        for (path, e, page) in &self.edges {
            if e.source != e.target
                && nodes.contains(&(path.as_str(), e.page, e.source.as_str()))
                && nodes.contains(&(path.as_str(), e.page, e.target.as_str()))
            {
                out.push(SourceRef {
                    path: path.clone(),
                    line: Some(e.line),
                    headings: page_heading(page.as_ref()),
                    matched: format!("{} -> {}", e.source_label, e.target_label),
                    node_id: Some(format!("{}->{}", e.source, e.target)),
                    kind: "diagram-edge".into(),
                    matches: 1,
                });
            }
        }
        out.extend(elements);

        let mut seen = HashSet::new();
        out.retain(|r| seen.insert((r.path.clone(), r.line, r.node_id.clone(), r.kind == "document")));
        out.truncate(MAX_RESULTS);
        out
    }
}

fn page_heading(name: Option<&String>) -> Vec<Heading> {
    name.map(|title| Heading { level: 1, title: title.clone() }).into_iter().collect()
}

/// The marked text, then parts of it for when markup or layout differ.
fn text_spellings(marked: &str) -> Vec<String> {
    let clean = |s: &str| {
        let s = normalise(s);
        shorten(s.trim_start_matches(['\u{2022}', '\u{25e6}', '\u{25aa}', ' ']))
    };
    let full = clean(marked);
    let words: Vec<&str> = full.split(' ').collect();
    let mut out = vec![full.clone()];
    let mut lines: Vec<String> = marked.lines().take(20).map(clean).filter(|l| l.chars().count() >= 8).collect();
    lines.sort_by_key(|l| std::cmp::Reverse(l.len()));
    out.extend(lines.into_iter().take(4));
    if words.len() > 8 {
        out.push(words[..6].join(" "));
        out.push(words[words.len() - 6..].join(" "));
    }
    out
}

/// A long passage is found by its beginning.
fn shorten(s: &str) -> String {
    match s.char_indices().nth(400) {
        Some((i, _)) => s[..s[..i].rfind(' ').unwrap_or(i)].to_string(),
        None => s.to_string(),
    }
}

fn last_chars(s: &str, n: usize) -> &str {
    s.char_indices().rev().nth(n - 1).map_or(s, |(i, _)| &s[i..])
}

fn first_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}
