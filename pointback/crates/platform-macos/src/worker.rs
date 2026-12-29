//! The thread that owns the engine and the platform. The main thread sends it
//! messages; it sends UI work back to the main queue.

use crate::ax::Ax;
use crate::overlay::{self, Frame};
use crate::speech::{self, Speech};
use crate::utterance::Utterance;
use crate::{agent, capture, screen, tap, ui};
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSApplication;
use pointback_core::config::Config;
use pointback_core::engine::Engine;
use pointback_core::geom::{Point, Rect};
use pointback_core::handoff::LaunchPlan;
use pointback_core::model::{Element, RemarkSource, Screenshot, TextContext, WindowInfo};
use pointback_core::platform::{Command, Input, Platform, Scene};
use pointback_core::render::{self, Font};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TICK: Duration = Duration::from_millis(100);
/// Shortest time between two overlay pictures.
const FRAME: Duration = Duration::from_millis(33);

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
    Quit,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub struct MacPlatform {
    own_pid: i32,
    ax: Ax,
    speech: Speech,
    tx: Sender<Msg>,
    font: Option<Font>,
    scene: Scene,
    dirty: bool,
    drawn: Instant,
}

impl MacPlatform {
    pub fn new(tx: Sender<Msg>) -> Self {
        let own_pid = std::process::id() as i32;
        let heard = tx.clone();
        let speech = Speech::new(
            move |u| drop(heard.send(Msg::Spoken(u))),
            |problem| {
                eprintln!("pointback: {problem}");
                ui::show_problem(problem);
            },
        );
        Self {
            own_pid,
            ax: Ax::new(own_pid),
            speech,
            tx,
            font: Font::system(),
            scene: Scene::default(),
            dirty: false,
            drawn: Instant::now(),
        }
    }

    /// Put the current scene on the screen.
    pub fn draw(&mut self) {
        self.dirty = false;
        self.drawn = Instant::now();
        let s = &self.scene;
        if !s.recording && s.strokes.is_empty() && s.highlights.is_empty() && s.hud.is_empty() {
            ui::on_main(|_| overlay::hide());
            return;
        }
        let frames: Vec<Frame> = screen::displays()
            .into_iter()
            .map(|d| {
                let mut image = render::overlay(&self.scene, d.bounds, d.scale, self.font.as_ref());
                premultiply(&mut image.rgba);
                Frame { bounds: d.bounds, image }
            })
            .collect();
        ui::on_main(move |mtm| overlay::show(mtm, &frames));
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

fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha != 255 {
            pixel[..3].iter_mut().for_each(|c| *c = ((u16::from(*c) * alpha + 127) / 255) as u8);
        }
    }
}

impl Platform for MacPlatform {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn active_window(&mut self) -> Option<WindowInfo> {
        let win = screen::front_window(self.own_pid)?;
        let (title, document, url) = self.ax.window_details(&win);
        Some(WindowInfo {
            id: u64::from(win.id),
            pid: win.pid as u32,
            app: win.owner,
            title: title.unwrap_or(win.name),
            bounds: win.bounds,
            document,
            url,
        })
    }

    fn capture(&mut self, around: Point) -> Result<Screenshot, String> {
        let display = screen::display_at(around).ok_or("no display")?;
        let image = capture::display(display.id, self.own_pid)?;
        Ok(Screenshot { image, bounds: display.bounds })
    }

    fn element_at(&mut self, p: Point) -> Option<Element> {
        self.ax.element_at(p)
    }

    fn elements_in(&mut self, area: Rect) -> Vec<Element> {
        self.ax.elements_in(area)
    }

    fn text_in(&mut self, area: Rect) -> Option<TextContext> {
        let mut context = self.ax.text_in(area)?;
        context.document = self.active_window().and_then(|w| w.document.or(w.url));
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
    recording: bool,
}

impl Worker {
    fn feed(&mut self, at: u64, input: Input) {
        let (engine, platform) = (&mut self.engine, &mut self.platform);
        // A bug in one step must not end the recording of the rest.
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.handle(at, input, platform);
            engine.is_recording()
        }));
        match done {
            Ok(recording) if recording != self.recording => {
                self.recording = recording;
                tap::RECORDING.store(recording, Ordering::Relaxed);
                ui::on_main(move |mtm| ui::set_recording(mtm, recording));
            }
            Ok(_) => {}
            Err(_) => eprintln!("pointback: internal error while handling input"),
        }
    }

    fn remark(&mut self, text: String, source: RemarkSource, started_unix_ms: u64) {
        self.feed(now_ms(), Input::Remark { text, source, started_unix_ms });
    }

    /// Words still in the recognizer or the note box belong to this session,
    /// so hand them over before the command that ends it.
    fn flush(&mut self) {
        for u in self.platform.speech.stop() {
            self.remark(u.text, RemarkSource::Voice, u.started_unix_ms);
        }
        let (tx, rx) = channel();
        ui::on_main(move |_| drop(tx.send(ui::take_note())));
        if let Ok(Some((text, started))) = rx.recv_timeout(Duration::from_millis(500)) {
            self.remark(text, RemarkSource::Typed, started);
        }
    }

    /// False when the app should end.
    fn take(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Input { at, input } => {
                let stops = matches!(input, Input::Command(Command::ToggleSession | Command::StopWithoutSending));
                if stops && self.recording {
                    self.flush();
                }
                self.feed(at, input);
            }
            Msg::Spoken(u) => self.remark(u.text, RemarkSource::Voice, u.started_unix_ms),
            Msg::Note { text, started } => self.remark(text, RemarkSource::Typed, started),
            Msg::Quit => {
                if self.recording {
                    self.flush();
                    self.feed(now_ms(), Input::Command(Command::StopWithoutSending));
                }
                return false;
            }
        }
        true
    }
}

pub fn run(config: Config, rx: Receiver<Msg>, tx: Sender<Msg>) {
    // However this thread ends, the tap must stop taking drags and the app must
    // not stay in the menu bar doing nothing.
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            tap::RECORDING.store(false, Ordering::Relaxed);
            ui::on_main(|mtm| NSApplication::sharedApplication(mtm).terminate(None));
        }
    }
    let _leave = Leave;
    let mut worker = Worker { engine: Engine::new(config), platform: MacPlatform::new(tx), recording: false };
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
