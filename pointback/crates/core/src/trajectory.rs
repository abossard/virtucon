//! Facts about how a session developed: what was returned to, taken back,
//! corrected, and in which order.

use crate::model::{
    Element, EventKind, Mark, Millis, Pause, Revisit, Session, TextContext, TimedCue, Trajectory, WindowInfo,
    PRIVATE_APP,
};

const PAUSE_MS: Millis = 5_000;
/// Intersection over union above which two unnamed elements are one.
const SAME_BOUNDS: f64 = 0.6;

pub fn derive(session: &Session) -> Trajectory {
    let mut withdrawn: Vec<(Millis, u32)> =
        session.marks.iter().filter_map(|m| Some((m.withdrawn_at?, m.id))).collect();
    withdrawn.sort_unstable();

    let mut cues: Vec<TimedCue> = session
        .remarks
        .iter()
        .flat_map(|r| {
            r.cues.iter().map(|c| TimedCue { remark: r.id, at: r.at, kind: c.kind, phrase: c.phrase.clone() })
        })
        .collect();
    cues.sort_by_key(|c| (c.at, c.remark));

    Trajectory {
        revisits: revisits(&session.marks),
        withdrawn: withdrawn.into_iter().map(|(_, id)| id).collect(),
        cues,
        pauses: pauses(session),
        window_sequence: window_sequence(session),
    }
}

/// Something one mark touched.
#[derive(Clone, Copy)]
struct Touch<'a> {
    mark: &'a Mark,
    what: What<'a>,
}

#[derive(Clone, Copy)]
enum What<'a> {
    Element(&'a Element),
    Text(&'a TextContext),
}

/// Marked elements and texts that occur in two or more marks. Withdrawn marks
/// count: they happened.
fn revisits(marks: &[Mark]) -> Vec<Revisit> {
    let mut marks: Vec<&Mark> = marks.iter().collect();
    marks.sort_by_key(|m| (m.at, m.id));

    let touches = marks.iter().flat_map(|&mark| {
        let elements = mark
            .elements
            .iter()
            .enumerate()
            .filter(|(i, e)| counts(e, *i == 0))
            .map(|(_, e)| e)
            .chain([&mark.from, &mark.to].into_iter().flatten().filter(|e| counts(e, true)))
            .map(What::Element);
        let text = mark.text.as_ref().filter(|t| squash(&t.text).chars().count() >= 3).map(What::Text);
        elements.chain(text).map(move |what| Touch { mark, what })
    });
    let mut groups: Vec<Vec<Touch>> = Vec::new();
    for touch in touches {
        // Every member has to match, so that look-alikes do not chain together.
        match groups.iter().position(|g| g.iter().all(|t| same(t, &touch))) {
            Some(i) => groups[i].push(touch),
            None => groups.push(vec![touch]),
        }
    }

    let mut out: Vec<(Revisit, Option<String>)> = Vec::new();
    for group in groups {
        let (mut ids, mut at) = (Vec::new(), Vec::new());
        for t in &group {
            if !ids.contains(&t.mark.id) {
                ids.push(t.mark.id);
                at.push(t.mark.at);
            }
        }
        if ids.len() < 2 {
            continue;
        }
        let (element, text) = match group[0].what {
            What::Element(e) => (label(e), None),
            What::Text(t) => (format!("text '{}'", shorten(&squash(&t.text))), Some(squash(&t.text))),
        };
        out.push((Revisit { element, marks: ids, at }, text));
    }

    // A marked paragraph is both an element and a text: report it once.
    let elements: Vec<Revisit> = out.iter().filter(|(_, t)| t.is_none()).map(|(r, _)| r.clone()).collect();
    out.retain(|(r, text)| {
        text.as_ref().is_none_or(|t| !elements.iter().any(|e| e.marks == r.marks && e.element.contains(&shorten(t))))
    });
    let mut out: Vec<Revisit> = out.into_iter().map(|(r, _)| r).collect();
    out.sort_by_key(|r| r.at[0]);
    out
}

/// Whether an element says which thing was marked. Windows, pages and unnamed
/// wrappers contain nearly everything, so two marks in one are no return.
fn counts(e: &Element, primary: bool) -> bool {
    let anonymous = e.name.trim().is_empty() && identifier(e).is_none();
    match e.role.as_str() {
        "window" | "web" | "document" => false,
        "pane" | "group" | "other" | "canvas" => primary && !anonymous,
        "list" | "table" | "tree" | "toolbar" | "menu" => primary,
        _ => true,
    }
}

fn identifier(e: &Element) -> Option<&str> {
    e.identifier.as_deref().filter(|s| !s.is_empty())
}

fn same(a: &Touch, b: &Touch) -> bool {
    if !same_place(a.mark.window.as_ref(), b.mark.window.as_ref()) {
        return false;
    }
    match (a.what, b.what) {
        (What::Element(x), What::Element(y)) => same_element(x, y),
        (What::Text(x), What::Text(y)) => same_text(x, y),
        _ => false,
    }
}

/// Same title or same app, unless both name different documents or addresses.
fn same_place(a: Option<&WindowInfo>, b: Option<&WindowInfo>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            !differ(&a.document, &b.document)
                && !differ(&a.url, &b.url)
                && ((!a.title.is_empty() && a.title == b.title) || (!a.app.is_empty() && a.app == b.app))
        }
        (None, None) => true,
        _ => false,
    }
}

/// Both known and not equal.
fn differ<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

fn same_element(a: &Element, b: &Element) -> bool {
    if a.role != b.role {
        return false;
    }
    if let (Some(x), Some(y)) = (identifier(a), identifier(b)) {
        return x == y;
    }
    let (x, y) = (a.name.trim(), b.name.trim());
    if !x.is_empty() || !y.is_empty() {
        return x == y;
    }
    a.bounds.intersection(&b.bounds).is_some_and(|i| {
        i.area() / (a.bounds.area() + b.bounds.area() - i.area()) >= SAME_BOUNDS
    })
}

/// Same words, and nothing recorded says they are at another place.
fn same_text(a: &TextContext, b: &TextContext) -> bool {
    squash(&a.text) == squash(&b.text)
        && !differ(&a.document, &b.document)
        && !differ(&a.line, &b.line)
        && !differ(&a.char_offset, &b.char_offset)
        && (a.headings.is_empty() || b.headings.is_empty() || a.headings == b.headings)
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shorten(s: &str) -> String {
    match s.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

fn label(e: &Element) -> String {
    let name = squash(&e.name);
    if !name.is_empty() {
        format!("{} '{}'", e.role, shorten(&name))
    } else if let Some(id) = identifier(e) {
        format!("{} #{id}", e.role)
    } else {
        let b = e.bounds;
        format!("unnamed {} at {:.0},{:.0} size {:.0}x{:.0}", e.role, b.x, b.y, b.w, b.h)
    }
}

/// Stretches of `PAUSE_MS` or more in which the person did nothing. Screenshots
/// and window changes can happen by themselves and do not end a pause. Time in a
/// private app is left out: nothing is known about it.
fn pauses(session: &Session) -> Vec<Pause> {
    if session.timeline.is_empty() {
        return Vec::new(); // unknown, not "no activity"
    }
    let mut busy: Vec<(Millis, Millis)> = Vec::new();
    for event in &session.timeline {
        match &event.kind {
            EventKind::Screenshot { .. } | EventKind::Window { .. } => {}
            EventKind::Pointer { samples } => busy.extend(samples.iter().map(|s| (s.0, s.0))),
            EventKind::Typing { until, .. } | EventKind::Scroll { until, .. } => {
                busy.push((event.at, until.unwrap_or(event.at).max(event.at)));
            }
            _ => busy.push((event.at, event.at)),
        }
    }
    // Drawing and speaking take time; their events mark only one instant.
    busy.extend(session.marks.iter().map(|m| (m.at, m.ended.max(m.at))));
    busy.extend(session.remarks.iter().map(|r| (r.at, r.ended.max(r.at))));
    // A screenshot the person asked for is something they did.
    busy.extend(session.screenshots.iter().filter(|s| s.reason == "manual").map(|s| (s.at, s.at)));
    busy.extend(private_times(session));
    busy.sort_unstable();

    let mut pauses = Vec::new();
    let mut until = None::<Millis>;
    for (from, to) in busy {
        if let Some(until) = until {
            if from.saturating_sub(until) >= PAUSE_MS {
                pauses.push(Pause { at: until, duration: from - until });
            }
        }
        until = Some(until.map_or(to, |u| u.max(to)));
    }
    pauses
}

/// From when to when a private app was in front.
fn private_times(session: &Session) -> Vec<(Millis, Millis)> {
    let mut windows: Vec<(Millis, bool)> = session
        .timeline
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Window { app, .. } => Some((e.at, app == PRIVATE_APP)),
            _ => None,
        })
        .collect();
    windows.sort_by_key(|w| w.0);
    // The last one lasts until the session ends.
    let end = session.timeline.iter().map(|e| e.at).max().unwrap_or_default().max(session.duration);
    let until = windows.iter().skip(1).map(|w| w.0).chain([end]);
    windows.iter().zip(until).filter(|(w, _)| w.1).map(|(w, until)| (w.0, until)).collect()
}

fn window_sequence(session: &Session) -> Vec<String> {
    let mut titles: Vec<String> = session
        .timeline
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Window { app, title, .. } => Some(if title.is_empty() { app } else { title }.clone()),
            _ => None,
        })
        .filter(|t| !t.is_empty())
        .collect();
    titles.dedup();
    titles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::model::{Cue, CueKind, Heading, Remark, ShotRecord, TimelineEvent};

    fn window(app: &str, title: &str) -> WindowInfo {
        WindowInfo { app: app.into(), title: title.into(), ..Default::default() }
    }

    fn element(role: &str, name: &str) -> Element {
        Element { role: role.into(), name: name.into(), ..Default::default() }
    }

    fn mark(id: u32, elements: Vec<Element>) -> Mark {
        let at = u64::from(id) * 1000;
        Mark { id, at, ended: at + 100, window: Some(window("chrome", "Shop")), elements, ..Default::default() }
    }

    fn found(marks: Vec<Mark>) -> Vec<(String, Vec<u32>)> {
        let session = Session { marks, ..Default::default() };
        derive(&session).revisits.into_iter().map(|r| (r.element, r.marks)).collect()
    }

    fn event(at: Millis, kind: EventKind) -> TimelineEvent {
        TimelineEvent { at, kind }
    }

    fn typing(at: Millis) -> TimelineEvent {
        event(at, EventKind::Typing { keys: 1, until: None })
    }

    fn win(at: Millis, title: &str) -> TimelineEvent {
        event(at, EventKind::Window { app: "app".into(), title: title.into(), document: None, url: None })
    }

    #[test]
    fn empty_session() {
        assert_eq!(derive(&Session::default()), Trajectory::default());
    }

    #[test]
    fn same_role_and_name() {
        let save = || element("button", "Save");
        let session = Session {
            marks: vec![mark(1, vec![save()]), mark(2, vec![element("link", "Save")]), mark(3, vec![save()])],
            ..Default::default()
        };
        assert_eq!(
            derive(&session).revisits,
            [Revisit { element: "button 'Save'".into(), marks: vec![1, 3], at: vec![1000, 3000] }]
        );
    }

    #[test]
    fn identifier_wins_over_name() {
        let with_id = |name: &str, id: &str| Element { identifier: Some(id.into()), ..element("button", name) };
        assert_eq!(
            found(vec![mark(1, vec![with_id("Save", "s")]), mark(2, vec![with_id("Saved", "s")])]),
            [("button 'Save'".into(), vec![1, 2])]
        );
        assert!(found(vec![mark(1, vec![with_id("Delete", "a")]), mark(2, vec![with_id("Delete", "b")])]).is_empty());
        // One capture without the identifier still matches by name, but it must
        // not join two elements that have different identifiers.
        let three = vec![
            mark(1, vec![with_id("Delete", "a")]),
            mark(2, vec![element("button", "Delete")]),
            mark(3, vec![with_id("Delete", "b")]),
        ];
        assert_eq!(found(three), [("button 'Delete'".into(), vec![1, 2])]);
    }

    #[test]
    fn window_title_or_app_must_agree() {
        let save = || vec![element("button", "Save")];
        let with = |id, w: WindowInfo| Mark { window: Some(w), ..mark(id, save()) };
        let n = |a: WindowInfo, b: WindowInfo| found(vec![with(1, a), with(2, b)]).len();
        assert_eq!(n(window("chrome", "A"), window("chrome", "B")), 1);
        assert_eq!(n(window("chrome", "A"), window("edge", "A")), 1);
        assert_eq!(n(window("chrome", "A"), window("edge", "B")), 0);
        assert_eq!(n(window("", ""), window("", "")), 0);
        let url = |u: &str| WindowInfo { url: Some(u.into()), ..window("chrome", "A") };
        assert_eq!(n(url("https://a/1"), url("https://a/2")), 0);
        assert_eq!(n(url("https://a/1"), window("chrome", "A")), 1);
    }

    #[test]
    fn unnamed_elements_need_overlapping_bounds() {
        let image = |x: f64| Element { bounds: Rect::new(x, 0.0, 100.0, 100.0), ..element("image", "") };
        assert_eq!(
            found(vec![mark(1, vec![image(0.0)]), mark(2, vec![image(10.0)])]),
            [("unnamed image at 0,0 size 100x100".into(), vec![1, 2])]
        );
        assert!(found(vec![mark(1, vec![image(0.0)]), mark(2, vec![image(50.0)])]).is_empty());
        // Named and unnamed are not the same element.
        let named = Element { name: "Logo".into(), ..image(0.0) };
        assert!(found(vec![mark(1, vec![image(0.0)]), mark(2, vec![named])]).is_empty());
    }

    #[test]
    fn containers_are_not_returns() {
        let marks = |role: &str, name: &str| vec![mark(1, vec![element(role, name)]), mark(2, vec![element(role, name)])];
        for role in ["window", "web", "document"] {
            assert!(found(marks(role, "Shop")).is_empty(), "{role}");
        }
        assert!(found(marks("pane", "")).is_empty());
        assert_eq!(found(marks("group", "Cart")).len(), 1);
        // A named group behind the marked element is only context.
        let behind = |id, name: &str| mark(id, vec![element("button", name), element("group", "Cart")]);
        assert!(found(vec![behind(1, "A"), behind(2, "B")]).is_empty());
    }

    #[test]
    fn arrow_ends_count_and_one_mark_counts_once() {
        let node = || element("shape", "Start");
        let arrow = Mark { from: Some(node()), to: Some(element("shape", "End")), ..mark(1, vec![node()]) };
        assert_eq!(found(vec![arrow.clone()]), []);
        assert_eq!(found(vec![arrow, mark(2, vec![node()])]), [("shape 'Start'".into(), vec![1, 2])]);
    }

    #[test]
    fn same_marked_text() {
        let text = |id, t: &str, line: u32| Mark {
            text: Some(TextContext { text: t.into(), line: Some(line), ..Default::default() }),
            ..mark(id, vec![])
        };
        assert_eq!(
            found(vec![text(1, "the  quick\nfox", 3), text(2, "the quick fox", 3)]),
            [("text 'the quick fox'".into(), vec![1, 2])]
        );
        assert!(found(vec![text(1, "the fox", 3), text(2, "the fox", 9)]).is_empty());
        assert!(found(vec![text(1, "of", 3), text(2, "of", 3)]).is_empty());

        let under = |id, h: &str| Mark {
            text: Some(TextContext {
                text: "Summary".into(),
                headings: vec![Heading { level: 1, title: h.into() }],
                ..Default::default()
            }),
            ..mark(id, vec![])
        };
        assert!(found(vec![under(1, "Intro"), under(2, "Results")]).is_empty());
    }

    #[test]
    fn text_and_its_element_are_reported_once() {
        let m = |id| Mark {
            text: Some(TextContext { text: "Total due".into(), ..Default::default() }),
            ..mark(id, vec![element("text", "Total due")])
        };
        assert_eq!(found(vec![m(1), m(2)]), [("text 'Total due'".into(), vec![1, 2])]);
    }

    #[test]
    fn long_multibyte_labels_are_cut_on_a_character() {
        let long = "ü".repeat(100);
        let marks = vec![mark(1, vec![element("text", &long)]), mark(2, vec![element("text", &long)])];
        assert_eq!(found(marks)[0].0, format!("text '{}…'", "ü".repeat(60)));
    }

    #[test]
    fn withdrawn_marks_stay_and_still_count() {
        let save = || vec![element("button", "Save")];
        let session = Session {
            marks: vec![
                Mark { withdrawn_at: Some(9000), ..mark(1, save()) },
                Mark { withdrawn_at: Some(4000), ..mark(2, save()) },
                mark(3, vec![]),
            ],
            ..Default::default()
        };
        let t = derive(&session);
        assert_eq!(t.withdrawn, [2, 1]);
        assert_eq!(t.revisits[0].marks, [1, 2]);
    }

    #[test]
    fn cues_carry_their_remark_and_time() {
        let remark = |id, at, phrase: &str| Remark {
            id,
            at,
            cues: vec![Cue { kind: CueKind::Tentative, phrase: phrase.into() }],
            ..Default::default()
        };
        let session = Session { remarks: vec![remark(2, 700, "perhaps"), remark(1, 300, "maybe")], ..Default::default() };
        let got: Vec<_> = derive(&session).cues.into_iter().map(|c| (c.remark, c.at, c.phrase)).collect();
        assert_eq!(got, [(1, 300, "maybe".to_string()), (2, 700, "perhaps".to_string())]);
    }

    #[test]
    fn pauses_of_five_seconds() {
        let session = Session {
            timeline: vec![
                event(0, EventKind::SessionStart),
                typing(4999),
                typing(9999),
                // Automatic events do not interrupt the pause.
                win(12_000, "Other"),
                event(13_000, EventKind::Screenshot { id: 1 }),
                typing(20_000),
                event(22_000, EventKind::Pointer { samples: vec![(21_000, 0.0, 0.0), (22_000, 1.0, 1.0)] }),
                event(30_000, EventKind::SessionStop),
            ],
            ..Default::default()
        };
        assert_eq!(
            derive(&session).pauses,
            [
                Pause { at: 4999, duration: 5000 }, // 0 to 4999 is just too short
                Pause { at: 9999, duration: 10_001 },
                Pause { at: 22_000, duration: 8000 },
            ]
        );
    }

    #[test]
    fn speaking_and_drawing_are_not_pauses() {
        let session = Session {
            marks: vec![Mark { at: 1000, ended: 8000, ..Default::default() }],
            remarks: vec![Remark { at: 7000, ended: 18_000, ..Default::default() }],
            timeline: vec![typing(0), typing(19_000)],
            ..Default::default()
        };
        assert_eq!(derive(&session).pauses, []);
    }

    #[test]
    fn a_run_of_typing_or_scrolling_lasts_until_its_end() {
        let scroll = EventKind::Scroll { pos: Default::default(), dx: 0.0, dy: 1.0, until: Some(50_000) };
        let session = Session {
            timeline: vec![
                event(1000, EventKind::Typing { keys: 90, until: Some(21_000) }),
                event(30_000, scroll),
                typing(56_000),
            ],
            ..Default::default()
        };
        assert_eq!(
            derive(&session).pauses,
            [Pause { at: 21_000, duration: 9000 }, Pause { at: 50_000, duration: 6000 }]
        );
    }

    #[test]
    fn time_in_a_private_app_is_no_pause() {
        let private = |at| {
            let app = PRIVATE_APP.into();
            event(at, EventKind::Window { app, title: String::new(), document: None, url: None })
        };
        let mut session = Session {
            timeline: vec![typing(0), private(8000), win(40_000, "Back"), typing(46_000), private(47_000)],
            duration: 90_000,
            ..Default::default()
        };
        // Before and after it, the person did nothing that long; during it, who knows.
        assert_eq!(
            derive(&session).pauses,
            [Pause { at: 0, duration: 8000 }, Pause { at: 40_000, duration: 6000 }]
        );
        // Still there at the end.
        session.timeline.push(event(90_000, EventKind::SessionStop));
        assert_eq!(derive(&session).pauses.len(), 2);
    }

    #[test]
    fn a_screenshot_asked_for_ends_a_pause() {
        let shot = |reason: &str| ShotRecord { at: 8000, reason: reason.into(), ..Default::default() };
        let timeline = vec![typing(0), typing(12_000)];
        let mut session = Session { timeline, screenshots: vec![shot("window")], ..Default::default() };
        assert_eq!(derive(&session).pauses, [Pause { at: 0, duration: 12_000 }]);
        session.screenshots = vec![shot("manual")];
        assert_eq!(derive(&session).pauses, [Pause { at: 0, duration: 8000 }]);
    }

    #[test]
    fn no_timeline_no_pauses() {
        let session = Session { marks: vec![mark(1, vec![]), mark(60, vec![])], ..Default::default() };
        assert_eq!(derive(&session).pauses, []);
    }

    #[test]
    fn window_titles_without_immediate_repeats() {
        let session = Session {
            timeline: vec![win(0, "A"), win(1, "A"), typing(2), win(3, "B"), win(4, ""), win(5, "A")],
            ..Default::default()
        };
        assert_eq!(derive(&session).window_sequence, ["A", "B", "app", "A"]);
    }
}
