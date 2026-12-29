//! The thread that owns the engine and the platform. The main thread sends it
//! messages; it sends UI work back to the main queue.

use crate::ax::Ax;
use crate::helpers::{newest_session, premultiply};
use crate::input::will_record;
use crate::overlay::{self, Frame};
use crate::screen::Win;
use crate::shot::{self, Backup};
use crate::speech::{self, Speech};
use crate::utterance::Utterance;
use crate::{agent, capture, perms, screen, tap, ui};
use objc2::rc::autoreleasepool;
use pointback_core::config::Config;
use pointback_core::engine::Engine;
use pointback_core::geom::{Point, Rect};
use pointback_core::handoff::LaunchPlan;
use pointback_core::model::{Element, RemarkSource, Screenshot, TextContext, WindowInfo};
use pointback_core::platform::{Command, Input, Platform, Scene};
use pointback_core::render::{self, Font};
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, SendError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TICK: Duration = Duration::from_millis(100);
/// Shortest time between two overlay pictures.
const FRAME: Duration = Duration::from_millis(33);

/// Set when the worker has saved everything and the app may end.
pub static DONE: AtomicBool = AtomicBool::new(false);

pub enum Msg {
    /// `at` is when the event happened, in Unix milliseconds.
    Input {
        at: u64,
        input: Input,
    },
    Spoken(Utterance),
    Note {
        text: String,
        started: u64,
    },
    /// Show a folder in the Finder.
    Open(Folder),
    Quit,
}

pub enum Folder {
    Sessions,
    LastSession,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub struct MacPlatform {
    own_pid: i32,
    /// Apps that must not show in a screenshot.
    exclude: Vec<String>,
    backup: Backup,
    ax: Ax,
    speech: Speech,
    tx: Sender<Msg>,
    font: Option<Font>,
    scene: Scene,
    dirty: bool,
    drawn: Instant,
    /// The displays the overlay is on; `None` while it is hidden.
    shown_on: Option<Vec<screen::Display>>,
}

impl MacPlatform {
    pub fn new(tx: Sender<Msg>) -> Self {
        let own_pid = std::process::id() as i32;
        let heard = tx.clone();
        let failed = tx.clone();
        let speech = Speech::new(
            move |u| drop(heard.send(Msg::Spoken(u))),
            move |text| {
                eprintln!("pointback: {text}");
                let _ = failed.send(Msg::Input { at: now_ms(), input: Input::Notice { text } });
            },
        );
        Self {
            own_pid,
            // Until the engine says what the config names.
            exclude: Config::default().capture.exclude_apps,
            backup: Backup::default(),
            ax: Ax::new(own_pid),
            speech,
            tx,
            font: Font::system(),
            scene: Scene::default(),
            dirty: false,
            drawn: Instant::now(),
            shown_on: None,
        }
    }

    /// Put the current scene on the screen.
    pub fn draw(&mut self) {
        self.dirty = false;
        self.drawn = Instant::now();
        let s = &self.scene;
        if !s.recording && s.strokes.is_empty() && s.highlights.is_empty() && s.hud.is_empty() {
            self.shown_on = None;
            overlay::present(Vec::new());
            return;
        }
        let displays = screen::displays();
        let frames: Vec<Frame> = displays
            .iter()
            .map(|d| {
                let mut image = render::overlay(&self.scene, d.bounds, d.scale, self.font.as_ref());
                premultiply(&mut image.rgba);
                Frame { bounds: d.bounds, image }
            })
            .collect();
        self.shown_on = Some(displays);
        overlay::present(frames);
    }

    /// Draw again when a display was added, removed or moved: a picture that
    /// does not change would stay as it was.
    fn check_displays(&mut self) {
        if self.shown_on.as_ref().is_some_and(|shown| *shown != screen::displays()) {
            self.dirty = true;
        }
    }

    fn info(&mut self, win: Win, or_focused: bool) -> WindowInfo {
        let (title, document, url) = self.ax.window_details(&win, or_focused);
        WindowInfo {
            id: u64::from(win.id),
            pid: win.pid as u32,
            app: win.owner,
            title: title.unwrap_or(win.name),
            bounds: win.bounds,
            document,
            url,
        }
    }

    /// Why ScreenCaptureKit did not take the latest picture.
    pub fn capture_note(&self) -> Option<&str> {
        self.backup.why()
    }

    /// How long the worker may sleep, at most `limit`.
    fn wait(&self, limit: Duration) -> Duration {
        if self.dirty {
            limit.min(FRAME.saturating_sub(self.drawn.elapsed()))
        } else {
            limit
        }
    }
}

impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn active_window(&mut self) -> Option<WindowInfo> {
        let win = screen::front_window(self.own_pid)?;
        Some(self.info(win, true))
    }

    fn window_at(&mut self, p: Point) -> Option<WindowInfo> {
        let win = screen::window_at(p, self.own_pid)?;
        let front = screen::front_window(self.own_pid).is_some_and(|front| front.id == win.id);
        Some(self.info(win, front))
    }

    fn exclude_from_capture(&mut self, apps: &[String]) {
        self.exclude = apps.to_vec();
    }

    fn capture(&mut self, around: Point) -> Result<Screenshot, String> {
        let display = screen::display_at(around).ok_or("no display")?;
        // Without it neither way shows the windows.
        if !capture::allowed() {
            return Err("Screen Recording permission is missing".into());
        }
        let (own_pid, exclude) = (self.own_pid, self.exclude.as_slice());
        let before = self.backup.why().map(str::to_string);
        let mut hidden = false;
        let image = self.backup.take(
            Instant::now(),
            || capture::display(display.id, own_pid, exclude),
            || screen::private_app(exclude),
            || {
                hidden = true;
                let command = Process::new("/usr/sbin/screencapture");
                let number = screen::number(display.id);
                overlay::without(|| shot::screencapture(command, number, display.bounds, shot::LIMIT))
            },
        );
        // Show the overlay again.
        self.dirty |= hidden;
        if let Some(why) = self.backup.why().filter(|&why| before.as_deref() != Some(why)) {
            eprintln!("pointback: {why}; turning to /usr/sbin/screencapture");
        }
        Ok(Screenshot { image: image?, bounds: display.bounds })
    }

    fn element_at(&mut self, p: Point) -> Option<Element> {
        self.ax.element_at(p)
    }

    fn elements_in(&mut self, area: Rect) -> Vec<Element> {
        self.ax.elements_in(area)
    }

    fn text_in(&mut self, area: Rect) -> Option<TextContext> {
        let mut context = self.ax.text_in(area)?;
        context.document = self.window_at(area.center()).and_then(|w| w.document.or(w.url));
        Some(context)
    }

    fn selected_text(&mut self) -> Option<TextContext> {
        let mut context = self.ax.selected_text()?;
        context.document = self.active_window().and_then(|w| w.document.or(w.url));
        Some(context)
    }

    fn present(&mut self, scene: &Scene) {
        if *scene != self.scene {
            self.scene = scene.clone();
            self.dirty = true;
        }
    }

    fn open_note(&mut self) {
        ui::on_main(ui::open_note);
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        crate::set_clipboard(text)
    }

    fn set_listening(&mut self, on: bool, language: &str) -> Result<(), String> {
        if on {
            speech::check()?;
            self.speech.start(language);
        } else {
            for utterance in self.speech.stop() {
                let _ = self.tx.send(Msg::Spoken(utterance));
            }
        }
        Ok(())
    }

    fn launch(&mut self, plan: &LaunchPlan) -> Result<(), String> {
        agent::launch(plan)
    }
}

struct Worker {
    engine: Engine,
    platform: MacPlatform,
    /// What the tap and the menu were last told.
    recording: bool,
    voice: bool,
}

impl Worker {
    fn feed(&mut self, at: u64, input: Input) {
        self.handle(at, input);
        self.sync();
    }

    fn handle(&mut self, at: u64, input: Input) {
        let (engine, platform) = (&mut self.engine, &mut self.platform);
        // A bug in one step must not end the recording of the rest.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.handle(at, input, platform)));
        if done.is_err() {
            eprintln!("pointback: internal error while handling input");
        }
    }

    /// Tell the tap and the menu what the engine now does.
    fn sync(&mut self) {
        let recording = self.engine.is_recording();
        // Stored every time: `take` sets it ahead of a start or stop that may
        // not happen.
        tap::RECORDING.store(recording, Ordering::Relaxed);
        let voice = self.engine.voice_enabled();
        if (recording, voice) == (self.recording, self.voice) {
            return;
        }
        let started = recording && !self.recording;
        (self.recording, self.voice) = (recording, voice);
        self.show_state();
        if started {
            self.after_start();
        }
    }

    fn show_state(&self) {
        let (recording, voice) = (self.recording, self.voice);
        let config = self.engine.config();
        let (hotkey, send) = (config.hotkeys.toggle.clone(), config.routing.send_on_stop);
        ui::on_main(move |mtm| ui::show_state(mtm, recording, voice, &hotkey, send));
    }

    fn after_start(&mut self) {
        // The start may have read a changed config file.
        let config = self.engine.config().clone();
        ui::on_main(move |_| tap::reconfigure(config));
        let missing = perms::check().missing();
        if !missing.is_empty() {
            let text = format!("Missing permission: {}. See Permissions help in the menu", missing.join(", "));
            self.feed(now_ms(), Input::Notice { text });
        }
    }

    /// Words change neither recording nor voice, and `flush` must not undo what
    /// `take` just told the tap, so nothing is synced.
    fn remark(&mut self, text: String, source: RemarkSource, started_unix_ms: u64) {
        self.handle(now_ms(), Input::Remark { text, source, started_unix_ms });
    }

    /// Words still in the recognizer or the note box belong to this session,
    /// so hand them over before the command that ends it.
    fn flush(&mut self) {
        for u in self.platform.speech.stop() {
            self.remark(u.text, RemarkSource::Voice, u.started_unix_ms);
        }
        let (tx, rx) = channel();
        ui::on_main(move |_| {
            // The worker gave up waiting: the words stay in the box.
            if let Err(SendError(Some((text, _)))) = tx.send(ui::take_note()) {
                ui::put_back_note(&text);
            }
        });
        if let Ok(Some((text, started))) = rx.recv_timeout(Duration::from_secs(5)) {
            self.remark(text, RemarkSource::Typed, started);
        }
    }

    fn open(&mut self, folder: Folder) {
        let root = self.engine.config().sessions_dir();
        let dir = match folder {
            Folder::Sessions => {
                let _ = std::fs::create_dir_all(&root);
                Some(root)
            }
            Folder::LastSession => self.engine.last_bundle().map(Path::to_path_buf).or_else(|| newest_session(&root)),
        };
        match dir {
            Some(dir) => ui::on_main(move |_| ui::open_path(&dir)),
            None => ui::show_problem("There is no session yet.".into()),
        }
    }

    /// False when the app should end.
    fn take(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Input { at, input } => {
                // Take or leave drags from now on, not only once the engine is
                // done.
                if let Some(next) = will_record(&input, self.recording) {
                    tap::RECORDING.store(next, Ordering::Relaxed);
                    if self.recording {
                        self.flush();
                    }
                }
                self.feed(at, input);
            }
            Msg::Spoken(u) => self.remark(u.text, RemarkSource::Voice, u.started_unix_ms),
            Msg::Note { text, started } => self.remark(text, RemarkSource::Typed, started),
            Msg::Open(folder) => self.open(folder),
            Msg::Quit => {
                if self.recording {
                    tap::RECORDING.store(false, Ordering::Relaxed);
                    self.flush();
                    self.feed(now_ms(), Input::Command(Command::StopWithoutSending));
                }
                // A stopped session may still wait for its last words; end
                // that wait so that it is written out and handed off.
                if self.engine.session().is_some() {
                    self.feed(now_ms() + 60_000, Input::Tick);
                }
                return false;
            }
        }
        true
    }
}

pub fn run(config: Config, config_path: PathBuf, rx: Receiver<Msg>, tx: Sender<Msg>) {
    // However this thread ends, the tap must stop taking drags and the app must
    // not stay in the menu bar doing nothing.
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            tap::RECORDING.store(false, Ordering::Relaxed);
            DONE.store(true, Ordering::Relaxed);
            ui::on_main(ui::end_app);
        }
    }
    let _leave = Leave;
    let engine = Engine::with_config_file(config, config_path);
    let voice = engine.voice_enabled();
    let mut worker = Worker { engine, platform: MacPlatform::new(tx), recording: false, voice };
    worker.show_state();
    let mut ticked = Instant::now();
    let mut tried_tap = Instant::now();
    let mut running = true;
    while running {
        let first = rx.recv_timeout(worker.platform.wait(TICK.saturating_sub(ticked.elapsed())));
        autoreleasepool(|_| {
            for msg in first.into_iter().chain(rx.try_iter().take(256)) {
                running = worker.take(msg);
                if !running {
                    return;
                }
            }
            if ticked.elapsed() >= TICK {
                ticked = Instant::now();
                worker.feed(now_ms(), Input::Tick);
                worker.platform.check_displays();
            }
            if worker.platform.dirty && worker.platform.drawn.elapsed() >= FRAME {
                let platform = &mut worker.platform;
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| platform.draw())).is_err() {
                    eprintln!("pointback: internal error while drawing the overlay");
                }
            }
        });
        // Accessibility may be granted while the app runs.
        if !tap::INSTALLED.load(Ordering::Relaxed) && tried_tap.elapsed() >= Duration::from_secs(2) {
            tried_tap = Instant::now();
            ui::on_main(|_| tap::ensure());
        }
    }
}
