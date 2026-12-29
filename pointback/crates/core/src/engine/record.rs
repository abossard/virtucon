//! One running session: input becomes timeline events, screenshots and remarks.

use super::writer::{Job, Writer};
use super::Cx;
use crate::geom::{Point, Rect};
use crate::model::{
    Element, EventKind, Mark, Millis, Remark, RemarkSource, Screenshot, Session, ShotRecord, TimelineEvent,
    WindowInfo,
};
use crate::platform::{Command, Highlight, Input};
use crate::{gesture, sentiment};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

const PREVIEW_MS: Millis = 150;
/// Pointer movement is not read as a gesture for this long after a click,
/// drag or scroll.
const QUIET_MS: Millis = 600;
const COOL_DOWN_MS: Millis = 1500;
const TRAIL_MS: Millis = 3500;
/// Applications update the selection, and windows paint, a moment after input.
const SETTLE_MS: Millis = 300;
const DOUBLE_CLICK_MS: Millis = 500;
/// Pointer travel below this is a click, not a drag.
const CLICK_SLOP: f64 = 6.0;
const SAMPLE_BATCH: usize = 32;
const SAVE_EVERY_MS: Millis = 5000;

pub(super) struct Recording {
    pub session: Session,
    pub start: u64,
    pub dir: PathBuf,
    writer: Writer,
    /// Set when the session is stopped; later words are clamped to it.
    stopped: bool,
    listening: bool,
    /// The front window, `None` while unknown or private.
    pub(super) window: Option<WindowInfo>,
    excluded: bool,
    window_shot_due: Option<Millis>,
    /// Stored images by content.
    shots: HashMap<u64, u32>,
    pub(super) last_image: Option<(u32, Arc<Screenshot>)>,
    capture_failed: bool,
    write_failed: bool,
    pointer: Option<Point>,
    down: Option<Down>,
    pub(super) drawing: Option<Drawing>,
    last_click: Option<(Millis, Point)>,
    selection_due: Option<SelectionDue>,
    last_selection: Option<String>,
    trail: Vec<(Millis, Point)>,
    quiet_until: Millis,
    samples: Vec<(Millis, f64, f64)>,
    /// First and latest time, position, summed movement.
    scroll: Option<(Millis, Millis, Point, f64, f64)>,
    /// First and latest time, number of keys.
    typing: Option<(Millis, Millis, u32)>,
    dirty: bool,
    saved_at: Millis,
}

struct Down {
    pos: Point,
    button: u8,
    at: Millis,
    element: Option<Element>,
    /// Second or later click of a double click.
    again: bool,
}

pub(super) struct Drawing {
    pub stroke: Vec<Point>,
    pub at: Millis,
    previewed: Millis,
    pub preview: Vec<Highlight>,
}

#[derive(Clone, Copy)]
struct SelectionDue {
    at: Millis,
    from: Point,
    to: Point,
    /// False only brings the remembered selection up to date.
    mark: bool,
}

impl Recording {
    pub fn new(id: String, dir: PathBuf, now: u64, platform: &str) -> Recording {
        Recording {
            session: Session {
                version: 1,
                id,
                started_unix_ms: now,
                platform: platform.into(),
                ..Session::default()
            },
            start: now,
            dir,
            writer: Writer::new(),
            stopped: false,
            listening: false,
            window: None,
            excluded: false,
            window_shot_due: None,
            shots: HashMap::new(),
            last_image: None,
            capture_failed: false,
            write_failed: false,
            pointer: None,
            down: None,
            drawing: None,
            last_click: None,
            selection_due: None,
            last_selection: None,
            trail: Vec::new(),
            quiet_until: 0,
            samples: Vec::new(),
            scroll: None,
            typing: None,
            dirty: false,
            saved_at: 0,
        }
    }

    pub fn drawing(&self) -> Option<(&[Point], &[Highlight])> {
        self.drawing.as_ref().map(|d| (d.stroke.as_slice(), d.preview.as_slice()))
    }

    pub fn private(&self) -> bool {
        self.excluded
    }

    pub(super) fn t(&self, cx: &Cx) -> Millis {
        cx.now.saturating_sub(self.start)
    }

    pub fn begin(&mut self, cx: &mut Cx, pointer: Option<Point>) {
        self.pointer = pointer;
        self.push(0, EventKind::SessionStart);
        if self.look(cx) {
            self.shot(cx, self.anywhere(), "start");
            self.last_selection = cx.platform.selected_text().map(|s| s.text);
        }
        // The start picture already shows this window.
        self.window_shot_due = None;
        if cx.config.voice.enabled {
            match cx.platform.set_listening(true, &cx.config.voice.language) {
                Ok(()) => self.listening = true,
                Err(e) => cx.feedback.say(cx.now, format!("Voice is not available: {e}")),
            }
        }
        cx.feedback.say(cx.now, if self.listening { "Recording, listening" } else { "Recording" }.into());
        self.save(cx);
    }

    /// Record the end. True if speech may still arrive.
    pub fn end(&mut self, cx: &mut Cx) -> bool {
        if self.look(cx) {
            if let Some(drawing) = self.drawing.take() {
                self.drawn(cx, drawing);
            }
        }
        self.check_selection(cx);
        self.flush_input();
        if self.look(cx) {
            self.shot(cx, self.anywhere(), "stop");
        }
        let t = self.t(cx);
        self.push(t, EventKind::SessionStop);
        self.session.duration = t;
        self.stopped = true;
        if self.listening {
            if let Err(e) = cx.platform.set_listening(false, &cx.config.voice.language) {
                cx.feedback.say(cx.now, format!("Voice did not stop: {e}"));
            }
        }
        self.save(cx);
        self.listening
    }

    pub fn finish_files(&mut self) -> Vec<String> {
        self.writer.finish()
    }

    pub fn input(&mut self, cx: &mut Cx, input: Input) {
        match input {
            Input::PointerMove { pos } => self.moved(cx, pos),
            Input::ButtonDown { pos, button, mark } => self.button_down(cx, pos, button, mark),
            Input::ButtonUp { pos, button, mark } => self.button_up(cx, pos, button, mark),
            Input::Scroll { pos, dx, dy } => self.scrolled(cx, pos, dx, dy),
            Input::Shortcut { combo } => {
                if self.look(cx) {
                    self.flush_input();
                    let t = self.t(cx);
                    self.push(t, EventKind::Shortcut { combo });
                }
            }
            Input::Typed => self.typed(cx),
            Input::Command(command) => self.command(cx, command),
            Input::Tick => self.tick(cx),
            // Handled by the engine, which knows which session the words belong to.
            Input::Remark { .. } => {}
            Input::Notice { text } => cx.feedback.say(cx.now, text),
        }
    }

    fn command(&mut self, cx: &mut Cx, command: Command) {
        match command {
            Command::Undo => self.undo(cx),
            Command::ThumbsUp => self.react(cx, crate::model::Reaction::Up),
            Command::ThumbsDown => self.react(cx, crate::model::Reaction::Down),
            Command::Note => cx.platform.open_note(),
            Command::Snapshot => {
                if !self.look(cx) {
                    cx.feedback.say(cx.now, "Private app: no screenshot".into());
                } else if let Some((id, _)) = self.shot(cx, self.anywhere(), "manual") {
                    cx.feedback.say(cx.now, format!("Screenshot {id} added"));
                    self.save(cx);
                }
            }
            Command::ToggleSession
            | Command::StopWithoutSending
            | Command::ToggleVoice
            | Command::SendLast => {}
        }
    }

    fn tick(&mut self, cx: &mut Cx) {
        let t = self.t(cx);
        if self.look(cx) {
            if self.window_shot_due.is_some_and(|due| t >= due) {
                self.window_shot_due = None;
                self.shot(cx, self.window_center(), "window");
            }
            if self.selection_due.is_some_and(|due| t >= due.at) {
                self.check_selection(cx);
            }
            self.preview(cx);
        }
        let idle_scroll = self.scroll.is_some_and(|s| t >= s.1 + 500);
        let idle_typing = self.typing.is_some_and(|s| t >= s.1 + 1500);
        if idle_scroll || idle_typing || self.samples.first().is_some_and(|s| t >= s.0 + 2000) {
            self.flush_input();
        }
        if let Some(error) = self.writer.error() {
            if !self.write_failed {
                self.write_failed = true;
                cx.feedback.say(cx.now, format!("Could not save: {error}"));
            }
        }
        if self.dirty && t >= self.saved_at + SAVE_EVERY_MS {
            self.save(cx);
        }
    }

    /// Look at the front window and record a change. False while a private app
    /// is in front; nothing may then be asked about or recorded from the screen.
    pub(super) fn look(&mut self, cx: &mut Cx) -> bool {
        let Some(window) = cx.platform.active_window() else { return !self.excluded };
        let app = window.app.to_lowercase();
        let excluded =
            cx.config.capture.exclude_apps.iter().any(|x| !x.is_empty() && app.contains(&x.to_lowercase()));
        let window = (!excluded).then_some(window);
        let identity =
            |w: &WindowInfo| (w.id, w.app.clone(), w.title.clone(), w.document.clone(), w.url.clone());
        if excluded == self.excluded && window.as_ref().map(identity) == self.window.as_ref().map(identity) {
            self.window = window;
            return !excluded;
        }
        self.flush_input();
        let t = self.t(cx);
        self.push(
            t,
            match &window {
                Some(w) => EventKind::Window {
                    app: w.app.clone(),
                    title: w.title.clone(),
                    document: w.document.clone(),
                    url: w.url.clone(),
                },
                // Only that there was a gap, nothing about the app.
                None => EventKind::Window {
                    app: "(private app)".into(),
                    title: String::new(),
                    document: None,
                    url: None,
                },
            },
        );
        self.excluded = excluded;
        self.window = window;
        if excluded {
            self.trail.clear();
            self.down = None;
            self.drawing = None;
            self.selection_due = None;
            self.window_shot_due = None;
        } else if cx.config.capture.screenshot_on_window_change {
            self.window_shot_due = Some(t + SETTLE_MS);
        }
        !excluded
    }

    fn window_center(&self) -> Point {
        self.window.as_ref().map(|w| w.bounds.center()).or(self.pointer).unwrap_or_default()
    }

    /// Where the person is looking, as far as known.
    pub(super) fn anywhere(&self) -> Point {
        self.pointer.unwrap_or_else(|| self.window_center())
    }

    /// Capture the display around a point. Call only after `look` returned true.
    pub(super) fn shot(
        &mut self,
        cx: &mut Cx,
        around: Point,
        reason: &str,
    ) -> Option<(u32, Arc<Screenshot>)> {
        let shot = match cx.platform.capture(around) {
            Ok(s)
                if s.image.width > 0
                    && s.image.rgba.len() == s.image.width as usize * s.image.height as usize * 4 =>
            {
                Arc::new(s)
            }
            result => {
                if !self.capture_failed {
                    self.capture_failed = true;
                    let error = result.err().unwrap_or_else(|| "empty image".into());
                    cx.feedback.say(cx.now, format!("Screen capture failed: {error}"));
                }
                return None;
            }
        };
        let t = self.t(cx);
        let key = fingerprint(&shot);
        let id = match self.shots.get(&key) {
            Some(&id) => id,
            None => {
                let id = self.session.screenshots.len() as u32 + 1;
                let file = format!("shots/{id:03}.png");
                let window_title = self.window.as_ref().map(|w| w.title.clone()).unwrap_or_default();
                if !self.writer.send(Job::Shot { shot: shot.clone(), path: self.dir.join(&file) }) {
                    cx.feedback.say(cx.now, "Could not save the screenshot".into());
                }
                self.session.screenshots.push(ShotRecord {
                    id,
                    at: t,
                    file,
                    annotated: None,
                    reason: reason.into(),
                    window_title,
                    window: self.window.clone(),
                    bounds: shot.bounds,
                    width: shot.image.width,
                    height: shot.image.height,
                });
                self.shots.insert(key, id);
                id
            }
        };
        self.push(t, EventKind::Screenshot { id });
        self.last_image = Some((id, shot.clone()));
        Some((id, shot))
    }

    /// Draw the marks of a shot onto it, and cut out `crop` for the newest.
    pub(super) fn annotate(&mut self, shot_id: u32, crop: Option<(Mark, Rect, &str)>) {
        let marks: Vec<_> =
            self.session.marks.iter().filter(|m| m.screenshot == Some(shot_id)).cloned().collect();
        let Some(record) = self.session.screenshots.iter_mut().find(|s| s.id == shot_id) else { return };
        let annotated = format!("shots/{shot_id:03}-annotated.png");
        let job = Job::Annotate {
            clean: self.dir.join(&record.file),
            bounds: record.bounds,
            shot: self.last_image.as_ref().filter(|i| i.0 == shot_id).map(|i| i.1.clone()),
            marks,
            out: self.dir.join(&annotated),
            crop: crop.map(|(mark, area, file)| (Box::new(mark), area, self.dir.join(file))),
        };
        record.annotated = Some(annotated);
        self.writer.send(job);
    }

    fn moved(&mut self, cx: &mut Cx, pos: Point) {
        if self.excluded {
            return;
        }
        let t = self.t(cx);
        self.pointer = Some(pos);
        if let Some(d) = &mut self.drawing {
            if d.stroke.last().is_none_or(|p| p.distance(pos) >= 1.0) {
                d.stroke.push(pos);
                self.preview(cx);
            }
            return;
        }
        let far_enough = self.samples.last().is_none_or(|s| {
            let (dt, d) = (t.saturating_sub(s.0), Point::new(s.1, s.2).distance(pos));
            (dt >= 40 && d >= 8.0) || (dt >= 500 && d >= 2.0)
        });
        if far_enough {
            self.samples.push((t, pos.x, pos.y));
            if self.samples.len() >= SAMPLE_BATCH {
                self.flush_input();
            }
        }
        if !cx.config.capture.circle_without_button || self.down.is_some() || t < self.quiet_until {
            return;
        }
        self.trail.push((t, pos));
        let old = self.trail.partition_point(|s| s.0 + TRAIL_MS < t);
        self.trail.drain(..old);
        let Some(path) = gesture::detect_loop(&self.trail) else { return };
        let began = path.get(1).and_then(|p| self.trail.iter().rev().find(|s| s.1 == *p));
        let at = began.map_or(t, |s| s.0);
        self.trail.clear();
        self.quiet_until = t + COOL_DOWN_MS;
        if self.look(cx) {
            self.circled(cx, path, at);
        }
    }

    fn preview(&mut self, cx: &mut Cx) {
        let t = self.t(cx);
        let Some(d) = &mut self.drawing else { return };
        if d.stroke.len() < 2 || t < d.previewed + PREVIEW_MS {
            return;
        }
        d.previewed = t;
        let stroke = d.stroke.clone();
        if self.look(cx) {
            let preview = super::marks::preview(cx, &stroke);
            if let Some(d) = &mut self.drawing {
                d.preview = preview;
            }
        }
    }

    fn button_down(&mut self, cx: &mut Cx, pos: Point, button: u8, mark: bool) {
        let t = self.t(cx);
        self.trail.clear();
        if mark {
            self.check_selection(cx);
            if self.look(cx) {
                self.pointer = Some(pos);
                self.drawing = Some(Drawing { stroke: vec![pos], at: t, previewed: 0, preview: Vec::new() });
            } else {
                cx.feedback.say(cx.now, "Private app: not marked".into());
            }
            return;
        }
        let again =
            self.last_click.is_some_and(|(at, p)| t <= at + DOUBLE_CLICK_MS && p.distance(pos) <= CLICK_SLOP);
        if again {
            // The selection is still changing.
            self.selection_due = None;
        } else {
            self.check_selection(cx);
        }
        self.down = None;
        if !self.look(cx) {
            return;
        }
        self.pointer = Some(pos);
        // Asked now, before the click changes what is there.
        let element = cx.platform.element_at(pos).map(super::marks::sanitise);
        if cx.config.capture.screenshot_on_click {
            self.shot(cx, pos, "click");
        }
        self.down = Some(Down { pos, button, at: t, element, again });
    }

    fn button_up(&mut self, cx: &mut Cx, pos: Point, button: u8, mark: bool) {
        let t = self.t(cx);
        self.trail.clear();
        self.quiet_until = self.quiet_until.max(t + QUIET_MS);
        if mark {
            if let Some(mut drawing) = self.drawing.take() {
                drawing.stroke.push(pos);
                if self.look(cx) {
                    self.drawn(cx, drawing);
                }
            }
            return;
        }
        let Some(down) = self.down.take().filter(|d| d.button == button) else { return };
        // A click may have brought a private app to the front.
        if !self.look(cx) {
            return;
        }
        self.flush_input();
        let due = SelectionDue { at: t + SETTLE_MS, from: down.pos, to: pos, mark: true };
        if down.pos.distance(pos) > CLICK_SLOP {
            self.push(down.at, EventKind::Drag { from: down.pos, to: pos, button });
            self.last_click = None;
            if button == 0 {
                self.selection_due = Some(due);
            }
        } else {
            let element = down.element.map(Box::new);
            self.push(down.at, EventKind::Click { pos: down.pos, button, element });
            self.last_click = Some((t, pos));
            if button == 0 && down.again {
                self.selection_due = Some(due);
            } else if self.last_selection.is_some() {
                self.selection_due = Some(SelectionDue { mark: false, ..due });
            }
        }
    }

    fn check_selection(&mut self, cx: &mut Cx) {
        let Some(due) = self.selection_due.take() else { return };
        if !self.look(cx) {
            return;
        }
        let selection = cx.platform.selected_text().filter(|s| !s.text.trim().is_empty());
        let text = selection.as_ref().map(|s| s.text.clone());
        let new = text != self.last_selection;
        self.last_selection = text;
        if let (Some(selection), true) = (selection, new && due.mark) {
            self.selected(cx, selection, due.from, due.to);
        }
    }

    fn scrolled(&mut self, cx: &mut Cx, pos: Point, dx: f64, dy: f64) {
        let t = self.t(cx);
        self.trail.clear();
        self.quiet_until = self.quiet_until.max(t + QUIET_MS);
        if self.scroll.is_none() && !self.look(cx) || self.excluded {
            return;
        }
        let s = self.scroll.get_or_insert((t, t, pos, 0.0, 0.0));
        *s = (s.0, t, pos, s.3 + dx, s.4 + dy);
    }

    fn typed(&mut self, cx: &mut Cx) {
        if self.typing.is_none() && !self.look(cx) || self.excluded {
            return;
        }
        let t = self.t(cx);
        let k = self.typing.get_or_insert((t, t, 0));
        *k = (k.0, t, k.2.saturating_add(1));
    }

    /// Turn gathered pointer, scroll and key input into events.
    pub(super) fn flush_input(&mut self) {
        let mut events = Vec::new();
        if let Some(first) = self.samples.first() {
            events.push((first.0, EventKind::Pointer { samples: std::mem::take(&mut self.samples) }));
        }
        if let Some((at, _, pos, dx, dy)) = self.scroll.take() {
            events.push((at, EventKind::Scroll { pos, dx, dy }));
        }
        if let Some((at, _, keys)) = self.typing.take() {
            events.push((at, EventKind::Typing { keys }));
        }
        events.sort_by_key(|e| e.0);
        for (at, kind) in events {
            self.push(at, kind);
        }
    }

    pub(super) fn push(&mut self, at: Millis, kind: EventKind) {
        self.session.timeline.push(TimelineEvent { at, kind });
        self.dirty = true;
    }

    /// Hand a snapshot to the writer, so a crash loses little.
    pub(super) fn save(&mut self, cx: &Cx) {
        let t = self.t(cx);
        if !self.stopped {
            self.session.duration = t;
        }
        self.dirty = false;
        self.saved_at = t;
        let session = Box::new(self.session.clone());
        self.writer.send(Job::Save { session, dir: self.dir.clone() });
    }

    pub fn remark(&mut self, cx: &mut Cx, text: &str, source: RemarkSource, started_unix_ms: u64) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let limit = if self.stopped { self.session.duration } else { self.t(cx) };
        let at = started_unix_ms.saturating_sub(self.start).min(limit);
        let link = super::marks::mark_for(&self.session.marks, at, limit);
        let id = self.session.remarks.len() as u32 + 1;
        self.session.remarks.push(Remark {
            id,
            at,
            ended: limit,
            text: text.into(),
            source,
            mark: link.map(|l| l.0),
            linked_by: link.map(|l| l.1.into()),
            window: self.window.clone(),
            pointer: None,
            pointed: None,
            screenshot: None,
            sentiment: sentiment::sentiment(text),
            cues: sentiment::cues(text),
        });
        self.push(at, EventKind::Remark { id });
        let kind = if source == RemarkSource::Voice { "Heard" } else { "Noted" };
        let about = link.map(|l| format!(" (mark {})", l.0)).unwrap_or_default();
        cx.feedback.say(cx.now, format!("{kind}{about}: \"{}\"", super::marks::short(text, 90)));
        self.save(cx);
    }
}

/// Fast content hash, to store identical screenshots once.
fn fingerprint(shot: &Screenshot) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| {
        h = (h ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^= h >> 29;
    };
    let b = shot.bounds;
    for v in [b.x, b.y, b.w, b.h] {
        mix(v.to_bits());
    }
    mix(u64::from(shot.image.width) << 32 | u64::from(shot.image.height));
    let (words, rest) = shot.image.rgba.as_chunks::<8>();
    for &word in words {
        mix(u64::from_le_bytes(word));
    }
    for &b in rest {
        mix(u64::from(b));
    }
    h
}
