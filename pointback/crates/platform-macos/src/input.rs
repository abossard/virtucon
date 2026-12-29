//! Turns event-tap events into engine input and decides which events the app
//! below does not get to see. No OS calls, so it is tested on every platform.

use pointback_core::config::{Chord, Config};
use pointback_core::geom::Point;
use pointback_core::platform::{Command, Input};
use std::collections::HashSet;

/// Smallest gap between two forwarded pointer moves.
const MOVE_GAP_MS: u64 = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Mods {
    fn matches(self, c: &Chord) -> bool {
        (self.ctrl, self.alt, self.shift, self.meta) == (c.ctrl, c.alt, c.shift, c.meta)
    }
}

/// `button`: 0 left, 1 right, 2 middle. Drags arrive as `Move`.
#[derive(Clone, Copy, Debug)]
pub enum Raw {
    Move {
        pos: Point,
    },
    Down {
        pos: Point,
        button: u8,
        mods: Mods,
    },
    Up {
        pos: Point,
        button: u8,
    },
    Scroll {
        pos: Point,
        dx: f64,
        dy: f64,
    },
    /// `ch` is the layout's character without modifiers; only needed with ctrl, alt or meta.
    KeyDown {
        code: u16,
        ch: Option<char>,
        mods: Mods,
        repeat: bool,
    },
    KeyUp {
        code: u16,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Context {
    pub recording: bool,
    /// The pointer is over one of Pointback's own windows or its menu is open.
    pub own_ui: bool,
    /// Keys go to one of Pointback's own windows.
    pub own_keys: bool,
    pub now_ms: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    /// The application below must not receive the event.
    pub swallow: bool,
    pub input: Option<Input>,
}

impl Verdict {
    fn pass(input: Option<Input>) -> Self {
        Self { swallow: false, input }
    }
    fn eat(input: Option<Input>) -> Self {
        Self { swallow: true, input }
    }
}

/// What recording will be once the engine has handled `input`, if that changes
/// it. A start takes seconds and a stop can too, and drags made meanwhile
/// belong to what the person just asked for.
pub fn will_record(input: &Input, recording: bool) -> Option<bool> {
    match input {
        Input::Command(Command::ToggleSession) => Some(!recording),
        Input::Command(Command::StopWithoutSending) => recording.then_some(false),
        _ => None,
    }
}

pub struct Translator {
    hotkeys: Vec<(Chord, Command)>,
    mark: Chord,
    /// Last position of a swallowed mark drag in progress.
    marking: Option<Point>,
    /// Buttons whose press the engine was told about.
    down: [bool; 3],
    /// Keys whose press was swallowed, so the release is swallowed too.
    eaten_keys: HashSet<u16>,
    last_move: u64,
}

impl Translator {
    pub fn new(config: &Config) -> Self {
        let mut translator = Self {
            hotkeys: Vec::new(),
            mark: Chord::default(),
            marking: None,
            down: [false; 3],
            eaten_keys: HashSet::new(),
            last_move: 0,
        };
        translator.configure(config);
        translator
    }

    /// Take over the hotkeys and the mark modifier, keeping what is held down.
    pub fn configure(&mut self, config: &Config) {
        let h = &config.hotkeys;
        let hotkeys = [
            (&h.toggle, Command::ToggleSession),
            (&h.stop_without_sending, Command::StopWithoutSending),
            (&h.undo, Command::Undo),
            (&h.note, Command::Note),
            (&h.thumbs_up, Command::ThumbsUp),
            (&h.thumbs_down, Command::ThumbsDown),
            (&h.snapshot, Command::Snapshot),
        ];
        self.hotkeys = hotkeys.into_iter().filter_map(|(t, c)| Some((Chord::parse(t).ok()?, c))).collect();
        self.mark = Chord::parse(&config.capture.mark_modifier).unwrap_or(Chord {
            ctrl: true,
            shift: true,
            ..Chord::default()
        });
    }

    pub fn handle(&mut self, raw: Raw, cx: Context) -> Verdict {
        match raw {
            Raw::Move { pos } => {
                let marking = self.marking.is_some();
                if marking {
                    self.marking = Some(pos);
                }
                let wanted = marking || self.down[0] || (cx.recording && !cx.own_ui);
                let input = (wanted && cx.now_ms.saturating_sub(self.last_move) >= MOVE_GAP_MS).then(|| {
                    self.last_move = cx.now_ms;
                    Input::PointerMove { pos }
                });
                Verdict { swallow: marking, input }
            }
            Raw::Down { pos, button, mods } => {
                let b = usize::from(button.min(2));
                let forward = cx.recording && !cx.own_ui;
                let mark = forward && b == 0 && mods.matches(&self.mark);
                if b == 0 {
                    self.marking = mark.then_some(pos);
                }
                self.down[b] = forward;
                let input = forward.then_some(Input::ButtonDown { pos, button, mark });
                Verdict { swallow: mark, input }
            }
            Raw::Up { pos, button } => {
                let b = usize::from(button.min(2));
                let mark = b == 0 && self.marking.take().is_some();
                let input = std::mem::take(&mut self.down[b]).then_some(Input::ButtonUp { pos, button, mark });
                Verdict { swallow: mark, input }
            }
            Raw::Scroll { pos, dx, dy } => {
                let wanted = cx.recording && !cx.own_ui;
                Verdict::pass(wanted.then_some(Input::Scroll { pos, dx, dy }))
            }
            Raw::KeyDown { code, ch, mods, repeat } => self.key(code, ch, mods, repeat, cx),
            Raw::KeyUp { code } => Verdict { swallow: self.eaten_keys.remove(&code), input: None },
        }
    }

    fn key(&mut self, code: u16, ch: Option<char>, mods: Mods, repeat: bool, cx: Context) -> Verdict {
        let name = key_name(code, ch);
        if let Some(name) = &name {
            let hotkey = self.hotkeys.iter().find(|(c, _)| c.key == *name && mods.matches(c));
            if let Some((_, command)) = hotkey {
                let command = *command;
                self.eaten_keys.insert(code);
                return Verdict::eat((!repeat).then_some(Input::Command(command)));
            }
        }
        if !cx.recording || cx.own_keys || repeat {
            return Verdict::default();
        }
        // Option alone types characters ("@", "{", accents), so a printable key
        // with it counts as typing and its identity is not passed on.
        let printable = name.as_deref().is_none_or(|n| n.chars().count() == 1 || n == "space");
        let shortcut = mods.ctrl || mods.meta || (mods.alt && !printable);
        let input = match (shortcut, name) {
            (true, Some(name)) => {
                let mut combo = String::new();
                for (held, label) in
                    [(mods.ctrl, "ctrl+"), (mods.alt, "alt+"), (mods.shift, "shift+"), (mods.meta, "meta+")]
                {
                    if held {
                        combo.push_str(label);
                    }
                }
                combo.push_str(&name);
                Input::Shortcut { combo }
            }
            _ => Input::Typed,
        };
        Verdict::pass(Some(input))
    }

    pub fn is_marking(&self) -> bool {
        self.marking.is_some()
    }

    /// Call after events may have been lost. Ends a mark drag whose release
    /// never arrived.
    pub fn resync(&mut self, left_pressed: bool) -> Option<Input> {
        if left_pressed {
            return None;
        }
        let pos = self.marking.take()?;
        std::mem::take(&mut self.down[0]).then_some(Input::ButtonUp { pos, button: 0, mark: true })
    }
}

/// Name of a key as `Chord` spells it. `ch` follows the keyboard layout; the
/// virtual key code (ANSI positions) is the fallback.
pub fn key_name(code: u16, ch: Option<char>) -> Option<String> {
    if let Some(c) = ch.filter(char::is_ascii_alphanumeric) {
        return Some(c.to_ascii_lowercase().to_string());
    }
    let name = match code {
        0 => "a",
        1 => "s",
        2 => "d",
        3 => "f",
        4 => "h",
        5 => "g",
        6 => "z",
        7 => "x",
        8 => "c",
        9 => "v",
        11 => "b",
        12 => "q",
        13 => "w",
        14 => "e",
        15 => "r",
        16 => "y",
        17 => "t",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "=",
        25 => "9",
        26 => "7",
        27 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "o",
        32 => "u",
        33 => "[",
        34 => "i",
        35 => "p",
        36 | 76 => "enter",
        37 => "l",
        38 => "j",
        39 => "'",
        40 => "k",
        41 => ";",
        42 => "\\",
        43 => ",",
        44 => "/",
        45 => "n",
        46 => "m",
        47 => ".",
        48 => "tab",
        49 => "space",
        50 => "`",
        51 => "backspace",
        53 => "escape",
        96 => "f5",
        97 => "f6",
        98 => "f7",
        99 => "f3",
        100 => "f8",
        101 => "f9",
        103 => "f11",
        109 => "f10",
        111 => "f12",
        115 => "home",
        116 => "pageup",
        117 => "delete",
        118 => "f4",
        119 => "end",
        120 => "f2",
        121 => "pagedown",
        122 => "f1",
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        _ => return None,
    };
    Some(name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REC: Context = Context { recording: true, own_ui: false, own_keys: false, now_ms: 1000 };
    const MARK: Mods = Mods { ctrl: true, shift: true, alt: false, meta: false };
    const ALL: Mods = Mods { ctrl: true, shift: true, alt: true, meta: false };

    fn translator() -> Translator {
        Translator::new(&Config::default())
    }

    fn at(x: f64) -> Point {
        Point::new(x, x)
    }

    fn down(button: u8, mods: Mods) -> Raw {
        Raw::Down { pos: at(1.0), button, mods }
    }

    fn key(code: u16, mods: Mods) -> Raw {
        Raw::KeyDown { code, ch: None, mods, repeat: false }
    }

    #[test]
    fn mark_drag_is_swallowed_from_press_to_release() {
        let mut t = translator();
        let v = t.handle(down(0, MARK), REC);
        assert_eq!(v, Verdict::eat(Some(Input::ButtonDown { pos: at(1.0), button: 0, mark: true })));
        let v = t.handle(Raw::Move { pos: at(5.0) }, REC);
        assert_eq!(v, Verdict::eat(Some(Input::PointerMove { pos: at(5.0) })));
        // Stopping the session mid-drag must not let the release through alone.
        let v = t.handle(Raw::Up { pos: at(9.0), button: 0 }, Context { recording: false, ..REC });
        assert_eq!(v, Verdict::eat(Some(Input::ButtonUp { pos: at(9.0), button: 0, mark: true })));
        assert!(!t.is_marking());
    }

    #[test]
    fn plain_clicks_and_idle_drags_pass() {
        let mut t = translator();
        assert!(!t.handle(down(0, Mods::default()), REC).swallow);
        assert!(!t.handle(Raw::Up { pos: at(1.0), button: 0 }, REC).swallow);
        let idle = Context { recording: false, ..REC };
        assert_eq!(t.handle(down(0, MARK), idle), Verdict::default());
        assert_eq!(t.handle(Raw::Up { pos: at(1.0), button: 0 }, idle), Verdict::default());
        // The right button is never swallowed.
        assert!(!t.handle(down(1, MARK), REC).swallow);
    }

    #[test]
    fn lost_release_is_made_up() {
        let mut t = translator();
        t.handle(down(0, MARK), REC);
        assert_eq!(t.resync(true), None);
        assert_eq!(t.resync(false), Some(Input::ButtonUp { pos: at(1.0), button: 0, mark: true }));
        assert_eq!(t.resync(false), None);
    }

    #[test]
    fn hotkeys_work_while_idle_and_swallow_both_edges() {
        let mut t = translator();
        let idle = Context { recording: false, ..REC };
        assert_eq!(t.handle(key(3, ALL), idle), Verdict::eat(Some(Input::Command(Command::ToggleSession))));
        assert_eq!(t.handle(Raw::KeyUp { code: 3 }, idle), Verdict::eat(None));
        assert_eq!(t.handle(Raw::KeyUp { code: 3 }, idle), Verdict::default());
        assert_eq!(t.handle(key(126, ALL), REC), Verdict::eat(Some(Input::Command(Command::ThumbsUp))));
    }

    #[test]
    fn typed_content_never_leaves() {
        let mut t = translator();
        let typed = Verdict::pass(Some(Input::Typed));
        assert_eq!(t.handle(key(0, Mods::default()), REC), typed);
        assert_eq!(t.handle(key(0, Mods { shift: true, ..Mods::default() }), REC), typed);
        assert_eq!(t.handle(key(37, Mods { alt: true, ..Mods::default() }), REC), typed);
        assert_eq!(t.handle(key(0, Mods::default()), Context { recording: false, ..REC }), Verdict::default());
        assert_eq!(t.handle(key(0, Mods::default()), Context { own_keys: true, ..REC }), Verdict::default());
    }

    #[test]
    fn shortcuts_follow_the_layout() {
        let mut t = translator();
        let meta = Mods { meta: true, ..Mods::default() };
        // German layout: the key at the US "y" position types "z".
        let v = t.handle(Raw::KeyDown { code: 16, ch: Some('z'), mods: meta, repeat: false }, REC);
        assert_eq!(v, Verdict::pass(Some(Input::Shortcut { combo: "meta+z".into() })));
        let v = t.handle(key(123, Mods { alt: true, ..Mods::default() }), REC);
        assert_eq!(v, Verdict::pass(Some(Input::Shortcut { combo: "alt+left".into() })));
    }

    #[test]
    fn drags_count_from_the_moment_a_start_is_asked_for() {
        let toggle = Input::Command(Command::ToggleSession);
        assert_eq!(will_record(&toggle, false), Some(true));
        assert_eq!(will_record(&toggle, true), Some(false));
        let stop = Input::Command(Command::StopWithoutSending);
        assert_eq!(will_record(&stop, true), Some(false));
        assert_eq!(will_record(&stop, false), None);
        assert_eq!(will_record(&Input::Tick, true), None);
    }

    #[test]
    fn a_new_config_applies_without_losing_a_drag() {
        let mut t = translator();
        t.handle(down(0, MARK), REC);
        let mut config = Config::default();
        config.hotkeys.toggle = "ctrl+alt+shift+g".into();
        t.configure(&config);
        assert!(t.is_marking());
        assert_eq!(t.handle(key(5, ALL), REC), Verdict::eat(Some(Input::Command(Command::ToggleSession))));
        assert!(!t.handle(key(3, ALL), REC).swallow);
    }

    #[test]
    fn moves_are_rate_limited() {
        let mut t = translator();
        let mv = Raw::Move { pos: at(2.0) };
        assert!(t.handle(mv, REC).input.is_some());
        assert!(t.handle(mv, Context { now_ms: 1004, ..REC }).input.is_none());
        assert!(t.handle(mv, Context { now_ms: 1008, ..REC }).input.is_some());
    }
}
