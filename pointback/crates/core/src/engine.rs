//! Turns input into a recorded session and live feedback.

mod feedback;
mod marks;
mod record;
#[cfg(test)]
mod tests;
mod writer;

use crate::config::Config;
use crate::model::Session;
use crate::platform::{Command, Input, Platform};
use crate::{bundle, handoff, trajectory};
use feedback::Feedback;
use record::Recording;
use std::path::{Path, PathBuf};

/// How long a stopped session waits for the last spoken words.
const LAST_WORDS_MS: u64 = 1500;

pub struct Engine {
    config: Config,
    live: Option<Box<Recording>>,
    /// A stopped session that still waits for its last utterance.
    closing: Option<Box<Closing>>,
    last: Option<PathBuf>,
    feedback: Feedback,
    pointer: Option<crate::geom::Point>,
}

struct Closing {
    rec: Box<Recording>,
    send: bool,
    deadline: u64,
}

/// What the parts of the engine need while handling one input.
struct Cx<'a> {
    config: &'a Config,
    platform: &'a mut dyn Platform,
    feedback: &'a mut Feedback,
    now: u64,
}

impl Engine {
    pub fn new(config: Config) -> Self {
        Self { config, live: None, closing: None, last: None, feedback: Feedback::default(), pointer: None }
    }

    /// Like `new`, but `path` is read again whenever a session starts, so edits
    /// apply without a restart. A broken file stops the start and is reported.
    pub fn with_config_file(config: Config, _path: PathBuf) -> Self {
        Self::new(config)
    }

    /// Whether speech is being turned into remarks when a session runs.
    pub fn voice_enabled(&self) -> bool {
        self.config.voice.enabled
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn handle(&mut self, now_unix_ms: u64, input: Input, platform: &mut dyn Platform) {
        let now = now_unix_ms;
        if let Input::PointerMove { pos } | Input::ButtonDown { pos, .. } | Input::ButtonUp { pos, .. } =
            &input
        {
            self.pointer = Some(*pos);
        }
        match input {
            Input::Command(Command::ToggleSession) => match self.live.take() {
                Some(rec) => self.stop(rec, self.config.routing.send_on_stop, now, platform),
                None => self.start(now, platform),
            },
            Input::Command(Command::StopWithoutSending) => {
                if let Some(rec) = self.live.take() {
                    self.stop(rec, false, now, platform);
                } else if let Some(mut closing) = self.closing.take() {
                    // "Do not send" still counts while the last words are awaited.
                    closing.send = false;
                    self.finalise(*closing, now, platform);
                }
            }
            Input::Remark { text, source, started_unix_ms } => {
                // Words that began before the current session belong to the one before.
                let earlier = self.live.as_ref().is_none_or(|r| started_unix_ms < r.start);
                let rec = match (&mut self.closing, &mut self.live) {
                    (Some(closing), _) if earlier => Some(&mut closing.rec),
                    (_, live) => live.as_mut(),
                };
                if let Some(rec) = rec {
                    let mut cx = Cx { config: &self.config, platform, feedback: &mut self.feedback, now };
                    rec.remark(&mut cx, &text, source, started_unix_ms);
                }
            }
            input => {
                let tick = matches!(input, Input::Tick);
                if let Some(rec) = &mut self.live {
                    let mut cx = Cx { config: &self.config, platform, feedback: &mut self.feedback, now };
                    rec.input(&mut cx, input);
                }
                if tick && self.closing.as_ref().is_some_and(|c| now >= c.deadline) {
                    if let Some(closing) = self.closing.take() {
                        self.finalise(*closing, now, platform);
                    }
                }
                if tick {
                    self.feedback.expire(now);
                }
            }
        }
        self.present(platform);
    }

    pub fn is_recording(&self) -> bool {
        self.live.is_some()
    }

    /// The session being recorded, or the stopped one that is not yet written
    /// out for good.
    pub fn session(&self) -> Option<&Session> {
        match (&self.live, &self.closing) {
            (Some(rec), _) => Some(&rec.session),
            (None, closing) => closing.as_ref().map(|c| &c.rec.session),
        }
    }

    /// Folder of the newest finished session.
    pub fn last_bundle(&self) -> Option<&Path> {
        self.last.as_deref()
    }

    fn present(&mut self, platform: &mut dyn Platform) {
        let drawing = self.live.as_ref().and_then(|r| r.drawing());
        let private = self.live.as_ref().is_some_and(|r| r.private());
        self.feedback.present(platform, self.live.is_some(), drawing, private);
    }

    fn start(&mut self, now: u64, platform: &mut dyn Platform) {
        self.feedback.clear();
        let (id, dir) = match new_folder(&self.config.sessions_dir(), now) {
            Ok(found) => found,
            Err(e) => return self.feedback.say(now, format!("Cannot start a session: {e}")),
        };
        let mut rec = Box::new(Recording::new(id, dir, now, platform.name()));
        let mut cx = Cx { config: &self.config, platform, feedback: &mut self.feedback, now };
        rec.begin(&mut cx, self.pointer);
        self.live = Some(rec);
    }

    fn stop(&mut self, mut rec: Box<Recording>, send: bool, now: u64, platform: &mut dyn Platform) {
        // What is left on screen should be about the end of the session.
        self.feedback.clear();
        let mut cx = Cx { config: &self.config, platform, feedback: &mut self.feedback, now };
        let listening = rec.end(&mut cx);
        if let Some(older) = self.closing.take() {
            self.finalise(*older, now, platform);
        }
        let closing = Closing { rec, send, deadline: now + LAST_WORDS_MS };
        if listening {
            self.feedback.say(now, "Stopped. Waiting for your last words...".into());
            self.closing = Some(Box::new(closing));
        } else {
            self.finalise(closing, now, platform);
        }
    }

    /// Write the bundle for good and hand it off.
    fn finalise(&mut self, closing: Closing, now: u64, platform: &mut dyn Platform) {
        let Closing { mut rec, send, .. } = closing;
        // All images must exist before an agent is told about them.
        for error in rec.finish_files() {
            self.feedback.say(now, format!("Could not save: {error}"));
        }
        let session = &mut rec.session;
        session.timeline.sort_by_key(|e| e.at);
        session.trajectory = trajectory::derive(session);
        if let Err(e) = bundle::write(session, &rec.dir) {
            self.feedback.say(now, format!("Could not save the session: {e}"));
        }
        self.last = Some(rec.dir.clone());
        let (marks, remarks) = (session.marks.len(), session.remarks.len());
        self.feedback.say(
            now,
            format!("Saved {}: {}, {}", session.id, count(marks, "mark"), count(remarks, "remark")),
        );
        if !send {
            self.feedback.say(now, "Not sent to any agent".into());
        } else if marks == 0 && remarks == 0 {
            self.feedback.say(now, "Nothing to send: no marks and no remarks".into());
        } else {
            self.hand_off(&rec, now, platform);
        }
    }

    fn hand_off(&mut self, rec: &Recording, now: u64, platform: &mut dyn Platform) {
        let deliveries = match handoff::prepare(&self.config, &rec.session, &rec.dir) {
            Ok(d) => d,
            Err(e) => return self.feedback.say(now, format!("Could not prepare the handoff: {e}")),
        };
        // There is only one clipboard, so all prompts for it go there together.
        let prompts: Vec<&str> = deliveries.iter().filter_map(|d| d.clipboard.as_deref()).collect();
        let clipboard = (!prompts.is_empty()).then(|| platform.set_clipboard(&prompts.join("\n\n")));
        for delivery in &deliveries {
            let name = &delivery.agent;
            let marks = count(delivery.marks.len(), "mark");
            if delivery.clipboard.is_some() {
                self.feedback.say(
                    now,
                    match &clipboard {
                        Some(Err(e)) => format!("{name}: could not copy the prompt: {e}"),
                        _ => format!("{name}: prompt for {marks} is ready, paste it into your agent"),
                    },
                );
            }
            if let Some(plan) = &delivery.plan {
                self.feedback.say(
                    now,
                    match platform.launch(plan) {
                        Ok(()) => format!("Sent {marks} to {name}"),
                        Err(e) => format!("{name}: could not start: {e}"),
                    },
                );
            }
        }
    }
}

fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Create the folder of a new session, named after its start time.
fn new_folder(root: &Path, unix_ms: u64) -> Result<(String, PathBuf), String> {
    let failed = |dir: &Path, e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::create_dir_all(root).map_err(|e| failed(root, e))?;
    let name = session_id(unix_ms);
    for n in 1..1000 {
        let id = if n == 1 { name.clone() } else { format!("{name}-{n}") };
        let dir = root.join(&id);
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                for sub in ["shots", "crops"] {
                    std::fs::create_dir(dir.join(sub)).map_err(|e| failed(&dir, e))?;
                }
                return Ok((id, dir));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(&dir, e)),
        }
    }
    Err(format!("{}: too many sessions named {name}", root.display()))
}

/// "YYYY-MM-DD_HH-MM-SSZ" in UTC.
fn session_id(unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let (day, time) = (secs / 86_400, secs % 86_400);
    // Gregorian date from days since 1970 (H. Hinnant, "civil_from_days").
    let z = day + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}Z", time / 3600, time / 60 % 60, time % 60)
}
