//! The chapter structure of Markdown, HTML, LaTeX and reStructuredText files.

use super::files::Format;
use super::text::{normalise, strip_html, strip_latex, strip_markdown, without_comment};
use crate::model::Heading;

/// All headings with the line they start on, in document order.
pub fn headings(content: &str, format: Format) -> Vec<(u32, Heading)> {
    match format {
        Format::Markdown => markdown(content),
        Format::Html | Format::Code => html(content),
        Format::Latex => latex(content),
        Format::Rst => rst(content),
        _ => Vec::new(),
    }
}

/// The chapter path that `line` sits in, outermost first.
pub fn path_at(all: &[(u32, Heading)], line: u32) -> Vec<Heading> {
    let mut path: Vec<Heading> = Vec::new();
    for (_, h) in all.iter().take_while(|(at, _)| *at <= line) {
        path.retain(|p| p.level < h.level);
        path.push(h.clone());
    }
    path
}

fn heading(line: usize, level: u8, title: String) -> (u32, Heading) {
    (line as u32, Heading { level, title: normalise(&title) })
}

fn all_of(line: &str, c: char) -> bool {
    !line.is_empty() && line.chars().all(|x| x == c)
}

fn markdown(content: &str) -> Vec<(u32, Heading)> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    let mut start = 0;
    if lines.first().is_some_and(|l| l.trim_end() == "---") {
        // Front matter is not a heading.
        start = lines.iter().skip(1).position(|l| matches!(l.trim_end(), "---" | "...")).map_or(0, |i| i + 2);
    }
    for (i, line) in lines.iter().enumerate().skip(start) {
        let text = line.trim_start();
        let indented = line.len() - text.len() > 3;
        if let Some(f) = fence {
            if text.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| text.starts_with(f)) {
            fence = Some(f);
            continue;
        }
        if indented || text.is_empty() {
            continue;
        }
        let hashes = text.len() - text.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && (text.len() == hashes || text[hashes..].starts_with([' ', '\t'])) {
            let title = text[hashes..].trim().trim_end_matches('#');
            out.push(heading(i + 1, hashes as u8, strip_markdown(title)));
        } else if !text.starts_with(['-', '*', '+', '>', '|', '#']) {
            let under = lines.get(i + 1).map_or("", |l| l.trim());
            let level = if all_of(under, '=') {
                1
            } else if under.len() >= 3 && all_of(under, '-') {
                2
            } else {
                continue;
            };
            out.push(heading(i + 1, level, strip_markdown(text.trim_end())));
        }
    }
    out
}

fn html(content: &str) -> Vec<(u32, Heading)> {
    let lower = content.to_ascii_lowercase();
    let mut out = Vec::new();
    let (mut at, mut line, mut counted) = (0, 1, 0);
    while let Some(found) = lower[at..].find('<') {
        let open = at + found;
        let rest = &lower[open..];
        at = open + 1;
        if rest.starts_with("<!--") {
            at = open + rest.find("-->").unwrap_or(rest.len());
            continue;
        }
        let b = rest.as_bytes();
        if b.len() < 4 || b[1] != b'h' || !(b'1'..=b'6').contains(&b[2]) || !(b[3] == b'>' || b[3].is_ascii_whitespace()) {
            continue;
        }
        let close = format!("</h{}", b[2] as char);
        // Look only a little way, so that unclosed tags stay cheap.
        let near = (0..=rest.len().min(2000)).rev().find(|&i| rest.is_char_boundary(i)).unwrap_or(0);
        let Some(len) = rest[..near].find(&close) else { continue };
        line += content[counted..open].matches('\n').count();
        counted = open;
        out.push(heading(line, b[2] - b'0', strip_html(&content[open..open + len])));
        at = open + len;
    }
    out
}

fn latex(content: &str) -> Vec<(u32, Heading)> {
    const NAMES: [&str; 6] = ["part", "chapter", "section", "subsection", "subsubsection", "paragraph"];
    // Comments blanked, so that headings inside them do not count.
    let clean: String = content.split_inclusive('\n').map(|l| {
        let kept = without_comment(l);
        if kept.len() < l.len() { format!("{kept}\n") } else { l.to_string() }
    }).collect();
    let mut out: Vec<(u32, Heading)> = Vec::new();
    let (mut line, mut counted) = (1, 0);
    for (at, _) in clean.match_indices('\\') {
        let rest = &clean[at + 1..];
        let name_len = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let Some(rank) = NAMES.iter().position(|n| *n == &rest[..name_len]) else { continue };
        let mut arg = rest[name_len..].trim_start_matches('*').trim_start();
        if arg.starts_with('[') {
            arg = arg.find(']').map_or("", |e| arg[e + 1..].trim_start());
        }
        if !arg.starts_with('{') {
            continue;
        }
        let mut depth = 0;
        let end = arg.char_indices().take(500).find(|&(_, c)| {
            depth += i32::from(c == '{') - i32::from(c == '}');
            depth == 0
        });
        let Some((end, _)) = end else { continue };
        line += clean[counted..at].matches('\n').count();
        counted = at;
        out.push(heading(line, rank as u8, strip_latex(&arg[1..end])));
    }
    // The outermost command used in this file is level 1.
    let top = out.iter().map(|(_, h)| h.level).min().unwrap_or(0);
    out.iter_mut().for_each(|(_, h)| h.level = h.level - top + 1);
    out
}

fn rst(content: &str) -> Vec<(u32, Heading)> {
    let lines: Vec<&str> = content.lines().map(str::trim_end).collect();
    let adornment = |l: &str| {
        let c = l.chars().next().filter(|c| c.is_ascii_punctuation())?;
        (l.len() >= 2 && all_of(l, c)).then_some(c)
    };
    // Levels follow the order in which the adornment styles first appear.
    let mut styles: Vec<(char, bool)> = Vec::new();
    let mut out = Vec::new();
    for i in 1..lines.len() {
        let Some(c) = adornment(lines[i]) else { continue };
        let title = lines[i - 1];
        if title.trim().is_empty() || adornment(title).is_some() || lines[i].len() < title.trim().chars().count() {
            continue;
        }
        let overlined = i >= 2 && lines[i - 2] == lines[i];
        if !overlined && title.starts_with(char::is_whitespace) {
            continue;
        }
        let style = (c, overlined);
        let level = styles.iter().position(|s| *s == style).unwrap_or_else(|| {
            styles.push(style);
            styles.len() - 1
        });
        out.push(heading(i, level as u8 + 1, strip_markdown(title)));
    }
    out
}
