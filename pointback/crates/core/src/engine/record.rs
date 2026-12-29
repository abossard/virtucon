//! One running session: input becomes timeline events, screenshots and remarks.

use super::marks::{sanitise, scaled, short, ui_scale};
use super::pointing::{Moment, Picture, Pointing};
use super::route::{destination, excluded, mark_destination, routed};
use super::writer::{Job, Writer};
use super::Cx;
use crate::geom::{Point, Rect};
use crate::model::{
    Element, EventKind, Mark, Millis, Remark, RemarkSource, Screenshot, Session, ShotRecord, TimelineEvent,
    WindowInfo, PRIVATE_APP,
};
use crate::platform::{Command, Highlight, Input};
use crate::{gesture, sentiment};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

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
/// A window whose title alone keeps changing is pictured at most this often.
const TITLE_SHOT_MS: Millis = 30_000;
/// The next preview waits this many times as long as the last one took.
const PREVIEW_SHARE: u128 = 4;

pub(super) struct Recording {
    pub session: Session,
    pub start: u64,
    pub dir: PathBuf,
    writer: Writer,
    /// Set when the session is stopped; later words are clamped to it.
    stopped: bool,
    /// The person wants to be listened to.
    pub(super) voice: bool,
    listening: bool,
    /// When a private app was in front; open while it still is.
    private_times: Vec<(Millis, Option<Millis>)>,
    /// Which window was in front since when.
    windows: Vec<(Millis, Option<WindowInfo>)>,
    /// The front window, `None` while unknown or private.
    pub(super) window: Option<WindowInfo>,
    excluded: bool,
    window_shot_due: Option<Millis>,
    /// When each window was last pictured for a change.
    window_shots: HashMap<u64, Millis>,
    /// When a title alone last made the pointer history look again.
    title_looked: Option<Millis>,
    pointing: Pointing,
    /// Stored images by content and the window they were taken for.
    shots: HashMap<(u64, Option<u64>), u32>,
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
    /// No preview before this time.
    next_preview: Millis,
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
            voice: false,
            listening: false,
            private_times: Vec::new(),
            windows: Vec::new(),
            window: None,
            excluded: false,
            window_shot_due: None,
            window_shots: HashMap::new(),
            title_looked: None,
            pointing: Pointing::default(),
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

    pub fn begin(&mut self, cx: &mut Cx, pointer: Option<Point>, voice: bool) {
        self.pointer = pointer;
        self.voice = voice;
        self.pointing.acted(0);
        if let Some(pos) = pointer {
            self.pointing.moved(0, pos);
        }
        self.push(0, EventKind::SessionStart);
        if self.look(cx) {
            self.shot(cx, self.anywhere(), "start", self.window.clone());
            self.last_selection = cx.platform.selected_text().map(|s| s.text);
        }
        // The start picture already shows this window.
        self.window_shot_due = None;
        self.listen(cx);
        let line = match (self.listening, self.voice) {
            (true, _) => "Recording, listening".into(),
            (false, true) => "Recording; listening waits while a private app is in front".into(),
            (false, false) => format!("Recording, voice off: {}", how_to_type(cx)),
        };
        cx.feedback.say(cx.now, line);
        self.save(cx);
    }

    /// Listening follows the person's switch, and pauses while a private app is
    /// in front, so that no audio of that time goes anywhere.
    fn listen(&mut self, cx: &mut Cx) {
        let wanted = self.voice && !self.excluded && !self.stopped;
        if wanted == self.listening {
            return;
        }
        match cx.platform.set_listening(wanted, &cx.config.voice.language) {
            Ok(()) => self.listening = wanted,
            Err(e) if wanted => {
                self.voice = false;
                cx.feedback.say(cx.now, format!("Voice is not available: {e}"));
            }
            Err(e) => cx.feedback.say(cx.now, format!("Voice did not stop: {e}")),
        }
    }

    /// The person switched voice on or off during the session.
    pub fn set_voice(&mut self, cx: &mut Cx, on: bool) {
        self.voice = on;
        self.listen(cx);
        let line = match (on, self.listening) {
            (true, true) => "Voice on: listening".into(),
            (true, false) if self.excluded => "Voice on: listens once the private app is gone".into(),
            // `listen` has said why.
            (true, false) => return,
            (false, _) => format!("Voice off: {}", how_to_type(cx)),
        };
        cx.feedback.say(cx.now, line);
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
            self.shot(cx, self.anywhere(), "stop", self.window.clone());
        }
        let t = self.t(cx);
        self.push(t, EventKind::SessionStop);
        self.session.duration = t;
        self.stopped = true;
        let listening = self.listening;
        self.listen(cx);
        self.save(cx);
        listening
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
                    self.pointing.acted(t);
                    self.push(t, EventKind::Shortcut { combo });
                }
            }
            Input::Typed => self.typed(cx),
            Input::Command(command) => self.command(cx, command),
            Input::Tick => self.tick(cx),
            // Handled by the engine, which knows which session the words belong
            // to and shows notices with or without one.
            Input::Remark { .. } | Input::Notice { .. } => {}
        }
    }

    fn command(&mut self, cx: &mut Cx, command: Command) {
        match command {
            Command::Undo => self.undo(cx),
            Command::ThumbsUp => self.react(cx, crate::model::Reaction::Up),
            Command::ThumbsDown => self.react(cx, crate::model::Reaction::Down),
            Command::Note => {
                if !self.look(cx) {
                    return cx.feedback.say(cx.now, "Private app: notes are not recorded".into());
                }
                // Taken now: the note is about what was pointed at when asked for.
                let moment = self.moment(cx);
                self.pointing.note(moment);
                cx.platform.open_note();
            }
            Command::Snapshot => {
                if !self.look(cx) {
                    cx.feedback.say(cx.now, "Private app: no screenshot".into());
                } else if let Some((id, _)) = self.shot(cx, self.anywhere(), "manual", self.window.clone()) {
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
                if let Some(window) = &self.window {
                    self.window_shots.insert(window.id, t);
                }
                self.shot(cx, self.window_center(), "window", self.window.clone());
            }
            if self.selection_due.is_some_and(|due| t >= due.at) {
                self.check_selection(cx);
            }
            self.preview(cx);
            // Only speech arrives late; a typed note takes its own moment.
            if self.listening && self.down.is_none() && self.drawing.is_none() && self.pointing.rested(t) {
                let moment = self.moment(cx);
                self.pointing.push(moment);
            }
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
        let excluded = excluded(cx.config, &window);
        let window = (!excluded).then_some(window);
        let identity =
            |w: &WindowInfo| (w.id, w.app.clone(), w.title.clone(), w.document.clone(), w.url.clone());
        let t = self.t(cx);
        if excluded == self.excluded && window.as_ref().map(identity) == self.window.as_ref().map(identity) {
            // Moved or resized: words said from now on were said over it there.
            if window != self.window {
                self.windows.push((t, window.clone()));
                self.window = window;
            }
            return !excluded;
        }
        self.flush_input();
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
                    app: PRIVATE_APP.into(),
                    title: String::new(),
                    document: None,
                    url: None,
                },
            },
        );
        let title_only = matches!((&self.window, &window), (Some(a), Some(b))
            if (a.id, &a.app, &a.document, &a.url) == (b.id, &b.app, &b.document, &b.url));
        self.windows.push((t, window.clone()));
        if !title_only {
            self.title_looked = None;
            self.pointing.acted(t);
        } else if self.title_looked.is_none_or(|at| t >= at + TITLE_SHOT_MS) {
            // A spinner in a title must not have the screen read all the time.
            self.title_looked = Some(t);
            self.pointing.changed();
        }
        let entered = excluded && !self.excluded;
        let left = !excluded && self.excluded;
        self.excluded = excluded;
        self.window = window;
        if entered {
            self.private_times.push((t, None));
            self.pointing.forget();
        } else if let (true, Some(last)) = (left, self.private_times.last_mut()) {
            last.1 = Some(t);
        }
        if entered || left {
            self.listen(cx);
        }
        if excluded {
            self.trail.clear();
            self.down = None;
            self.drawing = None;
            self.selection_due = None;
            self.window_shot_due = None;
        } else if cx.config.capture.screenshot_on_window_change {
            let soon = t + SETTLE_MS;
            // A picture that is already due soon is for more than a title.
            let waits = title_only && self.window_shot_due.is_none_or(|due| due > soon);
            let last = self.window.as_ref().filter(|_| waits).and_then(|w| self.window_shots.get(&w.id));
            self.window_shot_due = Some(last.map_or(soon, |&at| soon.max(at + TITLE_SHOT_MS)));
        }
        !excluded
    }

    /// The window that was in front at `at`.
    fn window_then(&self, at: Millis) -> Option<WindowInfo> {
        let since = self.windows.iter().rev().find(|w| w.0 <= at).or(self.windows.first());
        since.and_then(|w| w.1.clone())
    }

    fn window_center(&self) -> Point {
        self.window.as_ref().map(|w| w.bounds.center()).or(self.pointer).unwrap_or_default()
    }

    /// Where the person is looking, as far as known.
    pub(super) fn anywhere(&self) -> Point {
        self.pointer.unwrap_or_else(|| self.window_center())
    }

    /// Capture the display around a point. Call only after `look` returned true.
    fn grab(&mut self, cx: &mut Cx, around: Point) -> Option<Picture> {
        match cx.platform.capture(around) {
            Ok(s)
                if s.image.width > 0
                    && s.image.rgba.len() == s.image.width as usize * s.image.height as usize * 4 =>
            {
                Some((fingerprint(&s), Arc::new(s)))
            }
            result => {
                if !self.capture_failed {
                    self.capture_failed = true;
                    let error = result.err().unwrap_or_else(|| "empty image".into());
                    cx.feedback.say(cx.now, format!("Screen capture failed: {error}"));
                }
                None
            }
        }
    }

    /// Put a picture taken at `at` into the session and return its id.
    fn store(
        &mut self,
        cx: &mut Cx,
        (key, shot): Picture,
        reason: &str,
        at: Millis,
        window: Option<WindowInfo>,
    ) -> u32 {
        // A screenshot the person asked for is its own entry, even of an unchanged screen.
        let key = (key, window.as_ref().map(|w| w.id));
        let stored = self.shots.get(&key).copied().filter(|_| reason != "manual");
        let id = stored.unwrap_or_else(|| {
            let id = self.session.screenshots.len() as u32 + 1;
            let file = format!("shots/{id:03}.png");
            if !self.writer.send(Job::Shot { shot: shot.clone(), path: self.dir.join(&file) }) {
                cx.feedback.say(cx.now, "Could not save the screenshot".into());
            }
            self.session.screenshots.push(ShotRecord {
                id,
                at,
                file,
                annotated: None,
                reason: reason.into(),
                window_title: window.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
                window,
                bounds: shot.bounds,
                width: shot.image.width,
                height: shot.image.height,
            });
            self.shots.insert(key, id);
            id
        });
        // A remark that reuses a picture adds nothing to what happened.
        if stored.is_none() || reason != "remark" {
            self.push(at, EventKind::Screenshot { id });
        }
        self.last_image = Some((id, shot));
        id
    }

    /// Capture and store a picture of `window` around a point.
    pub(super) fn shot(
        &mut self,
        cx: &mut Cx,
        around: Point,
        reason: &str,
        window: Option<WindowInfo>,
    ) -> Option<(u32, Arc<Screenshot>)> {
        let picture = self.grab(cx, around)?;
        let shot = picture.1.clone();
        let t = self.t(cx);
        Some((self.store(cx, picture, reason, t, window), shot))
    }

    /// What the person points at right now.
    fn moment(&mut self, cx: &mut Cx) -> Moment {
        let element = self.pointer.and_then(|pos| {
            let under = cx.platform.window_at(pos);
            // Nothing private, and nothing another agent's window would give away.
            if under.as_ref().is_some_and(|w| excluded(cx.config, w))
                || destination(cx.config, under.as_ref()) != destination(cx.config, self.window.as_ref())
            {
                return None;
            }
            cx.platform.element_at(pos).map(sanitise)
        });
        let picture = self.grab(cx, self.anywhere());
        Moment { at: self.t(cx), pos: self.pointer, element, window: self.window.clone(), picture }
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
        self.pointing.moved(t, pos);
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
        let scale = ui_scale(cx, pos);
        let logical: Vec<(Millis, Point)> =
            self.trail.iter().map(|&(t, p)| (t, scaled(p, 1.0 / scale))).collect();
        let Some(found) = gesture::detect_loop(&logical) else { return };
        let began = found.get(1).and_then(|p| logical.iter().rev().find(|s| s.1 == *p));
        let at = began.map_or(t, |s| s.0);
        // The pointer positions as they were, not as scaled and back.
        let path = found
            .into_iter()
            .map(|p| logical.iter().position(|s| s.1 == p).map_or(scaled(p, scale), |i| self.trail[i].1))
            .collect();
        self.trail.clear();
        self.quiet_until = t + COOL_DOWN_MS;
        if self.look(cx) {
            self.circled(cx, path, at);
        }
    }

    fn preview(&mut self, cx: &mut Cx) {
        let t = self.t(cx);
        let Some(d) = &mut self.drawing else { return };
        if d.stroke.len() < 2 || t < d.next_preview {
            return;
        }
        let stroke = d.stroke.clone();
        if self.look(cx) {
            // Asking can be slow, and input queues meanwhile. Waiting in
            // proportion keeps that queue from growing with every preview.
            let asked = Instant::now();
            let preview = super::marks::preview(cx, &stroke);
            let wait = u128::from(PREVIEW_MS).max(PREVIEW_SHARE * asked.elapsed().as_millis());
            if let Some(d) = &mut self.drawing {
                d.preview = preview;
                d.next_preview = t + wait as Millis;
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
                self.pointing.moved(t, pos);
                self.drawing =
                    Some(Drawing { stroke: vec![pos], at: t, next_preview: 0, preview: Vec::new() });
            } else {
                cx.feedback.say(cx.now, "Private app: not marked".into());
            }
            return;
        }
        let slop = CLICK_SLOP * ui_scale(cx, pos);
        let again =
            self.last_click.is_some_and(|(at, p)| t <= at + DOUBLE_CLICK_MS && p.distance(pos) <= slop);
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
        self.pointing.moved(t, pos);
        self.pointing.acted(t);
        // A click on a private window behind is as private as one in front.
        let under = cx.platform.window_at(pos);
        if under.as_ref().is_some_and(|w| excluded(cx.config, w)) {
            return;
        }
        let same = destination(cx.config, under.as_ref()) == destination(cx.config, self.window.as_ref());
        // Asked now, before the click changes what is there.
        let element = cx.platform.element_at(pos).map(sanitise);
        let mut picture = None;
        if cx.config.capture.screenshot_on_click {
            picture = self.grab(cx, pos);
            if let Some(picture) = picture.clone() {
                self.store(cx, picture, "click", t, under);
            }
        }
        if self.listening {
            let element = element.clone().filter(|_| same);
            let window = self.window.clone();
            self.pointing.push(Moment { at: t, pos: Some(pos), element, window, picture });
            // What the click changes is looked at once it settles.
            self.pointing.changed();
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
        if down.pos.distance(pos) > CLICK_SLOP * ui_scale(cx, pos) {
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
        self.pointing.acted(t);
        let s = self.scroll.get_or_insert((t, t, pos, 0.0, 0.0));
        *s = (s.0, t, pos, s.3 + dx, s.4 + dy);
    }

    fn typed(&mut self, cx: &mut Cx) {
        if self.typing.is_none() && !self.look(cx) || self.excluded {
            return;
        }
        let t = self.t(cx);
        self.pointing.acted(t);
        let k = self.typing.get_or_insert((t, t, 0));
        *k = (k.0, t, k.2.saturating_add(1));
    }

    /// Turn gathered pointer, scroll and key input into events.
    pub(super) fn flush_input(&mut self) {
        let mut events = Vec::new();
        if let Some(first) = self.samples.first() {
            events.push((first.0, EventKind::Pointer { samples: std::mem::take(&mut self.samples) }));
        }
        let later = |at: Millis, latest: Millis| (latest > at).then_some(latest);
        if let Some((at, latest, pos, dx, dy)) = self.scroll.take() {
            events.push((at, EventKind::Scroll { pos, dx, dy, until: later(at, latest) }));
        }
        if let Some((at, latest, keys)) = self.typing.take() {
            events.push((at, EventKind::Typing { keys, until: later(at, latest) }));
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
        if !self.stopped {
            self.look(cx);
        }
        let limit = if self.stopped { self.session.duration } else { self.t(cx) };
        let at = started_unix_ms.saturating_sub(self.start).min(limit);
        let typed = source == RemarkSource::Typed;
        let private = self.private_times.iter().any(|&(from, to)| {
            let time = from..to.unwrap_or(Millis::MAX);
            if typed {
                // A note box stays open for long; only its start and end count.
                time.contains(&at) || time.contains(&limit)
            } else {
                from <= limit && at < time.end
            }
        });
        if private {
            let what = if typed { "typed" } else { "said" };
            let line = format!("Private app: what you {what} then was not recorded");
            return cx.feedback.say(cx.now, line);
        }
        // The window the words are about is the one in front when they began.
        let window = self.window_then(at);
        let document: Vec<&str> = window.iter().filter_map(|w| w.document.as_deref()).collect();
        let route = routed(cx.config, window.as_ref(), &document);
        let link = super::marks::mark_for(&self.session.marks, at, limit, |m| {
            route.is_none_or(|agent| agent == mark_destination(cx.config, m))
        });
        let pointed = self.pointing.find(at, limit, typed, |front| {
            front.map(|w| w.id) == window.as_ref().map(|w| w.id)
                && destination(cx.config, front) == destination(cx.config, window.as_ref())
        });
        let screenshot =
            pointed.picture.map(|(taken, front, picture)| self.store(cx, picture, "remark", taken, front));
        let id = self.session.remarks.len() as u32 + 1;
        let about = match (link, &pointed.element) {
            (Some((mark, _)), _) => format!(" (mark {mark})"),
            (None, Some(e)) => format!(" (pointing at {})", short(&crate::select::describe(e), 40)),
            (None, None) => String::new(),
        };
        self.session.remarks.push(Remark {
            id,
            at,
            ended: limit,
            text: text.into(),
            source,
            mark: link.map(|l| l.0),
            linked_by: link.map(|l| l.1.into()),
            window,
            pointer: pointed.pos,
            pointed: pointed.element,
            screenshot,
            sentiment: sentiment::sentiment(text),
            cues: sentiment::cues(text),
        });
        self.push(at, EventKind::Remark { id });
        let kind = if typed { "Noted" } else { "Heard" };
        cx.feedback.say(cx.now, format!("{kind}{about}: \"{}\"", short(text, 90)));
        self.save(cx);
    }
}

/// What to do instead while nothing is being listened to.
fn how_to_type(cx: &Cx) -> String {
    format!("{} types a remark", cx.config.hotkeys.note)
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
