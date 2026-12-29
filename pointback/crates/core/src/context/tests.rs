use super::*;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Dir(PathBuf);

impl Dir {
    fn new(files: &[(&str, &str)]) -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pointback-context-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        Dir(dir)
    }

    fn roots(&self) -> Vec<PathBuf> {
        vec![self.0.clone()]
    }

    fn path(&self, name: &str) -> String {
        name.split('/').fold(self.0.clone(), |p, part| p.join(part)).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn marked(text: &str) -> TextContext {
    TextContext { text: text.into(), ..TextContext::default() }
}

fn titled(title: &str) -> WindowInfo {
    WindowInfo { title: title.into(), ..WindowInfo::default() }
}

fn element(role: &str, name: &str) -> Element {
    Element { role: role.into(), name: name.into(), ..Element::default() }
}

fn titles(r: &SourceRef) -> Vec<&str> {
    r.headings.iter().map(|h| h.title.as_str()).collect()
}

const CHAPTER: &str = "---
title: x
---
# Thesis

## Methods

```sh
# not a heading
```

### Sampling

We drew a **random**
sample of 40 [participants](http://x.y) from the registry.

## Results

The sample was too small.
";

#[test]
fn markdown_line_and_heading_path_through_markup() {
    let d = Dir::new(&[("docs/chapter2.md", CHAPTER)]);
    let found = locate(&d.roots(), None, Some(&marked("We drew a random sample of\u{a0}40 participants")), &[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let r = &found[0];
    assert_eq!((r.line, r.kind.as_str(), r.matches), (Some(14), "text-match", 1));
    assert_eq!(titles(r), ["Thesis", "Methods", "Sampling"]);
    assert_eq!(r.path, d.path("docs/chapter2.md"));
}

#[test]
fn title_names_the_file_and_is_preferred() {
    let d = Dir::new(&[
        ("a/chapter2.md", CHAPTER),
        ("notes.md", "The sample was too small.\n"),
        ("other/chapter2.md", "# Other\n"),
    ]);
    let w = titled("\u{25cf} chapter2.md - a - Visual Studio Code");
    let found = locate(&d.roots(), Some(&w), Some(&marked("The sample was too small.")), &[]);
    assert_eq!(found[0].kind, "document");
    assert_eq!((found[0].path.clone(), found[0].line, found[0].matched.as_str()), (d.path("a/chapter2.md"), None, ""));
    assert_eq!((found[1].path.clone(), found[1].line, found[1].matches), (d.path("a/chapter2.md"), Some(19), 1));
    assert_eq!(found.len(), 2, "{found:?}");

    // Without a folder hint, the file that has the text is the one.
    let found = locate(&d.roots(), Some(&titled("chapter2.md [+]")), Some(&marked("sample was too small")), &[]);
    assert_eq!((found[0].path.clone(), found[0].matches), (d.path("a/chapter2.md"), 1));
}

#[test]
fn document_url_outside_roots_is_read_and_percent_decoded() {
    let d = Dir::new(&[("my notes/caf\u{e9}.md", "# Menu\nCr\u{e8}me br\u{fb}l\u{e9}e \u{2014} \u{201c}today\u{201d}\n")]);
    let path = d.path("my%20notes/caf%C3%A9.md").replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    let w = WindowInfo { url: Some(url), ..WindowInfo::default() };
    let found = locate(&[], Some(&w), Some(&marked("Cr\u{e8}me br\u{fb}l\u{e9}e - \"today\"")), &[]);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1].line, Some(2));
    assert_eq!(titles(&found[1]), ["Menu"]);
    assert!(files::local_path("https://example.org/a.md").is_none());
    assert!(files::local_path("notes.md").is_none());
}

#[test]
fn context_and_matches_for_repeated_text() {
    let body = "Alpha: click here to go.\nBeta: click here to stay.\nGamma: click here to stop.\n";
    let d = Dir::new(&[("a.txt", body)]);
    let found = locate(&d.roots(), None, Some(&marked("click here")), &[]);
    assert_eq!(found.iter().map(|r| (r.line, r.matches)).collect::<Vec<_>>(), [(Some(1), 3), (Some(2), 3), (Some(3), 3)]);
    let t = TextContext { before: "to go.\nBeta: ".into(), ..marked("click here") };
    let found = locate(&d.roots(), None, Some(&t), &[]);
    assert_eq!((found.len(), found[0].line, found[0].matches), (1, Some(2), 1));
}

#[test]
fn element_labels_in_web_sources() {
    let d = Dir::new(&[
        ("src/Form.tsx", "// Save the form\nexport function Form() {\n  return <button id=\"save-profile\" onClick={() => save()}>\n    Save\n  </button>;\n}\n"),
        ("src/index.html", "<h1>Account</h1>\n<!-- <h2>old</h2> -->\n<h2>Pro<em>file</em></h2>\n<p>Change <b>your</b> picture</p>\n"),
    ]);
    let found = locate(&d.roots(), None, None, &[element("window", "Account"), element("button", "Save")]);
    // The label between tags wins over the comment.
    assert_eq!((found.len(), found[0].line, found[0].matches), (1, Some(4), 1), "{found:?}");
    let found = locate(&d.roots(), None, Some(&marked("Change your picture")), &[]);
    assert_eq!(found[0].line, Some(4));
    assert_eq!(titles(&found[0]), ["Account", "Profile"]);
    // A unique identifier beats the label.
    let mut button = element("button", "Save");
    button.identifier = Some("save-profile".into());
    let found = locate(&d.roots(), None, None, &[button]);
    assert_eq!((found[0].matched.as_str(), found[0].line), ("save-profile", Some(3)));
}

#[test]
fn latex_and_rst_headings() {
    let tex = "\\chapter{Intro}\n% \\section{gone}\n\\section*{The \\emph{second} part}\nWe show \\textbf{a new} bound~\\cite{k} of 50\\% here.\n";
    let rst = "=====\nGuide\n=====\n\nSetup\n-----\n\nRun the *installer* twice.\n";
    let d = Dir::new(&[("p.tex", tex), ("g.rst", rst)]);
    let found = locate(&d.roots(), None, Some(&marked("We show a new bound")), &[]);
    assert_eq!(found[0].line, Some(4));
    assert_eq!(titles(&found[0]), ["Intro", "The second part"]);
    assert_eq!(found[0].headings[0].level, 1);
    let found = locate(&d.roots(), None, Some(&marked("Run the installer twice.")), &[]);
    assert_eq!((found[0].line, titles(&found[0])), (Some(8), vec!["Guide", "Setup"]));
}

const DRAWIO: &str = r#"<mxfile><diagram name="Checkout">
<mxGraphModel><root>
<mxCell id="0"/><mxCell id="1" parent="0"/>
<mxCell id="n1" value="&lt;div&gt;Enter&lt;br&gt;address&lt;/div&gt;" vertex="1" parent="1"/>
<object label="Pay now" id="n2"><mxCell vertex="1" parent="1"/></object>
<mxCell id="e1" edge="1" source="n1" target="n2" parent="1"/>
<mxCell id="l1" value="address ok" vertex="1" parent="e1"/>
</root></mxGraphModel></diagram></mxfile>"#;

#[test]
fn drawio_nodes_and_edges() {
    let d = Dir::new(&[("flow.drawio", DRAWIO), ("copy/flow.xml", "<a/>")]);
    let found = locate(&d.roots(), None, None, &[element("shape", "Enter address"), element("shape", "Pay now")]);
    let got: Vec<_> = found.iter().map(|r| (r.kind.as_str(), r.node_id.as_deref().unwrap(), r.line.unwrap())).collect();
    assert_eq!(got, [("diagram-edge", "n1->n2", 6), ("diagram-node", "n1", 4), ("diagram-node", "n2", 5)]);
    assert_eq!(found[0].matched, "Enter address -> Pay now");
    assert_eq!(titles(&found[1]), ["Checkout"]);
    let found = locate(&d.roots(), None, Some(&marked("address ok")), &[]);
    assert_eq!((found[0].kind.as_str(), found[0].node_id.as_deref()), ("diagram-edge", Some("n1->n2")));
}

#[test]
fn svg_text() {
    let svg = "<?xml version=\"1.0\"?>\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"x\">\n<svg xmlns=\"http://www.w3.org/2000/svg\">\n<g id=\"box7\">\n<text><tspan x=\"0\">Order</tspan><tspan x=\"0\">service</tspan></text></g></svg>";
    let d = Dir::new(&[("arch.svg", svg)]);
    let found = locate(&d.roots(), None, None, &[element("text", "Order service")]);
    assert_eq!((found[0].kind.as_str(), found[0].node_id.as_deref(), found[0].line), ("diagram-node", Some("box7"), Some(5)));
}

#[test]
fn mermaid_in_files_and_markdown() {
    let md = "# Flow\n\n```mermaid\nflowchart LR\n  A[Start here] -->|go on| B{\"Is it valid?\"}\n  B -- not at all --> C((Stop))\n```\n";
    let d = Dir::new(&[("readme.md", md), ("s.mmd", "sequenceDiagram\n participant U as Customer\n U->>Shop: place order\n")]);
    let found = locate(&d.roots(), None, None, &[element("text", "Start here"), element("text", "Is it valid?")]);
    let got: Vec<_> = found.iter().map(|r| (r.kind.as_str(), r.node_id.as_deref().unwrap())).collect();
    assert_eq!(got, [("diagram-edge", "A->B"), ("diagram-node", "A"), ("diagram-node", "B")]);
    assert_eq!(titles(&found[1]), ["Flow"]);
    let found = locate(&d.roots(), None, Some(&marked("not at all")), &[]);
    assert_eq!((found[0].kind.as_str(), found[0].node_id.as_deref()), ("diagram-edge", Some("B->C")));
    let found = locate(&d.roots(), None, Some(&marked("place order")), &[]);
    assert_eq!((found[0].node_id.as_deref(), found[0].line), (Some("U->Shop"), Some(3)));
    let found = locate(&d.roots(), None, None, &[element("text", "Customer")]);
    assert_eq!((found[0].node_id.as_deref(), found[0].line), (Some("U"), Some(2)));
}

#[test]
fn ignores_short_binary_large_hidden_and_build_files() {
    let big = format!("findme phrase\n{}", "x\n".repeat(600_000));
    let d = Dir::new(&[
        ("node_modules/a.md", "findme phrase"),
        ("target/a.md", "findme phrase"),
        (".git/a.md", "findme phrase"),
        (".env", "findme phrase"),
        ("bin.txt", "findme phrase\0"),
        ("big.txt", &big),
        ("a.min.js", "findme phrase"),
        ("short.txt", "ok go\n"),
    ]);
    assert!(locate(&d.roots(), None, Some(&marked("findme phrase")), &[]).is_empty());
    assert!(locate(&d.roots(), None, Some(&marked("ok")), &[element("button", "go")]).is_empty());
    // Partial words do not match, and nothing to search gives nothing.
    assert!(locate(&d.roots(), None, Some(&marked("sho")), &[]).is_empty());
    assert!(locate(&d.roots(), Some(&titled("Chrome")), None, &[]).is_empty());
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed_and_title_paths_stay_inside() {
    use std::os::unix::fs::symlink;
    let outside = Dir::new(&[("secret.md", "findme phrase\n")]);
    let d = Dir::new(&[("a.md", "nothing here\n")]);
    symlink(&d.0, d.0.join("loop")).unwrap();
    symlink(&outside.0, d.0.join("out")).unwrap();
    symlink(outside.0.join("secret.md"), d.0.join("secret.md")).unwrap();
    assert!(locate(&d.roots(), None, Some(&marked("findme phrase")), &[]).is_empty());
    for title in [outside.path("secret.md"), d.path("secret.md"), "secret.md - Editor".into()] {
        assert!(locate(&d.roots(), Some(&titled(&title)), Some(&marked("findme phrase")), &[]).is_empty(), "{title}");
    }
    let found = locate(&d.roots(), Some(&titled(&d.path("a.md"))), None, &[]);
    assert_eq!((found[0].kind.as_str(), found[0].path.clone()), ("document", d.path("a.md")));
}

#[test]
fn unnamed_elements_do_not_use_up_the_limit_and_utf16_is_read() {
    let d = Dir::new(&[("a.md", "Press Publish now.\n")]);
    let mut elements: Vec<Element> = (0..10).map(|_| element("group", "")).collect();
    elements.push(element("button", "Publish"));
    assert_eq!(locate(&d.roots(), None, None, &elements)[0].matched, "Publish");
    let utf16: Vec<u8> = "\u{feff}one\nPublish\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::write(d.0.join("a.md"), utf16).unwrap();
    assert_eq!(locate(&d.roots(), None, None, &elements)[0].line, Some(2));
}

#[test]
fn title_parsing() {
    let names = |t| files::title_names(t).names;
    assert_eq!(names("*My Thesis.md \u{2014} Typora"), ["My Thesis.md"]);
    assert!(names("report (2).docx - Word").contains(&"report (2).docx".to_string()));
    assert!(names("main.rs (~/work/app) - VIM").contains(&"main.rs".to_string()));
}

#[test]
fn odd_input_does_not_panic() {
    let junk = "\u{201c}<a b='\u{e9}\n<h1>\u{4e2d}\u{6587}\\section{\u{e9}\n``` mermaid\nflowchart\n A[\u{e9} --\u{e9}> [[( \"\n -- \n\\\u{e9} &#xffffff; &\u{e9}; [x](\u{e9} ~~\u{e9} __\n\u{4e2d}\u{6587}\n";
    let d = Dir::new(&[
        ("a.md", junk), ("a.html", junk), ("a.tex", junk), ("a.rst", junk), ("a.mmd", junk),
        ("a.drawio", junk), ("a.svg", junk), ("a.tsx", junk),
    ]);
    for needle in ["\u{4e2d}\u{6587}", "\u{e9}\u{e9}\u{e9}", "section", "flowchart", "mermaid"] {
        let t = TextContext { before: "\u{e9}".repeat(30), after: "\u{4e2d}".into(), ..marked(needle) };
        locate(&d.roots(), None, Some(&t), &[element("text", needle)]);
    }
    assert!(!locate(&d.roots(), None, Some(&marked("\u{4e2d}\u{6587}")), &[]).is_empty());
}

#[test]
fn documents_of_other_kinds_and_relative_title_paths() {
    let d = Dir::new(&[("src/a.rs", "fn main() {}\n"), ("lib/a.rs", "// x\n"), ("NOTES", "first\nsecond remark\n")]);
    let w = WindowInfo { document: Some(d.path("NOTES")), ..WindowInfo::default() };
    // Without an extension it is only read under a root.
    let found = locate(&d.roots(), Some(&w), Some(&marked("second remark")), &[]);
    assert_eq!((found.len(), found[1].line), (2, Some(2)), "{found:?}");
    // A binary document is referenced, not read.
    let w = WindowInfo { document: Some(d.path("report.docx")), ..WindowInfo::default() };
    fs::write(d.0.join("report.docx"), b"PK\0second remark").unwrap();
    let found = locate(&[], Some(&w), Some(&marked("second remark")), &[]);
    assert_eq!((found.len(), found[0].kind.as_str()), (1, "document"));
    let found = locate(&d.roots(), Some(&titled("src/a.rs - Editor")), None, &[]);
    assert_eq!((found.len(), found[0].path.clone()), (1, d.path("src/a.rs")));
}

/// `cargo test --release -p pointback-core context::tests::timing -- --ignored --nocapture`
/// With POINTBACK_TIMING_ROOT set, that folder is searched as well.
#[test]
#[ignore]
fn timing() {
    let para = "The quick brown fox Saves the lazy dog and reviews every chapter again. ".repeat(60);
    let files: Vec<(String, String)> = (0..2000)
        .map(|i| {
            let ext = ["md", "tsx", "html", "json"][i % 4];
            (format!("m{}/s{}/f{i}.{ext}", i % 20, i % 7), format!("# Title {i}\n\n{para}\n<p>Save {i}</p>\n{para}\n"))
        })
        .collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let d = Dir::new(&refs);
    let run = |label: &str, w: Option<&WindowInfo>, t: &str, e: &[Element]| {
        for round in 0..3 {
            let start = Instant::now();
            let found = locate(&d.roots(), w, Some(&marked(t)), e);
            let m = found.iter().map(|r| r.matches).max().unwrap_or(0);
            println!("{label} #{round}: {:?}, {} refs, max matches {m}", start.elapsed(), found.len());
        }
    };
    run("absent text", None, "no such sentence anywhere", &[element("button", "Nonexistent")]);
    run("common text in every file", None, "reviews every chapter again", &[element("button", "Save")]);
    run("title names the file", Some(&titled("f0.md - Editor")), "reviews every chapter again", &[]);
    let size: usize = files.iter().map(|f| f.1.len()).sum();
    println!("2000 files, {} KiB", size / 1024);
    if let Some(root) = std::env::var_os("POINTBACK_TIMING_ROOT") {
        let roots = [PathBuf::from(root)];
        let listed = files::walk(&roots, Instant::now() + Duration::from_secs(10));
        println!("real tree: {} files", listed.len());
        for (label, text, name) in [("absent", "no such sentence anywhere", "Nonexistent"), ("present", "Returns an error if the", "new")] {
            let start = Instant::now();
            let found = locate(&roots, None, Some(&marked(text)), &[element("button", name)]);
            println!("{label}: {:?}, {:?}", start.elapsed(), found.iter().map(|r| (r.line, r.matches)).collect::<Vec<_>>());
        }
    }
}

/// What draw.io writes when "compressed" is on.
fn compressed(xml: &str) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded: String = xml.bytes().map(|b| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    let packed = miniz_oxide::deflate::compress_to_vec(encoded.as_bytes(), 6);
    packed
        .chunks(3)
        .flat_map(|c| {
            let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
            (0..4).map(move |i| if i <= c.len() { char::from(DIGITS[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' })
        })
        .collect()
}

#[test]
fn compressed_drawio_pages_are_read() {
    let model = &DRAWIO[DRAWIO.find("<mxGraphModel").unwrap()..DRAWIO.find("</diagram>").unwrap()];
    let file = format!("<mxfile>\n<diagram name=\"Checkout\">{}</diagram>\n</mxfile>\n", compressed(model));
    assert!(!file.contains("address"));
    let d = Dir::new(&[("flow.drawio", &file)]);
    let found = locate(&d.roots(), None, None, &[element("shape", "Enter address"), element("shape", "Pay now")]);
    let got: Vec<_> = found.iter().map(|r| (r.kind.as_str(), r.node_id.as_deref().unwrap(), r.line.unwrap())).collect();
    // Everything on the line of its page.
    assert_eq!(got, [("diagram-edge", "n1->n2", 2), ("diagram-node", "n1", 2), ("diagram-node", "n2", 2)]);
    assert_eq!((found[0].matched.as_str(), titles(&found[0])), ("Enter address -> Pay now", vec!["Checkout"]));

    // A damaged page is said to be unread, and nothing is made up.
    let d = Dir::new(&[("broken.drawio", "<mxfile><diagram name=\"a\">7VpZc9s4DP41</diagram></mxfile>")]);
    let w = WindowInfo { document: Some(d.path("broken.drawio")), ..WindowInfo::default() };
    let found = locate(&[], Some(&w), None, &[element("shape", "Pay now")]);
    assert_eq!((found.len(), found[0].kind.as_str()), (1, "document"));
    assert_eq!(found[0].matched, "compressed diagram, not read");
}

#[test]
fn a_path_from_a_window_title_is_not_trusted() {
    let d = Dir::new(&[(".aws/credentials.json", "findme phrase\n"), ("credentials", "findme phrase\n")]);
    for name in [".aws/credentials.json", "credentials"] {
        let w = WindowInfo { document: Some(d.path(name)), ..WindowInfo::default() };
        assert!(locate(&[], Some(&w), Some(&marked("findme phrase")), &[]).is_empty(), "{name}");
    }
    // Under a root the person has vouched for the files, but hidden ones stay out.
    let w = WindowInfo { document: Some(d.path("credentials")), ..WindowInfo::default() };
    assert!(!locate(&d.roots(), Some(&w), Some(&marked("findme phrase")), &[]).is_empty());
}

#[test]
fn shares_are_only_asked_about_when_they_are_roots() {
    let shares = ["//host/share/a.txt", r"\\host\share\a.txt", r"\\?\UNC\host\share\a.txt", r"\\.\pipe\x"];
    for path in shares {
        assert!(files::remote(Path::new(path), &[]), "{path}");
        assert!(files::remote(Path::new(path), &[PathBuf::from("/home/me")]), "{path}");
        assert!(!files::plausible(Path::new(path)), "{path}");
    }
    let root = [PathBuf::from(r"\\Host\share\docs")];
    assert!(!files::remote(Path::new("//host/share/docs/a.txt"), &root));
    assert!(files::remote(Path::new("//host/share/docs-private/a.txt"), &root));
    assert!(files::remote(Path::new(r"\\host\share\docs\..\a.txt"), &root));
    assert!(!files::remote(Path::new("/home/me/a.txt"), &[]));
}
