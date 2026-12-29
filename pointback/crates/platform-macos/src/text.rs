//! Small pure helpers: accessibility role names, file URLs, text offsets.

use pointback_core::geom::Rect;

/// Whether a mark over `area` means the text element at `element`. The centre
/// alone is not enough: a small stroke in the empty part of a large text view
/// would then count as marking the whole document.
pub fn covers_text(area: Rect, element: Rect) -> bool {
    area.contains(element.center())
        && area.intersection(&element).is_some_and(|i| i.area() >= 0.25 * element.area())
}

/// Map an AX role and subrole to the roles of `pointback_core::model::Element`.
pub fn role(role: &str, subrole: &str) -> &'static str {
    match (role, subrole) {
        (_, "AXTabButton") => "tab",
        (_, "AXOutlineRow") => "treeitem",
        ("AXGroup", "AXApplicationDialog" | "AXApplicationAlertDialog") => "window",
        ("AXButton" | "AXDisclosureTriangle" | "AXMenuButton", _) => "button",
        ("AXLink", _) => "link",
        ("AXStaticText", _) => "text",
        ("AXHeading", _) => "heading",
        ("AXImage", _) => "image",
        ("AXTextField" | "AXTextArea", _) => "textfield",
        ("AXCheckBox", _) => "checkbox",
        ("AXRadioButton", _) => "radio",
        ("AXMenuItem" | "AXMenuBarItem", _) => "menuitem",
        ("AXList", _) => "list",
        ("AXTable" | "AXGrid", _) => "table",
        ("AXRow", _) => "row",
        ("AXCell", _) => "cell",
        ("AXToolbar", _) => "toolbar",
        ("AXMenu" | "AXMenuBar", _) => "menu",
        ("AXSlider" | "AXIncrementor", _) => "slider",
        ("AXComboBox" | "AXPopUpButton", _) => "combobox",
        ("AXOutline", _) => "tree",
        ("AXWebArea", _) => "web",
        ("AXCanvas", _) => "canvas",
        ("AXLayoutItem", _) => "shape",
        ("AXGroup" | "AXRadioGroup" | "AXTabGroup" | "AXSplitGroup" | "AXLayoutArea", _) => "group",
        ("AXScrollArea", _) => "pane",
        ("AXWindow" | "AXSheet" | "AXDrawer", _) => "window",
        _ => "other",
    }
}

/// The path of a `file://` URL, percent-decoded.
pub fn file_url_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let path = path.split(['?', '#']).next()?;
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// At most `max` characters.
pub fn truncate(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Widen `[start, end)` of UTF-16 text to whole words.
pub fn whole_words(units: &[u16], start: usize, end: usize) -> (usize, usize) {
    let space = |u: &u16| matches!(*u, 9 | 10 | 13 | 32 | 0xa0);
    let (mut start, mut end) = (start.min(units.len()), end.min(units.len()));
    end = end.max(start);
    while start > 0 && start < units.len() && !space(&units[start - 1]) && !space(&units[start]) {
        start -= 1;
    }
    while end > 0 && end < units.len() && !space(&units[end - 1]) && !space(&units[end]) {
        end += 1;
    }
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_in_a_large_text_view_does_not_mark_all_of_it() {
        // Measured on a real Mac: TextEdit's text view and a stroke in its blank middle.
        let view = Rect::new(213.0, 103.0, 646.0, 390.0);
        let stroke = Rect::new(503.0, 271.0, 80.0, 40.0);
        assert!(stroke.contains(view.center()));
        assert!(!covers_text(stroke, view));
        let label = Rect::new(520.0, 280.0, 40.0, 16.0);
        assert!(covers_text(stroke, label));
    }

    #[test]
    fn roles() {
        assert_eq!(role("AXRadioButton", "AXTabButton"), "tab");
        assert_eq!(role("AXTextField", "AXSecureTextField"), "textfield");
        assert_eq!(role("AXSomethingNew", ""), "other");
    }

    #[test]
    fn file_urls() {
        assert_eq!(file_url_path("file:///a%20b/%C3%A9.md#x").as_deref(), Some("/a b/é.md"));
        assert_eq!(file_url_path("file://localhost/tmp/x").as_deref(), Some("/tmp/x"));
        assert_eq!(file_url_path("https://example.com/"), None);
    }

    #[test]
    fn words() {
        let t: Vec<u16> = "one twelve three".encode_utf16().collect();
        assert_eq!(whole_words(&t, 6, 8), (4, 10));
        assert_eq!(whole_words(&t, 0, 99), (0, 16));
        assert_eq!(whole_words(&t, 3, 3), (3, 3));
    }
}
