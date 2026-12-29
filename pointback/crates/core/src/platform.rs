//! The seam between the engine and an operating system.
//!
//! The engine runs on one worker thread and calls a `Platform` from there.
//! A backend whose UI must run on the main thread forwards `present`,
//! `open_note` and similar calls to it.

use crate::geom::{Point, Rect};
use crate::handoff::LaunchPlan;
use crate::model::{Element, RemarkSource, Screenshot, TextContext, WindowInfo};

/// Input that a backend sends to the engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    PointerMove { pos: Point },
    /// `button`: 0 left, 1 right, 2 middle. `mark` is true when the mark
    /// modifier was held at button down; the backend then hides the whole drag
    /// from the application below and sends the same flag with the moves' end.
    ButtonDown { pos: Point, button: u8, mark: bool },
    ButtonUp { pos: Point, button: u8, mark: bool },
    /// In wheel notches; positive is down and to the right.
    Scroll { pos: Point, dx: f64, dy: f64 },
    /// A key pressed together with ctrl, alt or meta, such as "ctrl+s", with
    /// modifiers in the order ctrl, alt, shift, meta. Combinations that type a
    /// character (AltGr, Option on a Mac) are `Typed`.
    Shortcut { combo: String },
    /// A key without those modifiers. Its content must never be passed on.
    Typed,
    Command(Command),
    /// Finished text from the note box or speech recognition.
    Remark { text: String, source: RemarkSource, started_unix_ms: u64 },
    /// Something the person should know that happened outside a call, such as
    /// speech recognition stopping. Shown in the HUD.
    Notice { text: String },
    /// Sent about every 100 ms.
    Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start a session, or stop it and hand it off.
    ToggleSession,
    /// Stop and keep the bundle without sending it anywhere.
    StopWithoutSending,
    /// Take back the newest mark that is not yet taken back.
    Undo,
    ThumbsUp,
    ThumbsDown,
    Note,
    Snapshot,
    /// Turn listening on or off until the app quits.
    ToggleVoice,
    /// Hand off the newest finished session.
    SendLast,
}

/// What the overlay shows. Coordinates are screen coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// Show the recording frame and badge.
    pub recording: bool,
    pub strokes: Vec<Vec<Point>>,
    pub highlights: Vec<Highlight>,
    /// Short lines that say what was just added to the context.
    pub hud: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Highlight {
    pub rect: Rect,
    pub label: String,
    /// True while the gesture is still being drawn.
    pub preview: bool,
}

pub trait Platform {
    /// "windows", "macos" or "fake".
    fn name(&self) -> &'static str;

    /// The foreground window, never one of Pointback's own.
    fn active_window(&mut self) -> Option<WindowInfo>;

    /// The window under `p`, which is not always the foreground window.
    fn window_at(&mut self, _p: Point) -> Option<WindowInfo> {
        self.active_window()
    }

    /// Screen units per logical pixel on the display at `p`: the DPI factor on
    /// Windows, 1 on macOS. Gesture size limits are in logical pixels.
    fn ui_scale(&mut self, _p: Point) -> f64 {
        1.0
    }

    /// The apps that must not show in a screenshot, as `capture.exclude_apps`
    /// names them. Called before a session's first picture. A backend that
    /// reads the config for this itself need not do anything.
    fn exclude_from_capture(&mut self, _apps: &[String]) {}

    /// Capture the display that contains `around`, without Pointback's overlay.
    fn capture(&mut self, around: Point) -> Result<Screenshot, String>;

    fn element_at(&mut self, p: Point) -> Option<Element>;

    /// Accessibility elements that intersect `area`, in the window under the
    /// area's centre, in document order, containers included.
    fn elements_in(&mut self, area: Rect) -> Vec<Element>;

    /// Text covered by `area`, with its place in the document.
    fn text_in(&mut self, area: Rect) -> Option<TextContext>;

    /// The application's current text selection.
    fn selected_text(&mut self) -> Option<TextContext>;

    fn present(&mut self, scene: &Scene);

    /// Show the note box. Its text returns as `Input::Remark`.
    fn open_note(&mut self);

    fn set_clipboard(&mut self, text: &str) -> Result<(), String>;

    /// Turn speech recognition on or off. Results return as `Input::Remark`.
    fn set_listening(&mut self, on: bool, language: &str) -> Result<(), String>;

    /// Start an agent as the plan says.
    fn launch(&mut self, plan: &LaunchPlan) -> Result<(), String>;
}
