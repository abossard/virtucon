//! Making marks: what a gesture or selection touched, and what to say about it.

use super::record::{Drawing, Recording};
use super::route::{excluded, source_roots};
use super::Cx;
use crate::geom::{Point, Rect};
use crate::model::{
    Element, EventKind, Gesture, Mark, Millis, Reaction, Remark, SourceRef, TextContext, WindowInfo,
};
use crate::platform::Highlight;
use crate::{context, gesture, select};
use std::path::Path;

/// A mark this close to an utterance counts as made during it.
const DURING_MS: Millis = 2000;
/// Words this long after a mark still refer to it.
const AFTER_MS: Millis = 15_000;
/// Words this shortly before a mark announce it.
const BEFORE_MS: Millis = 3000;
/// A thumbs up or down refers to the newest mark if it is this recent.
const REACT_MS: Millis = 15_000;
const CROSS_MS: Millis = 900;
const MAX_ELEMENTS: usize = 40;
const MAX_HIGHLIGHTS: usize = 5;

/// What a gesture touched.
struct Touched {
    /// The gesture, settled by what it runs through.
    gesture: Gesture,
    /// The area the gesture is about.
    area: Rect,
    /// The window under it, which need not be the front one.
    window: Option<WindowInfo>,
    elements: Vec<Element>,
    from: Option<Element>,
    to: Option<Element>,
}

/// Protected fields keep their value to themselves.
pub(super) fn sanitise(mut e: Element) -> Element {
    if e.secure {
        e.value = None;
    }
    e
}

/// Screen units per logical pixel. The size limits of gestures are meant in
/// logical pixels; what is recorded stays in screen units.
pub(super) fn ui_scale(cx: &mut Cx, at: Point) -> f64 {
    let scale = cx.platform.ui_scale(at);
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

pub(super) fn scaled(p: Point, by: f64) -> Point {
    Point::new(p.x * by, p.y * by)
}

fn scaled_rect(r: Rect, by: f64) -> Rect {
    Rect::new(r.x * by, r.y * by, r.w * by, r.h * by)
}

fn scaled_strokes(strokes: &[Vec<Point>], by: f64) -> Vec<Vec<Point>> {
    strokes.iter().map(|s| s.iter().map(|&p| scaled(p, by)).collect()).collect()
}

fn centre(strokes: &[Vec<Point>]) -> Point {
    Rect::around(strokes.iter().flatten().copied()).center()
}

/// The shape of strokes given in screen units.
fn classify(cx: &mut Cx, strokes: &[Vec<Point>]) -> Gesture {
    let scale = ui_scale(cx, centre(strokes));
    gesture::classify(&scaled_strokes(strokes, 1.0 / scale))
}

/// Ask what the strokes touched. `None` when they are over a private app, which
/// nothing is asked about.
fn touched(cx: &mut Cx, gesture: Gesture, strokes: &[Vec<Point>]) -> Option<Touched> {
    let scale = ui_scale(cx, centre(strokes));
    let logical = scaled_strokes(strokes, 1.0 / scale);
    let area_of = |g| scaled_rect(select::query_area(g, &logical), scale);
    let area = area_of(gesture);
    let window = cx.platform.window_at(area.center());
    if window.as_ref().is_some_and(|w| excluded(cx.config, w)) {
        return None;
    }
    let found: Vec<Element> = cx.platform.elements_in(area).into_iter().map(sanitise).collect();
    let shrunk = |e: &Element| Element { bounds: scaled_rect(e.bounds, 1.0 / scale), ..e.clone() };
    let seen: Vec<Element> = found.iter().map(shrunk).collect();
    let gesture = select::refine(gesture, &logical, &seen);
    let mut s = select::select(gesture, &logical, &seen);
    s.elements.truncate(MAX_ELEMENTS);
    // Back to the coordinates as they were reported.
    let original = |e: Element| seen.iter().position(|x| *x == e).map_or(e, |i| found[i].clone());
    Some(Touched {
        gesture,
        area: area_of(gesture),
        window,
        elements: s.elements.into_iter().map(original).collect(),
        from: s.from.map(original),
        to: s.to.map(original),
    })
}

/// What releasing now would capture.
pub(super) fn preview(cx: &mut Cx, stroke: &[Point]) -> Vec<Highlight> {
    let strokes = [stroke.to_vec()];
    let gesture = classify(cx, &strokes);
    let Some(t) = touched(cx, gesture, &strokes) else { return Vec::new() };
    let bounds = Rect::around(stroke.iter().copied());
    highlights(bounds, &t.elements, t.from.as_ref(), t.to.as_ref(), None)
}

/// Boxes around the touched elements. Containers much larger than the mark
/// would only frame the whole screen.
fn highlights(
    bounds: Rect,
    elements: &[Element],
    from: Option<&Element>,
    to: Option<&Element>,
    number: Option<u32>,
) -> Vec<Highlight> {
    let worth = |e: &&Element| {
        let container = matches!(e.role.as_str(), "window" | "pane" | "group" | "document" | "web" | "other");
        !(container && e.bounds.area() > 4.0 * bounds.area().max(2500.0))
    };
    let mut shown: Vec<&Element> = Vec::new();
    for e in from.into_iter().chain(to).chain(elements.iter().filter(worth)) {
        if shown.len() < MAX_HIGHLIGHTS && !shown.iter().any(|s| s.bounds == e.bounds) {
            shown.push(e);
        }
    }
    let preview = number.is_none();
    let numbered = |label: String| match number {
        Some(n) => format!("{n}: {label}"),
        None => label,
    };
    let mut out: Vec<Highlight> = shown
        .iter()
        .enumerate()
        .map(|(i, e)| Highlight {
            rect: e.bounds,
            // One number is enough; more would cover what they label.
            label: match i {
                0 => numbered(short(&select::describe(e), 50)),
                _ => short(&select::describe(e), 50),
            },
            preview,
        })
        .collect();
    if out.is_empty() && !preview {
        out.push(Highlight { rect: bounds, label: numbered("marked area".into()), preview });
    }
    out
}

/// The mark that words said from `at` to `ended` refer to, and the timing rule.
/// Words after a mark follow it only if `may_follow` it. A mark that was taken
/// back before the words began is not what they are about.
pub(super) fn mark_for(
    marks: &[Mark],
    at: Millis,
    ended: Millis,
    may_follow: impl Fn(&Mark) -> bool,
) -> Option<(u32, &'static str)> {
    let standing = || marks.iter().filter(move |m| m.withdrawn_at.is_none_or(|w| w > at));
    let gap = |m: &Mark| m.at.saturating_sub(ended).max(at.saturating_sub(m.ended));
    let during = standing().filter(|m| gap(m) <= DURING_MS).min_by_key(|m| (gap(m), u32::MAX - m.id));
    if let Some(m) = during {
        return Some((m.id, "during"));
    }
    let after = standing()
        .filter(|m| m.ended <= at && at - m.ended <= AFTER_MS && may_follow(m))
        .max_by_key(|m| m.ended);
    after.map(|m| (m.id, "after"))
}

/// Link words that were waiting for this mark. Returns how many.
///
/// Words that announced or accompanied a mark which was then taken back move to
/// the mark drawn in its place. Words said after that mark stay with it.
fn link_earlier(remarks: &mut [Remark], marks: &[Mark], mark: &Mark) -> usize {
    let mut linked = 0;
    for r in remarks.iter_mut() {
        let rule = match r.mark {
            None if mark.at <= r.ended && mark.ended >= r.at => "during",
            None if mark.at >= r.ended && mark.at - r.ended <= BEFORE_MS => "before",
            Some(old) if r.linked_by.as_deref() != Some("after") => {
                let replaced = marks.iter().any(|m| {
                    m.id == old
                        && m.withdrawn_at.is_some_and(|w| r.at < w && (w..=w + AFTER_MS).contains(&mark.at))
                });
                if !replaced {
                    continue;
                }
                "before"
            }
            _ => continue,
        };
        r.mark = Some(mark.id);
        r.linked_by = Some(rule.into());
        linked += 1;
    }
    linked
}

fn is_line(g: Gesture) -> bool {
    matches!(g, Gesture::Line | Gesture::Underline | Gesture::StrikeThrough)
}

impl Recording {
    /// A finished mark-mode stroke.
    pub(super) fn drawn(&mut self, cx: &mut Cx, drawing: Drawing) {
        let strokes = vec![drawing.stroke];
        let ended = self.t(cx);
        // A second line across a fresh one makes a cross of the two.
        let previous = self.session.marks.last().filter(|m| {
            !m.passive
                && m.withdrawn_at.is_none()
                && is_line(m.gesture)
                && m.strokes.len() == 1
                && drawing.at <= m.ended + CROSS_MS
        });
        if let Some(previous) = previous {
            let both = vec![previous.strokes[0].clone(), strokes[0].clone()];
            if classify(cx, &both) == Gesture::Cross {
                let mut mark = previous.clone();
                mark.gesture = Gesture::Cross;
                mark.strokes = both;
                mark.ended = ended;
                self.gestured(cx, mark, true);
                return;
            }
        }
        let gesture = classify(cx, &strokes);
        let mark = Mark { at: drawing.at, ended, gesture, strokes, ..Mark::default() };
        self.gestured(cx, mark, false);
    }

    /// A loop drawn with the free pointer.
    pub(super) fn circled(&mut self, cx: &mut Cx, path: Vec<Point>, at: Millis) {
        let strokes = vec![path];
        let gesture = match classify(cx, &strokes) {
            Gesture::Rectangle => Gesture::Rectangle,
            _ => Gesture::Circle,
        };
        let mark = Mark { at, ended: self.t(cx), gesture, passive: true, strokes, ..Mark::default() };
        self.gestured(cx, mark, false);
    }

    /// Ask what the strokes of `mark` touched, then keep it. False over a
    /// private app.
    fn gestured(&mut self, cx: &mut Cx, mut mark: Mark, replaces_last: bool) -> bool {
        let Some(t) = touched(cx, mark.gesture, &mark.strokes) else {
            cx.feedback.say(cx.now, "Private app: not marked".into());
            return false;
        };
        mark.gesture = t.gesture;
        mark.window = t.window;
        mark.bounds = Rect::around(mark.strokes.iter().flatten().copied());
        let secure = t.elements.iter().any(|e| e.secure);
        mark.text = match mark.gesture {
            // An arrow is about its ends, not about the text it passes.
            Gesture::Arrow => None,
            _ if secure => None,
            _ => cx.platform.text_in(t.area).filter(|t| !t.text.trim().is_empty()),
        };
        (mark.elements, mark.from, mark.to) = (t.elements, t.from, t.to);
        self.keep(cx, mark, replaces_last);
        true
    }

    /// The person selected text in the application.
    pub(super) fn selected(&mut self, cx: &mut Cx, mut text: TextContext, from: Point, to: Point) {
        let middle = Rect::around([from, to]).center();
        // Something private may float over the selection.
        let covered = cx.platform.window_at(middle).is_some_and(|w| excluded(cx.config, &w));
        let element = if covered { None } else { cx.platform.element_at(middle).map(sanitise) };
        if element.as_ref().is_some_and(|e| e.secure) {
            return;
        }
        text.selected = true;
        let at = self.t(cx);
        // Selected text has no outline of its own; the pointer's path stands for it.
        let bounds = Rect::around([from, to]).expand(8.0);
        let mark = Mark {
            at,
            ended: at,
            gesture: Gesture::Selection,
            bounds,
            elements: element.into_iter().collect(),
            text: Some(text),
            // A selection is the focused application's.
            window: self.window.clone(),
            ..Mark::default()
        };
        self.keep(cx, mark, false);
    }

    /// Add sources and a picture, store the mark and show what was captured.
    fn keep(&mut self, cx: &mut Cx, mut mark: Mark, replaces_last: bool) {
        if !replaces_last {
            mark.id = self.session.marks.len() as u32 + 1;
        }
        let roots = source_roots(cx.config, mark.window.as_ref());
        let mut named: Vec<Element> = mark.from.iter().chain(&mark.to).cloned().collect();
        named.extend(mark.elements.iter().cloned());
        mark.sources = context::locate(&roots, mark.window.as_ref(), mark.text.as_ref(), &named);
        if !replaces_last {
            // A cross keeps the picture taken for its first line.
            mark.screenshot = self.shot(cx, mark.bounds.center(), "mark", mark.window.clone()).map(|s| s.0);
        }
        mark.crop = mark.screenshot.map(|_| format!("crops/mark-{:02}.png", mark.id));

        // An underline or arrow has little height: include what it points at.
        let near = |e: &&Element| e.bounds.area() <= 6.0 * mark.bounds.area().max(20_000.0);
        let area = mark
            .elements
            .first()
            .filter(near)
            .into_iter()
            .chain(&mark.from)
            .chain(&mark.to)
            .fold(mark.bounds, |a, e| a.union(&e.bounds));

        let (id, shot, crop) = (mark.id, mark.screenshot, mark.crop.clone());
        let linked = link_earlier(&mut self.session.remarks, &self.session.marks, &mark);
        let line = summary(&mark, linked);
        let boxes = highlights(mark.bounds, &mark.elements, mark.from.as_ref(), mark.to.as_ref(), Some(id));
        cx.feedback.flash(cx.now, id, mark.strokes.clone(), boxes);
        cx.feedback.say(cx.now, line);

        let cut = mark.clone();
        self.flush_input();
        match self.session.marks.last_mut() {
            Some(last) if replaces_last => *last = mark,
            _ => {
                let at = mark.at;
                self.session.marks.push(mark);
                self.push(at, EventKind::Mark { id });
            }
        }
        if let (Some(shot), Some(crop)) = (shot, crop) {
            self.annotate(shot, Some((cut, area, &crop)));
        }
        self.save(cx);
    }

    pub(super) fn undo(&mut self, cx: &mut Cx) {
        let t = self.t(cx);
        let Some(mark) = self.session.marks.iter_mut().rev().find(|m| m.withdrawn_at.is_none()) else {
            return cx.feedback.say(cx.now, "No mark to take back".into());
        };
        mark.withdrawn_at = Some(t);
        let (id, shot) = (mark.id, mark.screenshot);
        self.flush_input();
        self.push(t, EventKind::Withdraw { mark: id });
        if let Some(shot) = shot {
            self.annotate(shot, None);
        }
        cx.feedback.unflash(id);
        cx.feedback.say(cx.now, format!("Mark {id} taken back (it stays in the record)"));
        self.save(cx);
    }

    pub(super) fn react(&mut self, cx: &mut Cx, value: Reaction) {
        let t = self.t(cx);
        let recent = |m: &Mark| m.withdrawn_at.is_none() && t <= m.ended + REACT_MS;
        if !self.session.marks.iter().rev().find(|m| m.withdrawn_at.is_none()).is_some_and(recent) {
            // Nothing fresh to react to: the reaction is about what is under the pointer.
            if !self.look(cx) {
                return cx.feedback.say(cx.now, "Private app: not marked".into());
            }
            let strokes = vec![vec![self.anywhere()]];
            let mark = Mark { at: t, ended: t, gesture: Gesture::Point, strokes, ..Mark::default() };
            if !self.gestured(cx, mark, false) {
                return;
            }
        }
        let Some(mark) = self.session.marks.iter_mut().rev().find(|m| m.withdrawn_at.is_none()) else {
            return;
        };
        mark.reactions.push((t, value));
        let id = mark.id;
        self.flush_input();
        self.push(t, EventKind::Reaction { mark: id, value });
        let word = if value == Reaction::Up { "Thumbs up" } else { "Thumbs down" };
        cx.feedback.say(cx.now, format!("{word} for mark {id}"));
        self.save(cx);
    }
}

/// One HUD line that says what was added.
fn summary(mark: &Mark, linked: usize) -> String {
    let gesture = match mark.gesture {
        Gesture::Circle => "circle",
        Gesture::Rectangle => "rectangle",
        Gesture::Underline => "underline",
        Gesture::StrikeThrough => "strike-through",
        Gesture::Arrow => "arrow",
        Gesture::Cross => "cross",
        Gesture::Check => "check",
        Gesture::Scribble => "scribble",
        Gesture::Line => "line",
        Gesture::Freehand => "drawing",
        Gesture::Point => "point",
        Gesture::Selection => "selection",
    };
    let label = |e: &Element| short(&select::describe(e), 40);
    let what = match (&mark.from, &mark.to, &mark.text) {
        (Some(a), Some(b), _) => format!("{} to {}", label(a), label(b)),
        (_, _, Some(t)) => format!("\"{}\"", short(&t.text, 50)),
        _ => match mark.elements.iter().take(2).map(label).collect::<Vec<_>>() {
            found if found.is_empty() => "screen area (no element info)".into(),
            found => found.join(", "),
        },
    };
    let mut parts = vec![format!("{} {gesture}: {what}", mark.id)];

    // The edge between two nodes says more than either node.
    let has_line = |s: &&SourceRef| s.line.is_some();
    let edge = mark.sources.iter().filter(has_line).find(|s| s.kind == "diagram-edge");
    let source =
        edge.filter(|_| mark.gesture == Gesture::Arrow).or_else(|| mark.sources.iter().find(has_line));
    let headings = match &mark.text {
        Some(t) if !t.headings.is_empty() => &t.headings[..],
        _ => source.map_or(&[][..], |s| &s.headings[..]),
    };
    if !headings.is_empty() {
        parts.push(headings.iter().map(|h| h.title.as_str()).collect::<Vec<_>>().join(" > "));
    }
    if let Some((s, line)) = source.and_then(|s| Some((s, s.line?))) {
        let name =
            Path::new(&s.path).file_name().map_or_else(|| s.path.clone(), |n| n.to_string_lossy().into());
        let unsure = if s.matches > 1 { format!(" (1 of {} places)", s.matches) } else { String::new() };
        parts.push(format!("{name}:{line}{unsure}"));
    }
    if linked > 0 {
        parts.push("with what you just said".into());
    }
    parts.join(" | ")
}

/// At most `max` characters on one line.
pub(super) fn short(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}...", flat[..i].trim_end()),
        None => flat,
    }
}
