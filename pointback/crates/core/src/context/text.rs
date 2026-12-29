//! Comparable text: whitespace and typography folded, with source line numbers,
//! and markup removed where a viewer would not show it.

/// Normalised text that remembers which source line each part came from.
#[derive(Default)]
pub struct View {
    pub text: String,
    /// (byte offset in `text`, source line), one entry per line that has text.
    lines: Vec<(usize, u32)>,
    space: bool,
}

impl View {
    pub fn new(source: &str) -> View {
        let mut view = View { text: String::with_capacity(source.len()), ..View::default() };
        let mut line = 1;
        let mut i = 0;
        while i < source.len() {
            // Fast path: a run of visible ASCII needs no folding.
            let run = source.as_bytes()[i..].iter().take_while(|b| b.is_ascii_graphic()).count();
            if run > 0 {
                view.start(line);
                view.text.push_str(&source[i..i + run]);
                i += run;
            } else if let Some(c) = source[i..].chars().next() {
                view.push(c, line);
                line += u32::from(c == '\n');
                i += c.len_utf8();
            }
        }
        view
    }

    /// Before visible text: the pending space and the line it starts on.
    fn start(&mut self, line: u32) {
        if std::mem::take(&mut self.space) {
            self.text.push(' ');
        }
        if self.lines.last().is_none_or(|l| l.1 != line) {
            self.lines.push((self.text.len(), line));
        }
    }

    fn push(&mut self, c: char, line: u32) {
        if c.is_whitespace() {
            self.space = !self.text.is_empty();
            return;
        }
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{2032}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => '"',
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            // Invisible characters and icon-font glyphs.
            '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{fffc}' | '\u{e000}'..='\u{f8ff}' => return,
            c => c,
        };
        self.start(line);
        match c {
            '\u{2026}' => self.text.push_str("..."),
            c => self.text.push(c),
        }
    }

    pub fn line_at(&self, pos: usize) -> u32 {
        let i = self.lines.partition_point(|l| l.0 <= pos);
        self.lines.get(i.saturating_sub(1)).map_or(1, |l| l.1)
    }
}

pub fn normalise(s: &str) -> String {
    View::new(s).text
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}'
        | '\u{0e00}'..='\u{0eff}')
}

/// Long enough and specific enough to search for.
pub fn usable(needle: &str) -> bool {
    let min = if needle.chars().any(is_cjk) { 2 } else { 3 };
    needle.chars().count() >= min && needle.chars().any(char::is_alphanumeric)
}

/// Part of the needle that must occur in the raw file, to skip files cheaply.
pub fn prefilter_key(needle: &str) -> String {
    let word = needle.split(|c: char| !c.is_alphanumeric()).max_by_key(|w| w.len()).unwrap_or("");
    word.chars().take(8).collect()
}

/// Byte offsets of `needle` in `hay`. Short needles must not end inside a word.
pub fn find<'a>(hay: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    let word = |c: Option<char>| c.is_some_and(|c| (c.is_alphanumeric() || c == '_') && !is_cjk(c));
    let strict = needle.chars().count() < 24;
    let (first, last) = (word(needle.chars().next()), word(needle.chars().next_back()));
    hay.match_indices(needle).map(|m| m.0).filter(move |&at| {
        !strict
            || !(first && word(hay[..at].chars().next_back()))
                && !(last && word(hay[at + needle.len()..].chars().next()))
    })
}

fn keep_newlines(out: &mut String, skipped: &str) {
    out.extend(skipped.chars().filter(|&c| c == '\n'));
}

fn entity(s: &str) -> Option<(char, usize)> {
    let end = s.bytes().take(12).position(|b| b == b';')?;
    let name = &s[1..end];
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" | "mdash" => '-',
        "hellip" => '\u{2026}',
        "lsquo" | "rsquo" => '\'',
        "ldquo" | "rdquo" => '"',
        _ => {
            let n = name.strip_prefix('#')?;
            let code = match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    // A decoded line break must not shift the line numbers.
    Some((if c == '\n' { ' ' } else { c }, end + 1))
}

/// Length of the tag at the start of `s`, stepping over quotes and `{...}`.
fn tag_len(s: &str) -> Option<usize> {
    let (mut quote, mut braces) = (0u8, 0u32);
    for (i, b) in s.bytes().enumerate().take(4096).skip(1) {
        match b {
            _ if quote != 0 => quote = if b == quote { 0 } else { quote },
            b'"' | b'\'' => quote = b,
            b'{' => braces += 1,
            b'}' => braces = braces.saturating_sub(1),
            b'<' if braces == 0 => return None,
            b'>' if braces == 0 => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Text without tags and comments, entities decoded. Line breaks stay.
pub fn strip_html(s: &str) -> String {
    const BLOCKS: &[&str] =
        &["br", "p", "div", "li", "ul", "ol", "tr", "td", "th", "h1", "h2", "h3", "h4", "h5", "h6", "option"];
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        let rest = &s[i..];
        if rest.starts_with("<!--") {
            let len = rest.find("-->").map_or(rest.len(), |e| e + 3);
            keep_newlines(&mut out, &rest[..len]);
            i += len;
            continue;
        }
        if c == '<' && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || "/!>".contains(c)) {
            if let Some(len) = tag_len(rest) {
                let name: String =
                    rest[1..len].trim_start_matches('/').chars().take_while(char::is_ascii_alphanumeric).collect();
                if BLOCKS.contains(&name.to_ascii_lowercase().as_str()) {
                    out.push(' ');
                }
                keep_newlines(&mut out, &rest[..len]);
                i += len;
                continue;
            }
        }
        if c == '&' {
            if let Some((decoded, len)) = entity(rest) {
                out.push(decoded);
                i += len;
                continue;
            }
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Markdown (and reStructuredText) inline and block markers removed.
pub fn strip_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        let mut rest = line.trim_start_matches([' ', '\t', '>']);
        let after_hashes = rest.trim_start_matches('#');
        if after_hashes.len() < rest.len() && after_hashes.starts_with(' ') {
            rest = after_hashes;
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if rest.starts_with("- ") || rest.starts_with("+ ") || rest.starts_with("* ") {
            rest = &rest[2..];
        } else if digits > 0 && rest[digits..].starts_with(". ") {
            rest = &rest[digits + 2..];
        }
        // (where a link label ends, where its target ends)
        let mut link: Option<(usize, usize)> = None;
        let mut i = 0;
        while let Some(c) = rest[i..].chars().next() {
            if let Some((close, end)) = link {
                if i == close {
                    i = end;
                    link = None;
                    continue;
                }
            }
            let tail = &rest[i + c.len_utf8()..];
            match c {
                '[' if link.is_none() => match link_at(tail) {
                    Some((close, end)) => link = Some((i + 1 + close, i + 1 + end)),
                    None => out.push(c),
                },
                '!' if tail.starts_with('[') && link_at(&tail[1..]).is_some() => {}
                '*' | '`' => {}
                '~' if tail.starts_with('~') => i += 1,
                '|' => out.push(' '),
                '_' => {
                    let inside = rest[..i].ends_with(char::is_alphanumeric) && tail.starts_with(char::is_alphanumeric);
                    if inside {
                        out.push(c);
                    }
                }
                c => out.push(c),
            }
            i += c.len_utf8();
        }
    }
    strip_html(&out)
}

/// For the text after "[": offset of the "]" and of the end of "(url)" or "[ref]".
fn link_at(s: &str) -> Option<(usize, usize)> {
    // Looks only a little way, so that stray brackets stay cheap.
    let next = |from: usize, byte| s.bytes().skip(from).take(1000).position(|b| b == byte).map(|i| from + i);
    let close = next(0, b']')?;
    let closer = match s[close + 1..].chars().next()? {
        '(' => b')',
        '[' => b']',
        _ => return None,
    };
    let end = next(close + 2, closer)?;
    Some((close, end + 1))
}

/// LaTeX without comments, command names and braces.
pub fn strip_latex(s: &str) -> String {
    const DROP_ARGUMENT: &[&str] =
        &["cite", "citep", "citet", "ref", "eqref", "label", "index", "usepackage", "includegraphics"];
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        let kept = without_comment(line);
        let mut rest = kept;
        while let Some(c) = rest.chars().next() {
            let mut used = c.len_utf8();
            match c {
                '\\' => {
                    let name_len = rest[1..].find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len() - 1);
                    if name_len == 0 {
                        // "\%" is a percent sign, "\\" a line break.
                        match rest[1..].chars().next() {
                            Some('\\') | None => out.push(' '),
                            Some(c) => out.push(c),
                        }
                        used += rest[1..].chars().next().map_or(0, char::len_utf8);
                    } else {
                        let name = &rest[1..1 + name_len];
                        used += name_len;
                        for (open, close) in [('*', None), ('[', Some(']')), ('{', Some('}'))] {
                            let tail = &rest[used..];
                            if !tail.starts_with(open) || (open == '{' && !DROP_ARGUMENT.contains(&name)) {
                                continue;
                            }
                            used += match close {
                                Some(close) => tail.find(close).map_or(0, |e| e + 1),
                                None => 1,
                            };
                        }
                    }
                }
                '{' | '}' | '$' => {}
                '~' => out.push(' '),
                '`' | '\'' if rest[1..].starts_with(c) => {
                    out.push('"');
                    used = 2;
                }
                '`' => out.push('\''),
                '-' => {
                    out.push('-');
                    used = rest.len() - rest.trim_start_matches('-').len();
                }
                c => out.push(c),
            }
            rest = &rest[used..];
        }
        // A removed comment took the line break with it.
        if kept.len() < line.len() && line.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// A LaTeX line up to its first unescaped "%".
pub fn without_comment(line: &str) -> &str {
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if c == '%' && !escaped {
            return &line[..i];
        }
        escaped = c == '\\' && !escaped;
    }
    line
}
