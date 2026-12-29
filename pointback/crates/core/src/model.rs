//! The data model of one review session. Everything here is recorded fact.

use crate::geom::{Point, Rect};
use serde::{Deserialize, Serialize};

/// Milliseconds since the session started.
pub type Millis = u64;

/// Straight-alpha RGBA, row by row from the top. `rgba.len() == width * height * 4`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A captured display. `bounds` is the covered area in screen coordinates, so
/// image pixels per screen unit is `image.width / bounds.w`.
#[derive(Clone, Debug, Default)]
pub struct Screenshot {
    pub image: Image,
    pub bounds: Rect,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub pid: u32,
    /// Executable or bundle name, for example "chrome.exe" or "Google Chrome".
    pub app: String,
    pub title: String,
    pub bounds: Rect,
    /// File path of the open document, if the OS or app exposes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// Address of the shown web page, if exposed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One accessibility element.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Element {
    /// Normalised role: "button", "link", "text", "heading", "image",
    /// "textfield", "checkbox", "radio", "menuitem", "tab", "list", "listitem",
    /// "table", "row", "cell", "toolbar", "menu", "slider", "combobox", "tree",
    /// "treeitem", "document", "web", "canvas", "shape", "group", "pane",
    /// "window" or "other".
    pub role: String,
    /// Role as the OS reports it, for example "AXButton" or "UIA:Button".
    pub native_role: String,
    /// Accessibility label.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    pub bounds: Rect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_level: Option<u8>,
    /// Ancestors from the window down to the parent, as short labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// Password or other protected field. `value` must be `None` then.
    #[serde(default)]
    pub secure: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Heading {
    pub level: u8,
    pub title: String,
}

/// Where marked text sits in its document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextContext {
    pub text: String,
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    /// Chapter path from the outermost heading to the closest one.
    #[serde(default)]
    pub headings: Vec<Heading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub char_offset: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// True when the person selected the text; false when a mark covered it.
    #[serde(default)]
    pub selected: bool,
}

/// A place in an original file that matches what was marked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceRef {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headings: Vec<Heading>,
    /// The string that was found. Empty when the whole document is meant.
    pub matched: String,
    /// Diagram node or edge id (draw.io, SVG, Mermaid).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// "document", "text-match", "diagram-node" or "diagram-edge".
    pub kind: String,
    /// Number of places that matched. More than 1 means the line is a candidate.
    pub matches: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Gesture {
    Circle,
    Rectangle,
    Underline,
    StrikeThrough,
    Arrow,
    Cross,
    Check,
    Scribble,
    Line,
    #[default]
    Freehand,
    /// A mark-mode click without a drag.
    Point,
    /// The person selected text in the application.
    Selection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reaction {
    Up,
    Down,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    /// Starts at 1.
    pub id: u32,
    pub at: Millis,
    pub ended: Millis,
    pub gesture: Gesture,
    /// Drawn by moving the pointer without a button or mark key.
    #[serde(default)]
    pub passive: bool,
    pub strokes: Vec<Vec<Point>>,
    pub bounds: Rect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInfo>,
    pub elements: Vec<Element>,
    /// Arrow start and end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Element>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Element>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextContext>,
    #[serde(default)]
    pub sources: Vec<SourceRef>,
    /// Screenshot id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<u32>,
    /// Bundle-relative path of the cut-out image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<String>,
    /// Set when the person took the mark back. The mark stays in the record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdrawn_at: Option<Millis>,
    #[serde(default)]
    pub reactions: Vec<(Millis, Reaction)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemarkSource {
    #[default]
    Typed,
    Voice,
}

/// Word-list sentiment. The matched words are the whole evidence.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sentiment {
    pub score: i32,
    /// "positive", "negative", "mixed" or "none".
    pub label: String,
    pub positive: Vec<String>,
    pub negative: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CueKind {
    /// "actually", "scrap that", "or rather".
    SelfCorrection,
    /// "maybe", "what if".
    Tentative,
    /// "extremely important", "must", "never".
    Emphasis,
    Question,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub kind: CueKind,
    pub phrase: String,
}

/// Something the person said or typed, in their words.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Remark {
    /// Starts at 1.
    pub id: u32,
    pub at: Millis,
    pub ended: Millis,
    pub text: String,
    pub source: RemarkSource,
    /// Mark this remark is linked to by time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<u32>,
    /// "during" or "after": the timing rule that linked it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInfo>,
    /// Where the pointer was when the remark began, and what was under it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointed: Option<Element>,
    /// Screenshot that shows the screen at that moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<u32>,
    #[serde(default)]
    pub sentiment: Sentiment,
    #[serde(default)]
    pub cues: Vec<Cue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShotRecord {
    /// Starts at 1.
    pub id: u32,
    pub at: Millis,
    /// Bundle-relative path of the clean image.
    pub file: String,
    /// Bundle-relative path of the image with marks drawn on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotated: Option<String>,
    /// "start", "click", "window", "scroll", "mark", "manual" or "stop".
    pub reason: String,
    pub window_title: String,
    /// The window the picture was taken for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInfo>,
    pub bounds: Rect,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum EventKind {
    SessionStart,
    SessionStop,
    Window { app: String, title: String, document: Option<String>, url: Option<String> },
    Click { pos: Point, button: u8, element: Option<Box<Element>> },
    Drag { from: Point, to: Point, button: u8 },
    /// Sampled pointer path: (time, x, y).
    Pointer { samples: Vec<(Millis, f64, f64)> },
    Scroll {
        pos: Point,
        dx: f64,
        dy: f64,
        /// When the last scrolling of this run was, if later than the event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<Millis>,
    },
    /// A key combination with a modifier, such as "ctrl+s".
    Shortcut { combo: String },
    /// Keys were typed. Their content is never recorded.
    Typing {
        keys: u32,
        /// When the last key of this run was, if later than the event.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<Millis>,
    },
    Mark { id: u32 },
    Remark { id: u32 },
    Withdraw { mark: u32 },
    Reaction { mark: u32, value: Reaction },
    Screenshot { id: u32 },
}

/// The `app` of the window event that stands for a private app: only that there
/// was a gap, nothing about the app.
pub const PRIVATE_APP: &str = "(private app)";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub at: Millis,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Revisit {
    /// Human-readable element, for example "button 'Save'".
    pub element: String,
    pub marks: Vec<u32>,
    pub at: Vec<Millis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimedCue {
    pub remark: u32,
    pub at: Millis,
    pub kind: CueKind,
    pub phrase: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pause {
    pub at: Millis,
    pub duration: Millis,
}

/// Facts about how the session developed over time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trajectory {
    /// Elements the person marked more than once.
    pub revisits: Vec<Revisit>,
    pub withdrawn: Vec<u32>,
    pub cues: Vec<TimedCue>,
    /// Gaps without any activity. Time in a private app is not one: what
    /// happened there is not known.
    pub pauses: Vec<Pause>,
    /// Window titles in the order visited, without immediate repeats.
    pub window_sequence: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Session {
    /// Bundle format version. Currently 1.
    pub version: u32,
    /// For example "2026-12-29_14-03-22Z".
    pub id: String,
    pub started_unix_ms: u64,
    pub duration: Millis,
    /// "windows", "macos" or "fake".
    pub platform: String,
    pub marks: Vec<Mark>,
    pub remarks: Vec<Remark>,
    pub screenshots: Vec<ShotRecord>,
    pub trajectory: Trajectory,
    /// Stored in `timeline.jsonl`, not in `session.json`.
    #[serde(skip)]
    pub timeline: Vec<TimelineEvent>,
}
