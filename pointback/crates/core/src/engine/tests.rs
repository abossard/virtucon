//! End-to-end tests against `FakePlatform`.

use super::session_id;
use crate::config::{Agent, AgentKind, Config};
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
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Typing { keys: 7 })));
    assert!(kinds.iter().any(|k| matches!(k, EventKind::Shortcut { combo } if combo == "ctrl+s")));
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
