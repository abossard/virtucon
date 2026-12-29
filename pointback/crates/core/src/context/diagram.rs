//! Labelled nodes and edges of draw.io, SVG and Mermaid diagrams.

use super::files::percent_decode;
use super::text::{normalise, strip_html};
use roxmltree::{Document, Node, ParsingOptions};
use std::borrow::Cow;
use std::collections::HashMap;

/// Compressed pages may unpack to this much in all.
const MAX_UNPACKED: usize = 16 << 20;

/// A visible label and what carries it.
pub struct Item {
    pub line: u32,
    pub label: String,
    /// Node id, or "source->target" for an edge.
    pub id: Option<String>,
    pub edge: bool,
    pub page: u32,
}

pub struct Edge {
    pub line: u32,
    pub source: String,
    pub target: String,
    pub source_label: String,
    pub target_label: String,
    pub page: u32,
}

#[derive(Default)]
pub struct Diagram {
    pub items: Vec<Item>,
    pub edges: Vec<Edge>,
    /// Page names of multi-page draw.io files.
    pub pages: HashMap<u32, String>,
}

fn label(html: &str) -> String {
    normalise(&strip_html(html))
}

fn parse(content: &str) -> Option<Document<'_>> {
    // SVG files often carry a DOCTYPE; roxmltree limits entity expansion itself.
    let options = ParsingOptions { allow_dtd: true, nodes_limit: 200_000, ..ParsingOptions::default() };
    Document::parse_with_options(content, options).ok()
}

/// Line numbers for byte offsets (roxmltree's own lookup rescans every time).
struct Lines(Vec<usize>);

impl Lines {
    fn new(content: &str) -> Lines {
        Lines(content.match_indices('\n').map(|m| m.0).collect())
    }

    fn of(&self, node: Node) -> u32 {
        self.0.partition_point(|&n| n < node.range().start) as u32 + 1
    }
}

pub fn is_drawio(content: &str) -> bool {
    let head = &content.as_bytes()[..content.len().min(600)];
    let head = String::from_utf8_lossy(head);
    head.contains("<mxfile") || head.contains("<mxGraphModel")
}

/// draw.io can store a page as base64 of the raw deflate of its percent-encoded
/// XML. Such pages are written out in place, so that they are searched like
/// plain ones. The XML goes on the line of its `<diagram>` element and later
/// lines keep their numbers. The flag is true if a page could not be read.
pub fn expand(content: &str) -> (Cow<'_, str>, bool) {
    let Some(doc) = parse(content) else { return (content.into(), false) };
    let (mut out, mut done, mut failed) = (String::new(), 0, false);
    let mut room = MAX_UNPACKED;
    for page in doc.descendants().filter(|n| n.has_tag_name("diagram") && !n.children().any(|c| c.is_element())) {
        let Some(node) = page.first_child().filter(|c| c.text().is_some_and(|t| !t.trim().is_empty())) else {
            continue;
        };
        let Some(xml) = unpack(node.text().unwrap_or(""), room) else {
            failed = true;
            continue;
        };
        room = room.saturating_sub(xml.len());
        let range = node.range();
        out.push_str(&content[done..range.start]);
        out.push_str(&xml.replace(['\r', '\n'], " "));
        out.extend(content[range.clone()].chars().filter(|&c| c == '\n'));
        done = range.end;
    }
    if done == 0 {
        return (content.into(), failed);
    }
    out.push_str(&content[done..]);
    (out.into(), failed)
}

fn unpack(text: &str, limit: usize) -> Option<String> {
    let packed = base64(text)?;
    let bytes = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, limit).ok()?;
    let xml = percent_decode(std::str::from_utf8(&bytes).ok()?);
    xml.trim_start().starts_with('<').then_some(xml)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

/// draw.io XML with its pages written out. `None` if it cannot be parsed.
pub fn drawio(content: &str) -> Option<Diagram> {
    struct Cell {
        id: String,
        parent: String,
        label: String,
        edge: bool,
        source: String,
        target: String,
        line: u32,
        page: u32,
    }
    let doc = parse(content)?;
    let lines = Lines::new(content);
    let mut out = Diagram::default();
    let mut cells = Vec::new();
    let mut page = 0;
    for node in doc.descendants().filter(Node::is_element) {
        match node.tag_name().name() {
            "diagram" => {
                page += 1;
                if let Some(name) = node.attribute("name") {
                    out.pages.insert(page, normalise(name));
                }
            }
            "mxCell" => {
                // <object> and <UserObject> wrap a cell and hold its id and label.
                let outer = node.parent_element().filter(|p| matches!(p.tag_name().name(), "object" | "UserObject"));
                let attr = |name| node.attribute(name).unwrap_or("").to_string();
                let from_outer = |name| outer.and_then(|o| o.attribute(name));
                cells.push(Cell {
                    id: from_outer("id").map_or_else(|| attr("id"), String::from),
                    parent: attr("parent"),
                    label: label(from_outer("label").or(node.attribute("value")).unwrap_or("")),
                    edge: node.attribute("edge") == Some("1"),
                    source: attr("source"),
                    target: attr("target"),
                    line: lines.of(outer.unwrap_or(node)),
                    page,
                });
            }
            _ => {}
        }
    }
    let by_id: HashMap<(u32, &str), usize> =
        cells.iter().enumerate().map(|(i, c)| ((c.page, c.id.as_str()), i)).collect();
    let cell = |page, id: &str| by_id.get(&(page, id)).map(|&i| &cells[i]);
    // Edge labels may sit in child cells of the edge.
    let mut edge_text: HashMap<(u32, &str), &str> = HashMap::new();
    for c in cells.iter().filter(|c| !c.label.is_empty()) {
        let edge = if c.edge { Some(c) } else { cell(c.page, &c.parent).filter(|p| p.edge) };
        let id = match edge {
            Some(e) => {
                edge_text.insert((e.page, e.id.as_str()), &c.label);
                if !e.source.is_empty() && !e.target.is_empty() {
                    format!("{}->{}", e.source, e.target)
                } else {
                    e.id.clone()
                }
            }
            None => c.id.clone(),
        };
        out.items.push(Item { line: c.line, label: c.label.clone(), id: Some(id), edge: edge.is_some(), page: c.page });
    }
    for c in cells.iter().filter(|c| c.edge && !c.source.is_empty() && !c.target.is_empty()) {
        let name = |id: &str| cell(c.page, id).map(|c| c.label.clone()).filter(|l| !l.is_empty()).unwrap_or(id.into());
        out.edges.push(Edge {
            line: c.line,
            source: c.source.clone(),
            target: c.target.clone(),
            source_label: name(&c.source),
            target_label: name(&c.target),
            page: c.page,
        });
    }
    Some(out)
}

/// Text of SVG `<text>`, `<title>` and `<foreignObject>` elements.
pub fn svg(content: &str) -> Option<Diagram> {
    let doc = parse(content)?;
    let lines = Lines::new(content);
    let mut out = Diagram::default();
    for node in doc.descendants().filter(Node::is_element) {
        if !matches!(node.tag_name().name(), "text" | "title" | "foreignObject") {
            continue;
        }
        let mut text = String::new();
        for d in node.descendants() {
            if d.is_text() {
                text.push_str(d.text().unwrap_or(""));
            } else if d.attribute("x").is_some() || d.attribute("dy").is_some() || matches!(d.tag_name().name(), "div" | "p" | "br") {
                // A new visual line.
                text.push(' ');
            }
        }
        let label = normalise(&text);
        let id = node.ancestors().find_map(|a| a.attribute("data-cell-id").or(a.attribute("id"))).map(String::from);
        // The outermost element has no id of its own to report.
        let id = id.filter(|i| doc.root_element().attribute("id") != Some(i));
        if !label.is_empty() {
            out.items.push(Item { line: lines.of(node), label, id, edge: false, page: 0 });
        }
    }
    Some(out)
}

/// Flowcharts and sequence diagrams. With `fenced`, only the ```` ```mermaid ````
/// blocks of a Markdown file are read; `page` then numbers the blocks.
pub fn mermaid(content: &str, fenced: bool) -> Diagram {
    let mut out = Diagram::default();
    let mut block = Block::default();
    let mut inside = !fenced;
    let mut blocks = 0;
    for (i, raw) in content.lines().enumerate() {
        let line = raw.trim();
        if fenced && (line.starts_with("```") || line.starts_with("~~~")) {
            std::mem::take(&mut block).finish(&mut out);
            inside = !inside && line[3..].trim_start_matches(['`', '~', ' ', '{']).starts_with("mermaid");
            blocks += 1;
            block.page = blocks;
        } else if inside && !line.is_empty() && !line.starts_with("%%") {
            block.line(line, i as u32 + 1);
        }
    }
    block.finish(&mut out);
    out
}

#[derive(Default, PartialEq)]
enum Kind {
    #[default]
    Unknown,
    Flow,
    Sequence,
}

struct Seen {
    id: String,
    label: Option<String>,
    line: u32,
}

#[derive(Default)]
struct Block {
    kind: Kind,
    page: u32,
    nodes: Vec<Seen>,
    index: HashMap<String, usize>,
    /// (source, target, label, line)
    links: Vec<(String, String, String, u32)>,
}

impl Block {
    fn node(&mut self, id: &str, text: Option<&str>, line: u32) {
        let i = *self.index.entry(id.to_string()).or_insert_with(|| {
            self.nodes.push(Seen { id: id.to_string(), label: None, line });
            self.nodes.len() - 1
        });
        if let Some(text) = text {
            self.nodes[i].label = Some(label(text));
            self.nodes[i].line = line;
        }
    }

    fn line(&mut self, line: &str, at: u32) {
        let first = line.split_whitespace().next().unwrap_or("");
        match first {
            "graph" | "flowchart" if self.kind == Kind::Unknown => self.kind = Kind::Flow,
            "sequenceDiagram" => self.kind = Kind::Sequence,
            "end" | "classDef" | "class" | "style" | "linkStyle" | "click" | "direction" => {}
            "subgraph" if self.kind == Kind::Flow => {
                let rest = line[first.len()..].trim();
                match node_ref(rest) {
                    Some((id, Some(text), _)) => self.node(id, Some(text), at),
                    _ => self.node(rest, Some(rest.trim_matches('"')), at),
                }
            }
            _ => match self.kind {
                Kind::Flow => self.flow(line, at),
                Kind::Sequence => self.sequence(line, first, at),
                Kind::Unknown => {}
            },
        }
    }

    /// `A[One] & B -->|yes| C -- no --> D`
    fn flow(&mut self, line: &str, at: u32) {
        let mut rest = line;
        let mut from: Vec<String> = Vec::new();
        let mut through = String::new();
        loop {
            let mut group = Vec::new();
            while let Some((id, text, after)) = node_ref(rest.trim_start()) {
                self.node(id, text, at);
                group.push(id.to_string());
                rest = after.trim_start();
                match rest.strip_prefix('&') {
                    Some(r) => rest = r,
                    None => break,
                }
            }
            if group.is_empty() {
                return;
            }
            for a in &from {
                for b in &group {
                    self.links.push((a.clone(), b.clone(), through.clone(), at));
                }
            }
            let Some((text, after)) = link(rest) else {
                rest = match rest.strip_prefix(';') {
                    Some(r) => r,
                    None => return,
                };
                from.clear();
                continue;
            };
            through = label(text);
            from = group;
            rest = after;
        }
    }

    fn sequence(&mut self, line: &str, first: &str, at: u32) {
        if matches!(first, "participant" | "actor") {
            let rest = line[first.len()..].trim();
            let (id, text) = rest.split_once(" as ").unwrap_or((rest, rest));
            self.node(id.trim(), Some(text), at);
            return;
        }
        let (head, message) = line.split_once(':').unwrap_or((line, ""));
        let Some(dash) = head.find('-') else { return };
        let source = head[..dash].trim().trim_end_matches('<');
        let tail = head[dash..].trim_start_matches(['-', '>', 'x', ')']);
        let target = tail.trim().trim_start_matches(['+', '-']);
        let arrow = &head[dash..head.len() - tail.len()];
        if source.is_empty() || target.is_empty() || !arrow.contains(['>', 'x', ')']) {
            return;
        }
        self.node(source, None, at);
        self.node(target, None, at);
        self.links.push((source.into(), target.into(), label(message), at));
    }

    fn finish(self, out: &mut Diagram) {
        let page = self.page;
        let name = |id: &str| {
            let node = self.index.get(id).map(|&i| &self.nodes[i]);
            node.and_then(|n| n.label.clone()).unwrap_or_else(|| id.to_string())
        };
        for n in &self.nodes {
            let text = n.label.clone().unwrap_or_else(|| n.id.clone());
            out.items.push(Item { line: n.line, label: text, id: Some(n.id.clone()), edge: false, page });
        }
        for (source, target, text, line) in &self.links {
            if !text.is_empty() {
                let id = Some(format!("{source}->{target}"));
                out.items.push(Item { line: *line, label: text.clone(), id, edge: true, page });
            }
            out.edges.push(Edge {
                line: *line,
                source: source.clone(),
                target: target.clone(),
                source_label: name(source),
                target_label: name(target),
                page,
            });
        }
    }
}

/// A node at the start of `s`: id, label if it has a shape, and the rest.
fn node_ref(s: &str) -> Option<(&str, Option<&str>, &str)> {
    const SHAPES: [(&str, &str); 12] = [
        ("(((", ")))"), ("((", "))"), ("([", "])"), ("[[", "]]"), ("[(", ")]"), ("{{", "}}"),
        ("[/", "]"), ("[\\", "]"), ("[", "]"), ("(", ")"), ("{", "}"), (">", "]"),
    ];
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut end = 0;
    for (i, c) in s.char_indices() {
        // "-" belongs to the id only between letters; "A-->B" is a link.
        if word(c) || (c == '-' && i > 0 && s[i + 1..].starts_with(word)) {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let (id, mut rest) = s.split_at(end);
    let mut text = None;
    let shaped = rest.trim_start();
    for (open, close) in SHAPES {
        let Some(body) = shaped.strip_prefix(open) else { continue };
        let found = match body.strip_prefix('"') {
            Some(quoted) => quoted.find('"').and_then(|q| {
                let after = &quoted[q + 1..];
                after.find(close).map(|c| (&quoted[..q], &after[c + close.len()..]))
            }),
            None => body.find(close).map(|c| (body[..c].trim_end_matches(['/', '\\']), &body[c + close.len()..])),
        };
        if let Some((t, after)) = found {
            text = Some(t.trim_matches('`'));
            rest = after;
            break;
        }
    }
    // Newer syntax: A@{ shape: rect, label: "text" }
    if let Some(body) = rest.strip_prefix("@{") {
        let close = body.find('}')?;
        text = body[..close].split_once("label:").and_then(|(_, l)| l.split('"').nth(1));
        rest = &body[close + 1..];
    }
    if let Some(class) = rest.strip_prefix(":::") {
        rest = class.trim_start_matches(word);
    }
    Some((id, text, rest))
}

/// A link at the start of `s`: its label and what follows.
fn link(s: &str) -> Option<(&str, &str)> {
    let arrow = |c: char| "-=.<>~".contains(c);
    let s = s.strip_prefix(['o', 'x']).filter(|r| r.starts_with(['-', '='])).unwrap_or(s);
    let after = s.trim_start_matches(arrow);
    let run = &s[..s.len() - after.len()];
    if run.len() < 2 {
        return None;
    }
    // "-- text -->", "== text ==>", "-. text .->"
    if matches!(run, "--" | "==" | "-.") && !after.trim_start().starts_with('|') {
        let close = ["--", "==", ".-"].iter().filter_map(|c| after.find(c)).min()?;
        let tail = after[close..].trim_start_matches(arrow);
        return Some((after[..close].trim().trim_matches('"'), head(tail)));
    }
    let after = head(after).trim_start();
    match after.strip_prefix('|').and_then(|a| a.split_once('|')) {
        Some((text, rest)) => Some((text.trim().trim_matches('"'), rest)),
        None => Some(("", after)),
    }
}

/// Step over a circle or cross arrow head.
fn head(s: &str) -> &str {
    s.strip_prefix(['o', 'x']).filter(|r| r.starts_with([' ', '|'])).unwrap_or(s)
}
