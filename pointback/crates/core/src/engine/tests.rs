//! End-to-end tests against `FakePlatform`.

use super::{session_id, Engine};
use crate::config::{Agent, AgentKind, Config, Route};
use crate::fake::{editor, element, loop_around, path, FakeWindow, Script};
use crate::geom::{Point, Rect};
use crate::model::{
    CueKind, EventKind, Gesture, Mark, Reaction, RemarkSource, Session, TextContext, WindowInfo,
};
use crate::platform::{Command, Input};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const NOW: u64 = 1_798_553_400_000;
const DOC: &str = "# Plan\n\n## Goals\n\nShip the small version first.\nMeasure how people use it.\n";

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pointback-engine-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plan.md"), DOC).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &Path) -> Config {
    let mut c = Config::default();
    c.output.dir = dir.join("sessions").display().to_string();
    c.sources.roots = vec![dir.display().to_string()];
    c
}

fn p(x: f64, y: f64) -> Point {
    Point::new(x, y)
}

fn plan(dir: &Path) -> FakeWindow {
    let mut w = editor(DOC, &dir.join("plan.md"));
    w.elements.push(element("button", "Save", Rect::new(900.0, 600.0, 120.0, 40.0)));
    w.elements.push(element("button", "Close", Rect::new(700.0, 600.0, 120.0, 40.0)));
    w
}

const SAVE: Rect = Rect { x: 900.0, y: 600.0, w: 120.0, h: 40.0 };

/// A running session in an editor window.
fn start_with(dir: &Path, change: impl FnOnce(&mut Config)) -> Script {
    let mut c = config(dir);
    change(&mut c);
    let mut s = Script::new(c, NOW);
    s.platform.window = Some(plan(dir));
    s.command(Command::ToggleSession);
    s.wait(1000);
    s
}

fn start(dir: &Path) -> Script {
    start_with(dir, |_| {})
}

fn stop(s: &mut Script) -> Session {
    s.command(Command::StopWithoutSending);
    // With voice on, the last words are awaited first.
    s.wait(2000);
    let bundle = s.engine.last_bundle().expect("bundle written").to_path_buf();
    crate::bundle::load(&bundle).unwrap()
}

fn current(s: &Script) -> &Session {
    s.engine.session().expect("a session")
}

fn marks(s: &Script) -> &[Mark] {
    &current(s).marks
}

fn count_events(session: &Session, wanted: impl Fn(&EventKind) -> bool) -> usize {
    session.timeline.iter().filter(|e| wanted(&e.kind)).count()
}

fn said(s: &Script, part: &str) -> bool {
    s.platform.scenes.iter().any(|scene| scene.hud.iter().any(|l| l.contains(part)))
}

fn circle_save(s: &mut Script) {
    s.drag(&loop_around(SAVE), true);
}

fn all_text(dir: &Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out += &all_text(&path);
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            out += &text;
        }
    }
    out
}

#[test]
fn session_ids_are_utc_dates() {
    assert_eq!(session_id(0), "1970-01-01_00-00-00Z");
    assert_eq!(session_id(951_827_696_789), "2000-02-29_12-34-56Z");
    assert_eq!(session_id(1_798_761_599_000), "2026-12-31_23-59-59Z");
    assert_eq!(session_id(1_798_761_600_000), "2027-01-01_00-00-00Z");
}

#[test]
fn starting_records_window_picture_and_listening() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    let session = current(&s);
    assert_eq!(session.id, session_id(NOW));
    assert_eq!(session.platform, "fake");
    assert_eq!(session.screenshots[0].reason, "start");
    assert!(
        matches!(&session.timeline[1].kind, EventKind::Window { title, .. } if title.contains("thesis.md"))
    );
    assert!(session.timeline.iter().all(|e| e.at <= 1000), "times are relative to the start");
    assert!(s.platform.listening && s.platform.scene().recording);
    assert!(t.0.join("sessions").join(session_id(NOW)).is_dir());

    s.command(Command::StopWithoutSending);
    s.wait(2000);
    // The same second again: the folder gets a suffix.
    s.now = NOW;
    s.command(Command::ToggleSession);
    assert_eq!(current(&s).id, format!("{}-2", session_id(NOW)));
}

#[test]
fn failing_voice_is_reported_and_the_session_runs() {
    let t = Temp::new();
    let mut c = config(&t.0);
    c.voice.enabled = true;
    let mut s = Script::new(c, NOW);
    s.platform.listen_error = Some("no microphone".into());
    s.command(Command::ToggleSession);
    assert!(s.engine.is_recording());
    assert!(said(&s, "no microphone"));
}

#[test]
fn pointer_path_is_spaced_and_batched() {
    let t = Temp::new();
    let mut s = start(&t.0);
    // 400 moves of 2 units, 20 ms apart: every fourth is far enough.
    let moves: Vec<Point> = (0..400).map(|i| p(200.0 + 2.0 * i as f64, 700.0)).collect();
    s.glide(&moves);
    let session = stop(&mut s);
    let batches: Vec<usize> = session
        .timeline
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Pointer { samples } => Some(samples.len()),
            _ => None,
        })
        .collect();
    let total: usize = batches.iter().sum();
    assert!((90..=110).contains(&total), "{total} samples");
    assert!(batches.len() > 1 && batches.iter().all(|&n| n <= 32), "{batches:?}");
    assert!(session.marks.is_empty(), "a straight move is no circle");
}

#[test]
fn circling_without_a_button_marks() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.glide(&loop_around(SAVE));
    let mark = &marks(&s)[0];
    assert!(mark.passive);
    assert_eq!(mark.gesture, Gesture::Circle);
    assert_eq!(mark.elements[0].name, "Save");
    // The same movement right away is cooled down.
    s.glide(&loop_around(SAVE));
    assert_eq!(marks(&s).len(), 1);

    // Just after a click the pointer is not read as a gesture.
    s.wait(3000);
    s.click(p(300.0, 700.0));
    s.glide(&loop_around(SAVE)[..28]);
    assert_eq!(marks(&s).len(), 1);
}

#[test]
fn circle_without_button_can_be_switched_off() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.capture.circle_without_button = false);
    s.glide(&loop_around(SAVE));
    assert!(marks(&s).is_empty());
}

#[test]
fn mark_drag_shows_stroke_preview_and_what_was_captured() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let line = s.platform.window.as_ref().unwrap().texts[2].rect;
    let stroke = loop_around(line);
    s.send(Input::ButtonDown { pos: stroke[0], button: 0, mark: true });
    s.glide(&stroke);
    let live = s.platform.scene();
    assert!(live.strokes.iter().any(|st| st.len() > 30), "stroke shown live");
    assert!(live.highlights.iter().any(|h| h.preview), "preview while drawing");
    s.send(Input::ButtonUp { pos: stroke[stroke.len() - 1], button: 0, mark: true });

    let shown = s.platform.scene();
    assert!(shown.highlights.iter().any(|h| !h.preview && h.label.starts_with("1: ")));
    let hud = shown.hud.join("\n");
    assert!(hud.contains("1 circle: \"Ship the small version first.\""), "{hud}");
    assert!(hud.contains("Plan > Goals") && hud.contains("plan.md:5"), "{hud}");

    let mark = &marks(&s)[0];
    assert!(!mark.passive);
    assert_eq!(mark.text.as_ref().unwrap().line, Some(5));
    assert_eq!(mark.window.as_ref().unwrap().app, "Code");
    assert!(mark.sources.iter().any(|r| r.line == Some(5)));

    s.wait(8000);
    assert!(s.platform.scene().highlights.is_empty() && s.platform.scene().hud.is_empty());

    let session = stop(&mut s);
    let dir = s.engine.last_bundle().unwrap();
    let mark = &session.marks[0];
    assert!(dir.join(mark.crop.as_ref().unwrap()).is_file());
    let shot = &session.screenshots[mark.screenshot.unwrap() as usize - 1];
    assert!(dir.join(&shot.file).is_file() && dir.join(shot.annotated.as_ref().unwrap()).is_file());
    assert!(dir.join("feedback.md").is_file());
}

#[test]
fn a_mark_is_on_disk_before_the_session_ends() {
    let t = Temp::new();
    let mut s = start(&t.0);
    circle_save(&mut s);
    let dir = t.0.join("sessions").join(session_id(NOW));
    let saved = (0..2000).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        crate::bundle::load(&dir).is_ok_and(|b| b.marks.len() == 1)
    });
    assert!(saved);
}

#[test]
fn a_second_crossing_line_makes_one_cross() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.drag(&path(&[p(300.0, 400.0), p(420.0, 480.0)]), true);
    s.now += 200;
    s.drag(&path(&[p(420.0, 400.0), p(300.0, 480.0)]), true);
    assert_eq!(marks(&s).len(), 1);
    assert_eq!(marks(&s)[0].gesture, Gesture::Cross);
    assert_eq!(marks(&s)[0].strokes.len(), 2);

    // Much later the same two lines stay two marks.
    s.wait(3000);
    s.drag(&path(&[p(500.0, 400.0), p(620.0, 480.0)]), true);
    s.wait(2000);
    s.drag(&path(&[p(620.0, 400.0), p(500.0, 480.0)]), true);
    assert_eq!(marks(&s).len(), 3);
}

#[test]
fn a_mark_click_is_a_point() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.send(Input::ButtonDown { pos: SAVE.center(), button: 0, mark: true });
    s.send(Input::ButtonUp { pos: SAVE.center(), button: 0, mark: true });
    assert_eq!(marks(&s)[0].gesture, Gesture::Point);
    assert_eq!(marks(&s)[0].elements[0].name, "Save");
}

#[test]
fn clicks_and_drags_are_events_and_equal_pictures_are_stored_once() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.click(SAVE.center());
    s.wait(1000);
    s.click(SAVE.center());
    s.wait(1000);
    s.drag(&path(&[p(300.0, 700.0), p(500.0, 700.0)]), false);
    assert_eq!(s.platform.captures, 4, "start and each button down");
    let session = stop(&mut s);
    assert_eq!(session.screenshots.len(), 1, "nothing changed on screen");
    let clicked = session.timeline.iter().find_map(|e| match &e.kind {
        EventKind::Click { element, .. } => element.as_ref().map(|e| e.name.clone()),
        _ => None,
    });
    assert_eq!(clicked.as_deref(), Some("Save"));
    assert_eq!(count_events(&session, |k| matches!(k, EventKind::Click { .. })), 2);
    assert_eq!(count_events(&session, |k| matches!(k, EventKind::Drag { .. })), 1);
    assert!(session.marks.is_empty());
}

fn selection(text: &str) -> Option<TextContext> {
    Some(TextContext { text: text.into(), ..TextContext::default() })
}

#[test]
fn selecting_text_after_a_drag_or_double_click_marks_it_once() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let drag = path(&[p(170.0, 220.0), p(400.0, 220.0)]);
    s.drag(&drag, false);
    s.platform.selection = selection("small version");
    s.wait(500);
    assert_eq!(marks(&s).len(), 1);
    assert_eq!(marks(&s)[0].gesture, Gesture::Selection);
    assert!(marks(&s)[0].text.as_ref().unwrap().selected);

    // A drag that leaves the selection alone adds nothing.
    s.drag(&drag, false);
    s.wait(500);
    assert_eq!(marks(&s).len(), 1);

    s.click(p(300.0, 250.0));
    s.now += 100;
    s.platform.selection = selection("Measure");
    s.click(p(300.0, 250.0));
    s.wait(500);
    assert_eq!(marks(&s).len(), 2);
    assert_eq!(marks(&s)[1].text.as_ref().unwrap().text, "Measure");

    // Clicked away, then the same text again: that is a new selection.
    s.wait(1000);
    s.platform.selection = None;
    s.click(p(300.0, 700.0));
    s.wait(1000);
    s.platform.selection = selection("Measure");
    s.drag(&drag, false);
    s.wait(500);
    assert_eq!(marks(&s).len(), 3);
}

#[test]
fn scrolling_and_typing_are_summed_up() {
    let t = Temp::new();
    let mut s = start(&t.0);
    for _ in 0..5 {
        s.send(Input::Scroll { pos: p(300.0, 300.0), dx: 0.0, dy: -10.0 });
        s.now += 50;
    }
    s.wait(1000);
    for _ in 0..7 {
        s.send(Input::Typed);
        s.now += 100;
    }
    s.wait(2000);
    s.send(Input::Shortcut { combo: "ctrl+s".into() });
    let session = stop(&mut s);
    let kinds: Vec<&EventKind> = session.timeline.iter().map(|e| &e.kind).collect();
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Scroll { dy, .. } if *dy == -50.0)));
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Typing { keys: 7, .. })));
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Shortcut { combo } if combo == "ctrl+s")));
}

#[test]
fn steady_typing_is_not_a_pause() {
    let t = Temp::new();
    let mut s = start(&t.0);
    for _ in 0..40 {
        s.send(Input::Typed);
        s.wait(500);
    }
    for _ in 0..40 {
        s.send(Input::Scroll { pos: p(300.0, 300.0), dx: 0.0, dy: 1.0 });
        s.wait(300);
    }
    let session = stop(&mut s);
    assert!(session.trajectory.pauses.is_empty(), "{:?}", session.trajectory.pauses);
}

#[test]
fn a_spinning_title_does_not_have_the_screen_read_all_the_time() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        c.voice.enabled = true;
        c.capture.screenshot_on_window_change = false;
    });
    s.wait(2000);
    let captures = s.platform.captures;
    for i in 0..600 {
        let window = s.platform.window.as_mut().unwrap();
        window.info.title = format!("{} building", ['|', '/', '-'][i % 3]);
        s.wait(100);
    }
    // A minute of it: a look now and then, not one a second.
    let read = s.platform.captures - captures;
    assert!(read <= 2, "{read}");
}

#[test]
fn window_changes_are_recorded_with_a_picture() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let window = s.platform.window.as_mut().unwrap();
    window.info.title = "other.md - Visual Studio Code".into();
    s.wait(600);
    let session = current(&s);
    assert_eq!(count_events(session, |k| matches!(k, EventKind::Window { .. })), 2);
    assert_eq!(session.screenshots.last().unwrap().reason, "window");

    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.capture.screenshot_on_window_change = false);
    s.platform.window.as_mut().unwrap().info.title = "other".into();
    s.wait(600);
    assert_eq!(count_events(current(&s), |k| matches!(k, EventKind::Window { .. })), 2);
    assert_eq!(current(&s).screenshots.len(), 1);
}

#[test]
fn nothing_leaks_from_an_excluded_app() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let mut vault = plan(&t.0);
    vault.info = WindowInfo {
        id: 9,
        app: "1Password 8".into(),
        title: "SECRET-TITLE".into(),
        url: Some("https://SECRET-URL".into()),
        ..vault.info
    };
    vault.elements.push(element("text", "SECRET-ELEMENT", SAVE));
    s.platform.window = Some(vault);
    s.wait(300);
    let (captures, queries) = (s.platform.captures, s.platform.queries);
    s.platform.selection = selection("SECRET-SELECTION");

    s.glide(&loop_around(SAVE));
    circle_save(&mut s);
    s.click(SAVE.center());
    s.drag(&path(&[p(300.0, 300.0), p(500.0, 300.0)]), false);
    s.send(Input::Scroll { pos: p(300.0, 300.0), dx: 0.0, dy: 5.0 });
    s.send(Input::Typed);
    s.send(Input::Shortcut { combo: "ctrl+c".into() });
    s.command(Command::Snapshot);
    s.command(Command::ThumbsUp);
    s.wait(3000);
    assert_eq!((s.platform.captures, s.platform.queries), (captures, queries));
    assert!(marks(&s).is_empty());
    assert!(s.platform.scene().hud.iter().any(|l| l.contains("nothing is captured")));

    s.command(Command::StopWithoutSending);
    let written = all_text(&t.0.join("sessions"));
    assert!(!written.contains("SECRET") && !written.contains("1Password"), "{written}");
    let session = crate::bundle::load(s.engine.last_bundle().unwrap()).unwrap();
    let inside = |k: &EventKind| {
        matches!(
            k,
            EventKind::Click { .. }
                | EventKind::Drag { .. }
                | EventKind::Scroll { .. }
                | EventKind::Typing { .. }
                | EventKind::Shortcut { .. }
                | EventKind::Pointer { .. }
        )
    };
    assert_eq!(count_events(&session, inside), 0);
}

#[test]
fn a_click_that_opens_an_excluded_app_is_dropped() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.send(Input::ButtonDown { pos: SAVE.center(), button: 0, mark: false });
    s.platform.window.as_mut().unwrap().info.app = "KeePassXC".into();
    s.send(Input::ButtonUp { pos: SAVE.center(), button: 0, mark: false });
    assert_eq!(count_events(current(&s), |k| matches!(k, EventKind::Click { .. })), 0);
}

#[test]
fn protected_fields_keep_their_value() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let mut secret = element("textfield", "Password", SAVE.expand(2.0));
    secret.secure = true;
    secret.value = Some("SECRET".into());
    s.platform.window.as_mut().unwrap().elements = vec![secret];
    circle_save(&mut s);
    s.click(SAVE.center());
    stop(&mut s);
    assert!(!all_text(&t.0.join("sessions")).contains("SECRET"));
}

#[test]
fn remarks_are_trimmed_weighed_and_linked_by_time() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.say("   ", 100, RemarkSource::Voice);
    assert!(current(&s).remarks.is_empty());

    // Said first, circled a moment later.
    s.say(" this needs work ", 1000, RemarkSource::Voice);
    s.wait(2500);
    circle_save(&mut s);
    // Said while the mark is fresh.
    s.wait(500);
    s.say("Actually, I love it, this is extremely important.", 1500, RemarkSource::Voice);
    // Said a while after it.
    s.wait(6000);
    s.say("maybe blue?", 1000, RemarkSource::Typed);
    // Too late to belong to anything.
    s.wait(30_000);
    s.say("and another thing", 1000, RemarkSource::Typed);

    let r = &current(&s).remarks;
    assert_eq!(r[0].text, "this needs work");
    assert_eq!((r[0].mark, r[0].linked_by.as_deref()), (Some(1), Some("before")));
    assert_eq!((r[1].mark, r[1].linked_by.as_deref()), (Some(1), Some("during")));
    assert_eq!(r[1].sentiment.label, "positive");
    assert!(r[1].cues.iter().any(|c| c.kind == CueKind::SelfCorrection));
    assert!(r[1].cues.iter().any(|c| c.kind == CueKind::Emphasis));
    assert_eq!((r[2].mark, r[2].linked_by.as_deref()), (Some(1), Some("after")));
    assert_eq!(r[2].ended - r[2].at, 1000, "a typed note starts when the box opened");
    assert_eq!(r[3].mark, None);
}

#[test]
fn a_mark_drawn_while_speaking_is_during() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let started_unix_ms = s.now;
    s.wait(3000);
    circle_save(&mut s);
    s.wait(3000);
    s.send(Input::Remark { text: "this one here".into(), source: RemarkSource::Voice, started_unix_ms });
    assert_eq!(current(&s).remarks[0].linked_by.as_deref(), Some("during"));
}

#[test]
fn undo_keeps_the_mark_and_says_so() {
    let t = Temp::new();
    let mut s = start(&t.0);
    circle_save(&mut s);
    s.wait(2000);
    s.drag(&loop_around(Rect::new(700.0, 600.0, 120.0, 40.0)), true);
    s.command(Command::Undo);
    assert!(said(&s, "Mark 2 taken back"));
    assert!(marks(&s)[1].withdrawn_at.is_some() && marks(&s)[0].withdrawn_at.is_none());
    s.now += 100;
    s.command(Command::Undo);
    s.command(Command::Undo);
    assert!(said(&s, "No mark to take back"));
    let session = stop(&mut s);
    assert_eq!(session.marks.len(), 2);
    assert_eq!(session.trajectory.withdrawn, vec![2, 1]);
    assert_eq!(count_events(&session, |k| matches!(k, EventKind::Withdraw { .. })), 2);
}

#[test]
fn thumbs_react_to_a_recent_mark_or_make_a_point() {
    let t = Temp::new();
    let mut s = start(&t.0);
    circle_save(&mut s);
    s.wait(1000);
    s.command(Command::ThumbsUp);
    assert_eq!(marks(&s)[0].reactions[0].1, Reaction::Up);
    s.wait(20_000);
    s.glide(&[p(760.0, 620.0)]);
    s.command(Command::ThumbsDown);
    let m = &marks(&s)[1];
    assert_eq!((m.gesture, m.elements[0].name.as_str()), (Gesture::Point, "Close"));
    assert_eq!(m.reactions[0].1, Reaction::Down);
}

#[test]
fn snapshot_and_note() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.platform.window.as_mut().unwrap().elements.push(element(
        "button",
        "New",
        Rect::new(200.0, 600.0, 90.0, 40.0),
    ));
    s.command(Command::Snapshot);
    s.command(Command::Note);
    assert_eq!(current(&s).screenshots[1].reason, "manual");
    assert_eq!(s.platform.notes_opened, 1);
}

#[test]
fn a_failing_capture_is_said_once_and_marks_still_count() {
    let t = Temp::new();
    let mut s = Script::new(config(&t.0), NOW);
    s.platform.window = Some(plan(&t.0));
    s.platform.capture_error = Some("permission denied".into());
    s.command(Command::ToggleSession);
    circle_save(&mut s);
    s.click(SAVE.center());
    let lines = s.platform.scene().hud;
    assert_eq!(lines.iter().filter(|l| l.contains("permission denied")).count(), 1, "{lines:?}");
    assert_eq!(marks(&s)[0].screenshot, None);
    assert_eq!(marks(&s)[0].crop, None);
    stop(&mut s);
}

#[test]
fn stopping_waits_for_the_last_words() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    circle_save(&mut s);
    let started_unix_ms = s.now;
    s.command(Command::ToggleSession);
    assert!(!s.engine.is_recording() && !s.platform.listening && !s.platform.scene().recording);
    assert!(s.engine.last_bundle().is_none());
    s.wait(800);
    s.send(Input::Remark { text: "one last thing".into(), source: RemarkSource::Voice, started_unix_ms });
    s.wait(1000);
    let session = crate::bundle::load(s.engine.last_bundle().unwrap()).unwrap();
    assert_eq!(session.remarks[0].text, "one last thing");
    assert!(session.remarks[0].ended <= session.duration);
    assert!(s.engine.session().is_none());
    assert!(!s.platform.scene().hud.is_empty(), "the HUD stays for a while");
    s.wait(8000);
    assert!(s.platform.scene().hud.is_empty() && !s.platform.scene().recording);
}

#[test]
fn a_new_session_can_start_while_the_old_one_waits() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    let spoken = s.now;
    s.command(Command::StopWithoutSending);
    s.now += 300;
    s.command(Command::ToggleSession);
    assert!(s.engine.is_recording());
    // Words from before the new session go to the old one.
    s.send(Input::Remark { text: "old".into(), source: RemarkSource::Voice, started_unix_ms: spoken });
    s.wait(2000);
    let old = crate::bundle::load(s.engine.last_bundle().unwrap()).unwrap();
    assert_eq!(old.remarks[0].text, "old");
    assert!(current(&s).remarks.is_empty());
}

#[test]
fn stopping_hands_off_unless_told_not_to() {
    let t = Temp::new();
    let mut s = start(&t.0);
    circle_save(&mut s);
    s.command(Command::ToggleSession);
    assert!(s.platform.clipboard.is_some());
    assert!(said(&s, "clipboard"));

    let mut s = start(&t.0);
    circle_save(&mut s);
    s.command(Command::StopWithoutSending);
    assert!(s.platform.clipboard.is_none() && s.platform.launches.is_empty());

    let mut s = start(&t.0);
    s.command(Command::ToggleSession);
    assert!(s.platform.clipboard.is_none(), "an empty session is not sent");
    assert!(said(&s, "Nothing to send"));
}

#[test]
fn launching_agents_reports_success_and_failure() {
    let t = Temp::new();
    let agent = |c: &mut Config| {
        c.agents.push(Agent {
            name: "builder".into(),
            kind: AgentKind::Command,
            project: t.0.display().to_string(),
            command: vec![std::env::current_exe().unwrap().display().to_string(), "{handoff}".into()],
            ..Agent::default()
        });
        c.routing.default_agent = "builder".into();
    };
    let mut s = start_with(&t.0, agent);
    circle_save(&mut s);
    s.command(Command::ToggleSession);
    assert_eq!(s.platform.launches.len(), 1, "{:?}", s.platform.scene().hud);
    assert!(said(&s, "Sent 1 mark to builder"));

    let mut s = start_with(&t.0, agent);
    s.platform.launch_error = Some("no terminal".into());
    circle_save(&mut s);
    s.command(Command::ToggleSession);
    assert!(said(&s, "builder: could not start: no terminal"));
}

/// Pixels in the colour of a current mark.
fn ink(file: &Path) -> usize {
    let reader = std::io::BufReader::new(std::fs::File::open(file).unwrap());
    let mut reader = png::Decoder::new(reader).read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgba).unwrap();
    rgba.as_chunks::<4>().0.iter().filter(|p| p[0] > 200 && p[1] < 60 && (60..140).contains(&p[2])).count()
}

#[test]
fn taking_back_an_older_mark_redraws_its_picture() {
    let t = Temp::new();
    let mut s = start(&t.0);
    circle_save(&mut s);
    // The screen changes, so the first picture is no longer in memory.
    s.platform.window.as_mut().unwrap().info.title = "next".into();
    s.wait(600);
    s.command(Command::Undo);
    let session = stop(&mut s);
    let dir = s.engine.last_bundle().unwrap();
    let shot = &session.screenshots[session.marks[0].screenshot.unwrap() as usize - 1];
    assert_eq!(ink(&dir.join(shot.annotated.as_ref().unwrap())), 0);
    assert!(ink(&dir.join(session.marks[0].crop.as_ref().unwrap())) > 100, "the cut-out stays as it was");
}

#[test]
fn the_demo_tells_a_whole_review() {
    let t = Temp::new();
    let bundle = crate::fake::demo(&t.0.join("demo")).unwrap();
    assert!(bundle.starts_with(t.0.join("demo")));
    let session = crate::bundle::load(&bundle).unwrap();
    let gestures: Vec<Gesture> = session.marks.iter().map(|m| m.gesture).collect();
    use Gesture::{Arrow, Circle, Underline};
    assert_eq!(gestures, [Circle, Underline, Circle, Arrow, Circle, Circle, Circle]);
    assert!(session.marks[2].passive);
    assert_eq!(session.trajectory.withdrawn, [5]);
    assert!(session.trajectory.revisits.iter().any(|r| r.marks == [3, 6]));
    assert!(session.trajectory.cues.iter().any(|c| c.kind == CueKind::SelfCorrection));
    assert!(session.marks.iter().any(|m| m.reactions.iter().any(|r| r.1 == Reaction::Up)));
    assert!(session.remarks.iter().all(|r| r.mark.is_some()));
    let line = |mark: usize, end: &str| {
        session.marks[mark].sources.iter().any(|r| r.path.ends_with(end) && r.line.is_some())
    };
    assert!(line(0, "thesis.md") && line(1, "thesis.md") && line(3, "checkout-flow.drawio"));
}

// ---- Which window, when, and what was pointed at ----

/// A shop page on its own, with one button, filling `bounds`.
fn page(id: u64, app: &str, title: &str, bounds: Rect, button: &str) -> FakeWindow {
    let info = WindowInfo { id, app: app.into(), title: title.into(), bounds, ..WindowInfo::default() };
    let at = Rect::new(bounds.x + 100.0, bounds.y + 300.0, 160.0, 40.0);
    FakeWindow { info, elements: vec![element("button", button, at)], ..FakeWindow::default() }
}

const LEFT: Rect = Rect { x: 0.0, y: 0.0, w: 600.0, h: 800.0 };
const RIGHT: Rect = Rect { x: 640.0, y: 0.0, w: 600.0, h: 800.0 };
const BUY: Rect = Rect { x: 100.0, y: 300.0, w: 160.0, h: 40.0 };
const CHAPTER: Rect = Rect { x: 740.0, y: 300.0, w: 160.0, h: 40.0 };

fn shop_page() -> FakeWindow {
    page(1, "Chrome", "Shop", LEFT, "Place order")
}

fn thesis_page() -> FakeWindow {
    page(2, "Code", "Thesis", RIGHT, "Chapter two")
}

/// A shop route to one agent, everything else to the other.
fn two_agents(dir: &Path, c: &mut Config) {
    for name in ["web", "paper"] {
        let project = dir.join(name);
        std::fs::create_dir_all(&project).unwrap();
        c.agents.push(Agent {
            name: name.into(),
            kind: AgentKind::Command,
            project: project.display().to_string(),
            command: vec![std::env::current_exe().unwrap().display().to_string(), "{handoff}".into()],
            ..Agent::default()
        });
    }
    c.routes.push(Route { title: "Shop".into(), agent: "web".into(), ..Route::default() });
    c.routing.default_agent = "paper".into();
}

#[test]
fn a_mark_belongs_to_the_window_under_it() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.platform.window = Some(shop_page());
    s.platform.background = vec![thesis_page()];
    s.wait(600);
    s.drag(&loop_around(CHAPTER), true);
    let mark = &marks(&s)[0];
    assert_eq!(mark.window.as_ref().unwrap().title, "Thesis");
    assert_eq!(mark.elements[0].name, "Chapter two");
    let shot = &current(&s).screenshots[mark.screenshot.unwrap() as usize - 1];
    assert_eq!(shot.window.as_ref().unwrap().title, "Thesis");
}

#[test]
fn a_private_window_behind_is_neither_read_nor_marked() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.platform.window = Some(shop_page());
    s.platform.background = vec![page(9, "KeePassXC", "SECRET-TITLE", RIGHT, "SECRET-ENTRY")];
    s.wait(600);
    let queries = s.platform.queries;
    s.drag(&loop_around(CHAPTER), true);
    s.click(CHAPTER.center());
    assert_eq!(s.platform.queries, queries);
    assert!(marks(&s).is_empty() && said(&s, "Private app: not marked"));
    stop(&mut s);
    assert!(!all_text(&t.0.join("sessions")).contains("SECRET"));
}

#[test]
fn nothing_said_while_a_private_app_is_in_front_is_recorded() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    let spoken_before = s.now;
    s.wait(1000);
    s.platform.window.as_mut().unwrap().info.app = "1Password".into();
    s.wait(300);
    assert!(!s.platform.listening, "no audio leaves while a private app is in front");
    s.say("my master password is hunter2", 1000, RemarkSource::Voice);
    // Started before the switch, but delivered after it: it may hold anything.
    s.send(Input::Remark {
        text: "and hunter3".into(),
        source: RemarkSource::Voice,
        started_unix_ms: spoken_before,
    });
    s.command(Command::Note);
    assert_eq!(s.platform.notes_opened, 0);
    let spoken_inside = s.now;
    s.platform.window.as_mut().unwrap().info.app = "Code".into();
    s.wait(500);
    assert!(s.platform.listening);
    // Recognised late, after the private app was left.
    s.send(Input::Remark {
        text: "hunter4".into(),
        source: RemarkSource::Voice,
        started_unix_ms: spoken_inside,
    });
    s.say("back to work", 500, RemarkSource::Voice);
    assert!(said(&s, "not recorded"));
    let session = stop(&mut s);
    assert_eq!(session.remarks.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["back to work"]);
    assert!(!all_text(&t.0.join("sessions")).contains("hunter"));
}

#[test]
fn words_belong_to_the_window_in_front_when_they_began() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        two_agents(&t.0, c);
        c.routes.push(Route { title: "Thesis".into(), agent: "paper".into(), ..Route::default() });
    });
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.drag(&loop_around(BUY), true);
    s.wait(4000);
    s.platform.window = Some(thesis_page());
    s.wait(3000);
    // About the thesis, after a mark in the shop which goes elsewhere.
    let started_unix_ms = s.now;
    s.wait(1000);
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.send(Input::Remark { text: "too long".into(), source: RemarkSource::Voice, started_unix_ms });
    let r = &current(&s).remarks[0];
    assert_eq!(r.window.as_ref().unwrap().title, "Thesis");
    assert_eq!(r.mark, None);
}

#[test]
fn a_mark_is_still_talked_about_from_a_window_without_a_route() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.drag(&loop_around(BUY), true);
    s.wait(3000);
    s.platform.window = Some(thesis_page());
    s.wait(3000);
    s.say("compare with this", 500, RemarkSource::Voice);
    assert_eq!(current(&s).remarks[0].linked_by.as_deref(), Some("after"));
}

#[test]
fn a_remark_records_what_was_pointed_at_when_it_began() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.glide(&path(&[p(500.0, 600.0), BUY.center()]));
    s.wait(1000);
    let started_unix_ms = s.now;
    s.wait(500);
    // Speech arrives late: by then the pointer and the page are elsewhere.
    s.click(BUY.center());
    s.platform.window.as_mut().unwrap().elements.clear();
    s.glide(&path(&[BUY.center(), p(500.0, 100.0)]));
    s.wait(1000);
    s.send(Input::Remark {
        text: "this one is too small".into(),
        source: RemarkSource::Voice,
        started_unix_ms,
    });
    assert!(said(&s, "pointing at button \"Place order\""));
    let session = stop(&mut s);
    let r = &session.remarks[0];
    assert!(r.pointer.unwrap().distance(BUY.center()) < 2.0, "{:?}", r.pointer);
    assert_eq!(r.pointed.as_ref().unwrap().name, "Place order");
    let shot = &session.screenshots[r.screenshot.unwrap() as usize - 1];
    assert!(s.engine.last_bundle().unwrap().join(&shot.file).is_file());
    assert_eq!(shot.window.as_ref().unwrap().title, "Shop");
}

#[test]
fn pointing_while_moving_counts_where_the_pointer_arrives() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    s.platform.window = Some(shop_page());
    s.wait(1500);
    s.glide(&[p(500.0, 600.0)]);
    let started_unix_ms = s.now;
    s.glide(&path(&[p(500.0, 600.0), BUY.center()]));
    s.wait(1500);
    s.send(Input::Remark { text: "this".into(), source: RemarkSource::Voice, started_unix_ms });
    assert_eq!(current(&s).remarks[0].pointed.as_ref().unwrap().name, "Place order");
}

#[test]
fn a_typed_note_records_what_was_pointed_at_when_it_was_opened() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.glide(&[SAVE.center()]);
    s.command(Command::Note);
    let started_unix_ms = s.now;
    s.glide(&[p(300.0, 700.0)]);
    s.wait(200_000);
    s.send(Input::Remark { text: "rename it".into(), source: RemarkSource::Typed, started_unix_ms });
    let r = &current(&s).remarks[0];
    assert_eq!(r.pointed.as_ref().unwrap().name, "Save");
    assert!(r.screenshot.is_some());
}

#[test]
fn another_agents_window_under_the_pointer_is_not_read_into_a_remark() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        two_agents(&t.0, c);
        c.voice.enabled = true;
    });
    s.platform.window = Some(shop_page());
    s.platform.background = vec![thesis_page()];
    s.wait(600);
    s.glide(&[CHAPTER.center()]);
    s.wait(1500);
    s.say("hmm", 500, RemarkSource::Voice);
    let r = &current(&s).remarks[0];
    assert!(r.pointer.is_some() && r.pointed.is_none());
}

#[test]
fn a_remark_takes_nothing_from_a_window_that_was_just_left() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        two_agents(&t.0, c);
        c.voice.enabled = true;
    });
    // Both fill the screen, one over the other.
    let full = Rect::new(0.0, 0.0, 1280.0, 800.0);
    s.platform.window = Some(page(1, "Chrome", "Shop", full, "Place order"));
    s.wait(600);
    let at = s.platform.window.as_ref().unwrap().elements[0].bounds.center();
    s.glide(&[at]);
    s.wait(1500);
    // Switched by keyboard and spoken at once, before anything was read again.
    s.platform.window = Some(page(2, "Code", "Thesis", full, "Chapter two"));
    s.wait(100);
    s.say("shorter", 1500, RemarkSource::Voice);
    let r = &current(&s).remarks[0];
    assert_eq!(r.window.as_ref().unwrap().title, "Thesis");
    assert_ne!(r.pointed.as_ref().map(|e| e.name.as_str()), Some("Place order"));
    if let Some(id) = r.screenshot {
        assert_eq!(current(&s).screenshots[id as usize - 1].window.as_ref().unwrap().title, "Thesis");
    }
}

#[test]
fn a_snapshot_of_an_unchanged_screen_is_still_recorded() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.command(Command::Snapshot);
    let shots = &current(&s).screenshots;
    assert_eq!(shots.iter().map(|x| x.reason.as_str()).collect::<Vec<_>>(), ["start", "manual"]);
    assert_ne!(shots[0].file, shots[1].file);
}

#[test]
fn words_after_an_undo_do_not_stick_to_the_withdrawn_mark() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let close = Rect::new(700.0, 600.0, 120.0, 40.0);
    circle_save(&mut s);
    s.wait(4000);
    s.say("this is wrong", 1000, RemarkSource::Voice);
    s.wait(500);
    s.drag(&loop_around(close), true);
    s.command(Command::Undo);
    s.wait(500);
    s.say("make this bigger", 500, RemarkSource::Voice);
    let linked = |s: &Script, i: usize| current(s).remarks[i].mark;
    // Said after the undo: about the mark that stands.
    assert_eq!(linked(&s, 1), Some(1));

    let t = Temp::new();
    let mut s = start(&t.0);
    s.say("this is wrong", 1000, RemarkSource::Voice);
    s.wait(500);
    s.drag(&loop_around(close), true);
    s.command(Command::Undo);
    assert_eq!(linked(&s, 0), Some(1), "kept until something replaces the mark");
    s.wait(6000);
    circle_save(&mut s);
    assert_eq!(linked(&s, 0), Some(2), "the redrawn mark gets the words");
}

#[test]
fn a_changing_title_is_not_pictured_every_time() {
    let t = Temp::new();
    let mut s = start(&t.0);
    for second in 0..60 {
        let window = s.platform.window.as_mut().unwrap();
        window.info.title = format!("({second}) Inbox");
        s.wait(1000);
    }
    let pictured = |s: &Script| current(s).screenshots.iter().filter(|x| x.reason == "window").count();
    assert!((1..=2).contains(&pictured(&s)), "{}", pictured(&s));
    // The last title still gets its picture, and another window at once.
    let before = pictured(&s);
    s.wait(30_000);
    assert_eq!(pictured(&s), before + 1);
    s.platform.window = Some(shop_page());
    s.wait(600);
    assert_eq!(pictured(&s), before + 2);
}

#[test]
fn slow_element_walks_are_previewed_less_often() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.platform.walk_delay = std::time::Duration::from_millis(150);
    let queries = s.platform.queries;
    // Two seconds of dragging: without waiting, about 13 previews.
    let stroke: Vec<Point> = (0..100).map(|i| p(200.0 + 3.0 * i as f64, 300.0)).collect();
    s.send(Input::ButtonDown { pos: stroke[0], button: 0, mark: true });
    s.glide(&stroke);
    let walks = s.platform.queries - queries;
    assert!((1..=4).contains(&walks), "{walks}");
}

#[test]
fn gesture_sizes_are_in_logical_pixels() {
    let t = Temp::new();
    // 60 screen units across is a loop at 100 %, a tremble at 200 %.
    let small: Vec<Point> = (0..=40)
        .map(|i| f64::from(i) / 40.0 * std::f64::consts::TAU * 1.02)
        .map(|a| p(500.0 + 30.0 * a.cos(), 500.0 + 25.0 * a.sin()))
        .collect();
    let mut s = start(&t.0);
    s.glide(&small);
    assert_eq!(marks(&s).len(), 1);
    let mut s = start(&t.0);
    s.platform.scale = 2.0;
    s.glide(&small);
    assert!(marks(&s).is_empty());

    // Twice the size is the same loop there, recorded in screen units.
    let large: Vec<Point> = small.iter().map(|q| p(2.0 * q.x - 400.0, 2.0 * q.y - 500.0)).collect();
    s.glide(&large);
    let mark = &marks(&s)[0];
    assert!(mark.strokes[0].iter().all(|q| large.contains(q) || mark.bounds.expand(1.0).contains(*q)));
    assert!((mark.bounds.w - 120.0).abs() < 3.0, "{:?}", mark.bounds);

    // 16 units of drag are 8 logical pixels: a click, not a line.
    s.send(Input::ButtonDown { pos: SAVE.center(), button: 0, mark: true });
    s.send(Input::ButtonUp { pos: p(SAVE.center().x + 16.0, SAVE.center().y), button: 0, mark: true });
    assert_eq!(marks(&s)[1].gesture, Gesture::Point);
    assert_eq!(marks(&s)[1].elements[0].bounds, SAVE);
}

#[test]
fn a_line_through_text_is_a_strike_through() {
    let t = Temp::new();
    let mut s = start(&t.0);
    let line = s.platform.window.as_ref().unwrap().texts[2].rect;
    let y = line.center().y;
    s.drag(&path(&[p(line.x, y), p(line.right(), y)]), true);
    assert_eq!(marks(&s)[0].gesture, Gesture::StrikeThrough);
    s.wait(2000);
    let under = line.bottom() + 2.0;
    s.drag(&path(&[p(line.x, under), p(line.right(), under)]), true);
    assert_eq!(marks(&s)[1].gesture, Gesture::Underline);
}

#[test]
fn voice_can_be_switched_with_and_without_a_session() {
    let t = Temp::new();
    let mut s = Script::new(config(&t.0), NOW);
    s.platform.window = Some(plan(&t.0));
    assert!(!s.engine.voice_enabled());
    s.command(Command::ToggleVoice);
    assert!(s.engine.voice_enabled() && said(&s, "the next session listens"));
    assert!(!s.platform.listening, "nothing is heard outside a session");
    s.command(Command::ToggleSession);
    assert!(s.platform.listening && said(&s, "Recording, listening"));
    s.command(Command::ToggleVoice);
    assert!(!s.platform.listening && !s.engine.voice_enabled());
    assert!(said(&s, "Voice off: ctrl+alt+shift+n types a remark"));
    s.command(Command::ToggleVoice);
    assert!(s.platform.listening && said(&s, "Voice on: listening"));
}

#[test]
fn notices_show_without_a_session() {
    let t = Temp::new();
    let mut s = Script::new(config(&t.0), NOW);
    s.send(Input::Notice { text: "Voice input stopped".into() });
    assert!(said(&s, "Voice input stopped"));
}

#[test]
fn originals_are_found_in_the_project_of_the_windows_agent() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        two_agents(&t.0, c);
        c.sources.roots.clear();
    });
    std::fs::write(t.0.join("web").join("checkout.html"), "<button>Place order</button>\n").unwrap();
    std::fs::write(t.0.join("paper").join("notes.html"), "<button>Place order</button>\n").unwrap();
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.drag(&loop_around(BUY), true);
    let found: Vec<&str> = marks(&s)[0].sources.iter().map(|r| r.path.as_str()).collect();
    assert!(found.iter().any(|f| f.ends_with("checkout.html")), "{found:?}");
    assert!(!found.iter().any(|f| f.ends_with("notes.html")), "another agent's file: {found:?}");
}

#[test]
fn the_config_file_is_read_again_and_a_broken_one_stops_the_start() {
    let t = Temp::new();
    let file = t.0.join("config.toml");
    let out = t.0.join("sessions").display().to_string();
    let good = format!("[output]\ndir = '{out}'\n[capture]\nexclude_apps = ['Code']\n");
    let mut s = Script::new(config(&t.0), NOW);
    s.engine = Engine::with_config_file(config(&t.0), file.clone());
    s.platform.window = Some(plan(&t.0));
    std::fs::write(&file, &good).unwrap();
    s.command(Command::ToggleSession);
    assert!(s.platform.scene().hud.iter().any(|l| l.contains("nothing is captured")), "the file applies");
    s.command(Command::StopWithoutSending);

    std::fs::write(&file, "[[agents]]\nname = \"a\"\nproject = \"C:\\Users\\me\"\n").unwrap();
    s.command(Command::ToggleSession);
    assert!(!s.engine.is_recording());
    let hud = s.platform.scene().hud.join("\n");
    assert!(hud.contains("config.toml") && hud.contains("line 3") && hud.contains("single quotes"), "{hud}");

    // Gone: the settings read before stay, not the defaults.
    std::fs::remove_file(&file).unwrap();
    s.command(Command::ToggleSession);
    assert!(s.engine.is_recording() && said(&s, "config file is gone"));
    assert_eq!(s.engine.config().capture.exclude_apps, ["Code"]);
}

#[test]
fn a_running_session_keeps_the_settings_it_started_with() {
    let t = Temp::new();
    let file = t.0.join("config.toml");
    let out = t.0.join("sessions").display().to_string();
    let excluding = |app: &str| format!("[output]\ndir = '{out}'\n[capture]\nexclude_apps = ['{app}']\n");
    let mut s = Script::new(config(&t.0), NOW);
    s.engine = Engine::with_config_file(config(&t.0), file.clone());
    s.platform.window = Some(plan(&t.0));
    std::fs::write(&file, excluding("vault")).unwrap();
    s.command(Command::ToggleSession);
    assert_eq!(s.platform.excluded_apps, ["vault"], "the backend knows what was just read");

    std::fs::write(&file, excluding("Code")).unwrap();
    s.command(Command::SendLast);
    assert_eq!(s.engine.config().capture.exclude_apps, ["vault"]);
    s.wait(500);
    assert!(!s.platform.scene().hud.iter().any(|l| l.contains("nothing is captured")));

    // Between sessions the edit is taken up, also by sending.
    s.command(Command::StopWithoutSending);
    s.command(Command::SendLast);
    assert_eq!(s.engine.config().capture.exclude_apps, ["Code"]);
    s.command(Command::ToggleSession);
    assert_eq!(s.platform.excluded_apps, ["Code"]);
}

#[test]
fn the_last_session_can_be_sent_later() {
    let t = Temp::new();
    let mut s = start(&t.0);
    s.command(Command::SendLast);
    assert!(said(&s, "No finished session"));
    circle_save(&mut s);
    s.command(Command::StopWithoutSending);
    assert!(said(&s, "Send last session") && s.platform.clipboard.is_none());
    s.command(Command::SendLast);
    assert!(s.platform.clipboard.is_some() && said(&s, &format!("Sending {}", session_id(NOW))));

    // Also after a restart of the app, and not the session that is running.
    let mut later = Script::new(config(&t.0), NOW + 60_000);
    later.command(Command::ToggleSession);
    later.command(Command::SendLast);
    assert!(said(&later, &format!("Sending {}", session_id(NOW))));
}

#[test]
fn sending_while_the_last_words_are_awaited_sends_once_they_are_in() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| c.voice.enabled = true);
    circle_save(&mut s);
    s.command(Command::StopWithoutSending);
    s.command(Command::SendLast);
    assert!(s.platform.clipboard.is_none());
    s.wait(2000);
    assert!(s.platform.clipboard.is_some());
}

#[test]
fn one_agent_that_cannot_be_prepared_does_not_hold_back_the_other() {
    let t = Temp::new();
    let mut s = start_with(&t.0, |c| {
        two_agents(&t.0, c);
        c.agents[1].project = t.0.join("missing").display().to_string();
    });
    s.platform.window = Some(shop_page());
    s.wait(600);
    s.drag(&loop_around(BUY), true);
    s.platform.window = Some(thesis_page());
    s.wait(600);
    s.drag(&loop_around(CHAPTER), true);
    s.command(Command::ToggleSession);
    assert_eq!(s.platform.launches.len(), 1);
    assert!(said(&s, "paper: ") && said(&s, "Sent 1 mark to web"));
}
