//! Which accessibility elements a gesture touched.

use crate::geom::{Point, Rect};
use crate::gesture;
use crate::model::{Element, Gesture};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Touched elements, most specific and most covered first.
    pub elements: Vec<Element>,
    /// Arrow tail and head.
    pub from: Option<Element>,
    pub to: Option<Element>,
}

/// How far above an underline the underlined thing may end.
const UNDERLINE_REACH: f64 = 32.0;
/// How far from an arrow end or a check mark an element may be.
const NEAR: f64 = 32.0;
const MAX_ELEMENTS: usize = 24;

/// The area to ask the platform about. An underline reaches upwards into the
/// text above it, an arrow covers both ends.
pub fn query_area(gesture: Gesture, strokes: &[Vec<Point>]) -> Rect {
    let points = finite(strokes);
    if points.is_empty() {
        return Rect::default();
    }
    let b = Rect::around(points);
    match gesture {
        Gesture::Underline => Rect::new(b.x - 4.0, b.y - UNDERLINE_REACH, b.w + 8.0, b.h + UNDERLINE_REACH + 4.0),
        Gesture::Arrow | Gesture::Check => b.expand(NEAR),
        Gesture::StrikeThrough | Gesture::Line | Gesture::Point => b.expand(8.0),
        _ => b.expand(4.0),
    }
}

/// Pick the touched elements among `candidates`.
pub fn select(gesture: Gesture, strokes: &[Vec<Point>], candidates: &[Element]) -> Selection {
    let points = finite(strokes);
    if points.is_empty() {
        return Selection::default();
    }
    let usable: Vec<&Element> = candidates
        .iter()
        .filter(|e| {
            let b = e.bounds;
            b.w > 0.0 && b.h > 0.0 && [b.x, b.y, b.w, b.h].iter().all(|v| v.is_finite())
        })
        .collect();
    let mut selection = Selection::default();
    let found = match gesture {
        Gesture::Arrow => {
            if let Some((tail, head)) = gesture::arrow_ends(strokes) {
                selection.from = at_point(tail, &usable).map(protect);
                selection.to = at_point(head, &usable).map(protect);
            }
            let mut ends: Vec<Element> = selection.from.iter().chain(&selection.to).cloned().collect();
            ends.dedup();
            selection.elements = ends;
            return selection;
        }
        Gesture::Point => point(Rect::around(points).center(), &usable),
        Gesture::Underline => underlined(&points, &usable),
        Gesture::StrikeThrough | Gesture::Line => crossed(strokes, &usable),
        Gesture::Check => beside(Rect::around(points), &usable),
        _ => enclosed(gesture, strokes, &points, &usable),
    };
    for element in found {
        let element = protect(element);
        if !selection.elements.contains(&element) {
            selection.elements.push(element);
        }
    }
    selection.elements.truncate(MAX_ELEMENTS);
    selection
}

/// Settle underline against strike-through by where the line runs relative to
/// the text, which `classify` cannot see. Call this with the elements around
/// the mark before `select`; other gestures are returned unchanged.
pub fn refine(gesture: Gesture, strokes: &[Vec<Point>], candidates: &[Element]) -> Gesture {
    let points = finite(strokes);
    if !matches!(gesture, Gesture::Underline | Gesture::StrikeThrough) || points.is_empty() {
        return gesture;
    }
    let line = Rect::around(points.iter().copied());
    // Each line of wording the mark runs along, with the height of the line in
    // it: 0 at its top, 1 at its bottom.
    let words: Vec<(f64, &Element)> = candidates
        .iter()
        .filter(|e| is_wording(&e.role) && e.bounds.h > 0.0 && e.bounds.h <= 48.0)
        .filter(|e| shares_width(&e.bounds, &line, 0.5))
        .map(|e| ((height_at(&points, &e.bounds) - e.bounds.y) / e.bounds.h, e))
        .filter(|(depth, _)| (0.0..=1.5).contains(depth))
        .collect();
    match gesture {
        // The smallest thing the line is inside of decides.
        Gesture::Underline => words
            .iter()
            .filter(|w| w.0 <= 1.0)
            .min_by(|a, b| a.1.bounds.area().total_cmp(&b.1.bounds.area()))
            .filter(|w| (0.25..=0.7).contains(&w.0))
            .map_or(gesture, |_| Gesture::StrikeThrough),
        // Gone over twice, but below the text: an emphatic underline.
        _ if words.iter().any(|w| w.0 >= 0.85) && words.iter().all(|w| w.0 > 0.75) => Gesture::Underline,
        _ => gesture,
    }
}

/// Short label such as `button "Save"`.
pub fn describe(element: &Element) -> String {
    let role = match element.role.as_str() {
        "" | "other" => "element",
        "textfield" => "text field",
        "menuitem" => "menu item",
        "listitem" => "list item",
        "treeitem" => "tree item",
        "combobox" => "combo box",
        other => other,
    };
    let value = element.value.as_deref().filter(|_| !element.secure);
    let label = [Some(element.name.as_str()), value, element.description.as_deref(), element.identifier.as_deref()]
        .into_iter()
        .flatten()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|s| !s.is_empty());
    let role = if element.secure { format!("secure {role}") } else { role.to_string() };
    match label {
        Some(mut label) => {
            if let Some((cut, _)) = label.char_indices().nth(60) {
                label.truncate(cut);
                label.push_str("...");
            }
            format!("{role} \"{label}\"")
        }
        None => role,
    }
}

/// Protected fields never carry their content, whatever the backend sent.
fn protect(element: &Element) -> Element {
    let mut element = element.clone();
    if element.secure {
        element.value = None;
    }
    element
}

/// Layout boxes that say little about what was meant.
fn is_container(e: &Element) -> bool {
    matches!(e.role.as_str(), "window" | "pane" | "group" | "document" | "web")
}

fn is_wording(role: &str) -> bool {
    matches!(role, "text" | "heading" | "link" | "listitem" | "cell" | "button" | "menuitem" | "tab" | "checkbox" | "radio")
}

/// Leave containers out as long as something more specific is there.
fn prefer_specific<T>(items: &mut Vec<T>, element: impl Fn(&T) -> &Element) {
    if items.iter().any(|i| !is_container(element(i))) {
        items.retain(|i| !is_container(element(i)));
    }
}

fn finite(strokes: &[Vec<Point>]) -> Vec<Point> {
    strokes.iter().flatten().copied().filter(|p| p.x.is_finite() && p.y.is_finite()).collect()
}

/// Distance from a point to a rectangle, 0 inside.
fn gap_to(p: Point, r: &Rect) -> f64 {
    let dx = (r.x - p.x).max(p.x - r.right()).max(0.0);
    let dy = (r.y - p.y).max(p.y - r.bottom()).max(0.0);
    dx.hypot(dy)
}

/// The one element an arrow end or a click means.
fn at_point<'a>(p: Point, candidates: &[&'a Element]) -> Option<&'a Element> {
    let smallest = |container: bool| {
        candidates
            .iter()
            .copied()
            .filter(|e| is_container(e) == container && e.role != "window" && e.bounds.contains(p))
            .min_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
    };
    smallest(false)
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .filter(|e| !is_container(e) && gap_to(p, &e.bounds) <= NEAR)
                .min_by(|a, b| gap_to(p, &a.bounds).total_cmp(&gap_to(p, &b.bounds)))
        })
        .or_else(|| smallest(true))
}

/// What is under a click, from the innermost outwards.
fn point<'a>(p: Point, candidates: &[&'a Element]) -> Vec<&'a Element> {
    let mut under: Vec<&Element> = candidates.iter().copied().filter(|e| e.bounds.contains(p)).collect();
    prefer_specific(&mut under, |e| e);
    under.sort_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()));
    under.truncate(3);
    if under.is_empty() {
        under.extend(at_point(p, candidates).filter(|e| gap_to(p, &e.bounds) <= 12.0));
    }
    under
}

/// Do they share at least `part` of the narrower one's width?
fn shares_width(a: &Rect, b: &Rect, part: f64) -> bool {
    let shared = a.right().min(b.right()) - a.x.max(b.x);
    shared > 0.0 && shared >= part * a.w.min(b.w)
}

/// Height of a roughly horizontal stroke where it passes `over`.
fn height_at(points: &[Point], over: &Rect) -> f64 {
    let mut ys: Vec<f64> = points.iter().filter(|p| p.x >= over.x && p.x <= over.right()).map(|p| p.y).collect();
    if ys.is_empty() {
        ys = points.iter().map(|p| p.y).collect();
    }
    ys.sort_by(f64::total_cmp);
    ys[ys.len() / 2]
}

/// The things that end just above the line.
fn underlined<'a>(points: &[Point], candidates: &[&'a Element]) -> Vec<&'a Element> {
    let line = Rect::around(points.iter().copied());
    let mut above: Vec<(f64, &Element)> = candidates
        .iter()
        .copied()
        .filter(|e| shares_width(&e.bounds, &line, 0.5))
        .filter_map(|e| {
            let y = height_at(points, &e.bounds);
            let gap = y - e.bounds.bottom();
            let is_above = e.bounds.center().y < y + 0.1 * e.bounds.h && gap <= UNDERLINE_REACH;
            is_above.then_some((gap.abs(), e))
        })
        .collect();
    prefer_specific(&mut above, |a| a.1);
    // Only the nearest row: the line of text further up was not meant.
    let nearest = above.iter().map(|a| a.0).fold(f64::INFINITY, f64::min);
    above.retain(|a| a.0 <= nearest + 12.0);
    if above.is_empty() {
        // Drawn inside something tall, such as a whole paragraph.
        let middle = Point::new(line.center().x, height_at(points, &line) - 6.0);
        return point(middle, candidates);
    }
    above.sort_by(|a, b| a.1.bounds.area().total_cmp(&b.1.bounds.area()));
    above.into_iter().map(|a| a.1).collect()
}

/// Points at most a few units apart along every stroke.
fn dense(strokes: &[Vec<Point>]) -> Vec<Point> {
    let mut out = Vec::new();
    for stroke in strokes {
        let stroke = finite(std::slice::from_ref(stroke));
        for s in stroke.windows(2) {
            let steps = (s[0].distance(s[1]) / 3.0).ceil().clamp(1.0, 4000.0) as usize;
            out.extend((0..steps).map(|i| {
                let f = i as f64 / steps as f64;
                Point::new(s[0].x + f * (s[1].x - s[0].x), s[0].y + f * (s[1].y - s[0].y))
            }));
        }
        out.extend(stroke.last());
    }
    out
}

/// The things the line runs through.
fn crossed<'a>(strokes: &[Vec<Point>], candidates: &[&'a Element]) -> Vec<&'a Element> {
    let path = dense(strokes);
    let whole = Rect::around(path.iter().copied());
    let mut hits: Vec<&Element> = candidates
        .iter()
        .copied()
        .filter(|e| {
            let inside = Rect::around(path.iter().copied().filter(|&p| e.bounds.contains(p)));
            // Enough of the element, or enough of the line, not a grazed corner.
            let possible = e.bounds.w.hypot(e.bounds.h).min(whole.w.hypot(whole.h));
            inside.w.hypot(inside.h) >= 0.35 * possible && possible > 0.0
        })
        .collect();
    prefer_specific(&mut hits, |e| e);
    hits.sort_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()));
    hits
}

/// A check mark is put on or next to the thing it approves.
fn beside<'a>(mark: Rect, candidates: &[&'a Element]) -> Vec<&'a Element> {
    let gap = |e: &Element| {
        let dx = (e.bounds.x - mark.right()).max(mark.x - e.bounds.right()).max(0.0);
        let dy = (e.bounds.y - mark.bottom()).max(mark.y - e.bounds.bottom()).max(0.0);
        dx.hypot(dy)
    };
    let mut near: Vec<&Element> = candidates.iter().copied().filter(|e| gap(e) <= NEAR).collect();
    prefer_specific(&mut near, |e| e);
    let closest = near.iter().map(|e| gap(e)).fold(f64::INFINITY, f64::min);
    near.retain(|e| gap(e) <= closest + 8.0);
    near.sort_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()));
    near.truncate(3);
    near
}

/// Non-zero winding, so a loop drawn twice still has an inside.
fn inside_loop(p: Point, outline: &[Point]) -> bool {
    let mut winding = 0;
    let mut a = outline[outline.len() - 1];
    for &b in outline {
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            winding += if b.y > a.y { 1 } else { -1 };
        }
        a = b;
    }
    winding != 0
}

/// Share of the element that the mark covers.
fn coverage(gesture: Gesture, strokes: &[Vec<Point>], points: &[Point], e: &Rect) -> f64 {
    let mark = Rect::around(points.iter().copied());
    let in_box = e.intersection(&mark).map_or(0.0, |i| i.area() / e.area());
    // Follow the outline of a single loop, so that the corners of its box do
    // not count. Separately drawn sides fall back to the box.
    let outline = matches!(gesture, Gesture::Circle | Gesture::Rectangle)
        && strokes.len() == 1
        && in_box > 0.0;
    if !outline {
        return in_box;
    }
    (0..25)
        .filter(|i| {
            let (u, v) = ((i % 5) as f64 + 0.5, (i / 5) as f64 + 0.5);
            let p = Point::new(e.x + e.w * u / 5.0, e.y + e.h * v / 5.0);
            inside_loop(p, points)
        })
        .count() as f64
        / 25.0
}

/// What a circle, box, cross or scribble is around or on.
fn enclosed<'a>(gesture: Gesture, strokes: &[Vec<Point>], points: &[Point], candidates: &[&'a Element]) -> Vec<&'a Element> {
    let mark = Rect::around(points.iter().copied());
    let mut fitting: Vec<(f64, &Element)> = candidates
        .iter()
        .map(|&e| (coverage(gesture, strokes, points, &e.bounds), e))
        .filter(|(c, _)| *c >= 0.5)
        .collect();
    if !fitting.is_empty() {
        prefer_specific(&mut fitting, |f| f.1);
        // Fully covered before partly covered, small before large.
        fitting.sort_by(|a, b| {
            (a.0 < 0.85).cmp(&(b.0 < 0.85)).then(a.1.bounds.area().total_cmp(&b.1.bounds.area()))
        });
        return fitting.into_iter().map(|f| f.1).collect();
    }
    // Nothing fits inside: the mark points at part of something larger.
    let centre = gesture::cross_center(strokes).filter(|_| gesture == Gesture::Cross).unwrap_or(mark.center());
    let mut around: Vec<&Element> = candidates.iter().copied().filter(|e| e.bounds.contains(centre)).collect();
    if around.is_empty() {
        around = candidates.iter().copied().filter(|e| e.bounds.intersection(&mark).is_some()).collect();
    }
    prefer_specific(&mut around, |e| e);
    if around.iter().any(|e| e.role != "window") {
        around.retain(|e| e.role != "window");
    }
    around.sort_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()));
    around.truncate(3);
    around
}

#[cfg(test)]
#[path = "select_tests.rs"]
mod tests;
