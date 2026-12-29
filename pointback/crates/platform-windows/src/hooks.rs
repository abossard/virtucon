//! Low-level mouse and keyboard hooks. They run on the UI thread, only queue
//! what happened and return at once.
//!
//! Only two things are kept from the application below: hotkeys, and a left
//! drag that starts with the mark modifier held during a session. Modifier
//! keys and pointer movement always pass, and every swallowed press has its
//! release swallowed too.

use crate::keys::{self, Key, Mods};
use crate::win;
use crate::worker::{Link, Queue, WM_APP_STOP};
use pointback_core::config::{Chord, Config};
use pointback_core::geom::Point;
use pointback_core::platform::{Command, Input};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Marks the key this program injects itself.
const OWN_INPUT: usize = 0x5042_4B31;

#[derive(Clone, Copy, PartialEq)]
enum Press {
    Passed,
    Mark,
    /// Started on one of Pointback's own windows: not part of the record.
    Own,
}

struct State {
    queue: Arc<Queue>,
    link: Arc<Link>,
    hotkeys: Vec<(Chord, Command)>,
    mark: Chord,
    buttons: [Option<Press>; 3],
    /// Keys whose press was swallowed, with the time of the latest repeat.
    swallowed: HashMap<u32, Instant>,
    note: Option<RECT>,
    tray: Option<RECT>,
    menu_open: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

fn mods() -> Mods {
    Mods { ctrl: down(VK_CONTROL), alt: down(VK_MENU), shift: down(VK_SHIFT), meta: down(VK_LWIN) || down(VK_RWIN) }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Releasing Alt or the Windows key after a swallowed press would open a menu;
/// an unassigned key in between prevents that.
fn mask_menu_keys() {
    let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xE8), dwFlags: flags, dwExtraInfo: OWN_INPUT, ..Default::default() },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

impl State {
    /// Returns whether to swallow, and whether to mask the menu keys.
    fn key(&mut self, vk: u32, pressed: bool) -> (bool, bool) {
        if keys::is_modifier(vk) {
            return (false, false);
        }
        if !pressed {
            return (self.swallowed.remove(&vk).is_some(), false);
        }
        if let Some(last) = self.swallowed.get_mut(&vk) {
            // Autorepeat of a hotkey. A lost release must not block the key.
            if last.elapsed() < Duration::from_millis(1500) {
                *last = Instant::now();
                return (true, false);
            }
            self.swallowed.remove(&vk);
        }
        let repeat = down(VIRTUAL_KEY(vk as u16));
        let mods = mods();
        match keys::classify(vk, mods, down(VK_RMENU), &self.hotkeys) {
            Key::Command(command) => {
                self.swallowed.insert(vk, Instant::now());
                match command {
                    Command::ToggleSession | Command::StopWithoutSending if self.note.is_some() => {
                        self.link.post(WM_APP_STOP, usize::from(command == Command::StopWithoutSending));
                    }
                    _ => self.queue.push(Input::Command(command)),
                }
                return (true, mods.alt || mods.meta);
            }
            // Typing into the note box is not typing into the tested program.
            _ if repeat || win::is_own(unsafe { GetForegroundWindow() }) => {}
            Key::Shortcut(combo) => self.queue.push(Input::Shortcut { combo }),
            Key::Typed => self.queue.push(Input::Typed),
        }
        (false, false)
    }

    fn over_own(&self, x: i32, y: i32) -> bool {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        self.menu_open || self.note.is_some_and(inside) || self.tray.is_some_and(inside)
    }

    /// Returns whether to swallow, and whether to mask the menu keys.
    fn mouse(&mut self, message: u32, info: &MSLLHOOKSTRUCT) -> (bool, bool) {
        let (x, y) = (info.pt.x, info.pt.y);
        let pos = Point::new(x as f64, y as f64);
        let own = self.over_own(x, y);
        let wheel = (info.mouseData >> 16) as i16 as f64 / 120.0;
        // With swapped buttons the primary button is the physical right one.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let (button, pressed) = match message {
            WM_LBUTTONDOWN => (usize::from(swapped), true),
            WM_LBUTTONUP => (usize::from(swapped), false),
            WM_RBUTTONDOWN => (usize::from(!swapped), true),
            WM_RBUTTONUP => (usize::from(!swapped), false),
            WM_MBUTTONDOWN => (2, true),
            WM_MBUTTONUP => (2, false),
            _ => {
                if !own {
                    match message {
                        WM_MOUSEMOVE => self.queue.push(Input::PointerMove { pos }),
                        // Positive is down and right, like screen coordinates.
                        WM_MOUSEWHEEL => self.queue.push(Input::Scroll { pos, dx: 0.0, dy: -wheel }),
                        WM_MOUSEHWHEEL => self.queue.push(Input::Scroll { pos, dx: wheel, dy: 0.0 }),
                        _ => {}
                    }
                }
                return (false, false);
            }
        };
        let id = button as u8;
        if pressed {
            let mods = mods();
            let press = if own {
                Press::Own
            } else if button == 0 && self.link.recording.load(Ordering::SeqCst) && mods.are(&self.mark) {
                Press::Mark
            } else {
                Press::Passed
            };
            self.buttons[button] = Some(press);
            if press != Press::Own {
                self.queue.push(Input::ButtonDown { pos, button: id, mark: press == Press::Mark });
            }
            (press == Press::Mark, press == Press::Mark && (mods.alt || mods.meta))
        } else {
            let press = self.buttons[button].take();
            if let Some(Press::Passed | Press::Mark) = press {
                self.queue.push(Input::ButtonUp { pos, button: id, mark: press == Some(Press::Mark) });
            }
            (press == Some(Press::Mark), false)
        }
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo != OWN_INPUT {
            let pressed = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            if let Some((true, mask)) = with(|s| s.key(info.vkCode, pressed)) {
                if mask {
                    mask_menu_keys();
                }
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if let Some((true, mask)) = with(|s| s.mouse(wparam.0 as u32, info)) {
            if mask {
                mask_menu_keys();
            }
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The installed hooks; dropping removes them.
pub struct Hooks(Vec<HHOOK>);

/// The calling thread must run a message loop.
pub fn install(config: &Config, queue: Arc<Queue>, link: Arc<Link>) -> Result<Hooks, String> {
    let mark = Chord::parse(&config.capture.mark_modifier)?;
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            queue,
            link,
            hotkeys: keys::hotkeys(config),
            mark,
            buttons: [None; 3],
            swallowed: HashMap::new(),
            note: None,
            tray: None,
            menu_open: false,
        })
    });
    let failed = |e: windows::core::Error| format!("cannot watch mouse and keyboard: {e}");
    let mut hooks = Hooks(Vec::new());
    unsafe {
        hooks.0.push(SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), None, 0).map_err(failed)?);
        hooks.0.push(SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0).map_err(failed)?);
    }
    Ok(hooks)
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for &hook in &self.0 {
            unsafe {
                let _ = UnhookWindowsHookEx(hook);
            }
        }
    }
}

pub fn set_note_area(area: Option<RECT>) {
    with(|s| s.note = area);
}

/// Where the tray icon is, so that using it is not recorded.
pub fn set_tray_area(area: Option<RECT>) {
    with(|s| s.tray = area);
}

pub fn set_menu_open(open: bool) {
    with(|s| s.menu_open = open);
}

