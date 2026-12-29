//! Low-level mouse and keyboard hooks. They have a thread of their own that
//! does nothing else: Windows silently removes a hook that answers too late.
//! They only queue what happened and return at once.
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
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, SendInput, ToUnicodeEx, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT,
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

/// Where Pointback itself is on the screen.
#[derive(Clone, Copy)]
struct Areas {
    note: Option<RECT>,
    tray: Option<RECT>,
    menu_open: bool,
}

/// What other threads change while the hooks run.
struct Shared {
    hotkeys: Vec<(Chord, Command)>,
    mark: Chord,
    areas: Areas,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    hotkeys: Vec::new(),
    mark: Chord { ctrl: false, alt: false, shift: false, meta: false, key: String::new() },
    areas: Areas { note: None, tray: None, menu_open: false },
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

impl Areas {
    /// Whether the point belongs to Pointback itself. The tray icon moves and
    /// hides in a flyout, so its last place only counts while `taskbar` says
    /// that the taskbar is what shows there.
    fn over_own(&self, x: i32, y: i32, taskbar: impl FnOnce() -> bool) -> bool {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        self.menu_open || self.note.is_some_and(inside) || (self.tray.is_some_and(inside) && taskbar())
    }
}

/// The state of the hook thread.
struct State {
    queue: Arc<Queue>,
    link: Arc<Link>,
    buttons: [Option<Press>; 3],
    /// Keys whose press was swallowed, with the time of the latest repeat.
    swallowed: HashMap<u32, Instant>,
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

/// Whether the front window's keyboard layout types a character for this key
/// with Ctrl+Alt, which Windows treats as AltGr.
fn types_with_ctrl_alt(vk: u32, scan: u32, shift: bool) -> bool {
    let mut held = [0u8; 256];
    for key in [VK_CONTROL, VK_MENU] {
        held[key.0 as usize] = 0x80;
    }
    if shift {
        held[VK_SHIFT.0 as usize] = 0x80;
    }
    let mut text = [0u16; 8];
    let written = unsafe {
        let mut layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        if layout.is_invalid() {
            // A console window does not say; take this thread's.
            layout = GetKeyboardLayout(0);
        }
        // Flag 4: leave the state of dead keys as it is.
        ToUnicodeEx(vk, scan, &held, &mut text, 4, Some(layout))
    };
    // -1 is a dead key, which types too.
    written < 0 || (written > 0 && text[0] >= 0x20)
}

/// Releasing Alt or the Windows key after a swallowed press would open a menu,
/// and releasing Ctrl+Shift alone switches the keyboard layout; an unassigned
/// key in between prevents that.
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
    fn key(&mut self, vk: u32, scan: u32, pressed: bool) -> (bool, bool) {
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
        let types = || types_with_ctrl_alt(vk, scan, mods.shift);
        let key = keys::classify(vk, mods, down(VK_RMENU), types, &shared().hotkeys);
        match key {
            Key::Command(command) => {
                self.swallowed.insert(vk, Instant::now());
                match command {
                    Command::ToggleSession | Command::StopWithoutSending if shared().areas.note.is_some() => {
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

    /// Returns whether to swallow, and whether to mask the menu keys.
    fn mouse(&mut self, message: u32, info: &MSLLHOOKSTRUCT) -> (bool, bool) {
        let (x, y) = (info.pt.x, info.pt.y);
        let pos = Point::new(x as f64, y as f64);
        let areas = shared().areas;
        let own = areas.over_own(x, y, || win::taskbar_at(POINT { x, y }));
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
            } else if button == 0 && self.link.recording.load(Ordering::SeqCst) && mods.are(&shared().mark) {
                Press::Mark
            } else {
                Press::Passed
            };
            self.buttons[button] = Some(press);
            if press != Press::Own {
                self.queue.push(Input::ButtonDown { pos, button: id, mark: press == Press::Mark });
            }
            (press == Press::Mark, press == Press::Mark)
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
            if let Some((true, mask)) = with(|s| s.key(info.vkCode, info.scanCode, pressed)) {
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

/// Take the hotkeys and the mark modifier from `config`.
pub fn configure(config: &Config) {
    let mut shared = shared();
    shared.hotkeys = keys::hotkeys(config);
    if let Ok(mark) = Chord::parse(&config.capture.mark_modifier) {
        shared.mark = mark;
    }
}

/// The hook thread; dropping removes the hooks.
pub struct Hooks {
    id: u32,
    thread: Option<JoinHandle<()>>,
}

pub fn install(config: &Config, queue: Arc<Queue>, link: Arc<Link>) -> Result<Hooks, String> {
    configure(config);
    let (ready, installed) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("hooks".into())
        .spawn(move || hook_thread(queue, link, ready))
        .map_err(|e| e.to_string())?;
    match installed.recv() {
        Ok(Ok(id)) => Ok(Hooks { id, thread: Some(thread) }),
        Ok(Err(e)) => Err(format!("cannot watch mouse and keyboard: {e}")),
        Err(_) => Err("cannot watch mouse and keyboard".into()),
    }
}

fn hook_thread(queue: Arc<Queue>, link: Arc<Link>, ready: mpsc::Sender<Result<u32, String>>) {
    STATE.with(|s| *s.borrow_mut() = Some(State { queue, link, buttons: [None; 3], swallowed: HashMap::new() }));
    let mut message = MSG::default();
    let hooks = unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        // Gives the thread its message queue, so that it can be told to quit.
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), None, 0).and_then(|keys| {
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), None, 0);
            if mouse.is_err() {
                let _ = UnhookWindowsHookEx(keys);
            }
            Ok([keys, mouse?])
        })
    };
    match hooks {
        Ok(hooks) => {
            let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
            // The hooks are called from inside this wait.
            while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                unsafe { DispatchMessageW(&message) };
            }
            for hook in hooks {
                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            }
        }
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        let told = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        if let Some(thread) = self.thread.take().filter(|_| told) {
            let _ = thread.join();
        }
    }
}

pub fn set_note_area(area: Option<RECT>) {
    shared().areas.note = area;
}

/// Where the tray icon is, so that using it is not recorded.
pub fn set_tray_area(area: Option<RECT>) {
    shared().areas.tray = area;
}

pub fn set_menu_open(open: bool) {
    shared().areas.menu_open = open;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_place_of_the_tray_icon_is_not_ours() {
        let icon = RECT { left: 100, top: 100, right: 120, bottom: 120 };
        let areas = Areas { note: None, tray: Some(icon), menu_open: false };
        assert!(areas.over_own(110, 110, || true));
        assert!(!areas.over_own(110, 110, || false), "the flyout is closed: an application is there");
        assert!(!areas.over_own(10, 10, || true));
    }
}
