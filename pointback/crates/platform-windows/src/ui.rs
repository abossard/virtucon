//! Everything visible: the tray icon and its menu, the overlay windows and the
//! note box. All of it lives on the UI thread.

use crate::capture::Dib;
use crate::hooks;
use crate::win::{self, pcwstr, wide};
use crate::worker::{self, Frame, Link, Msg, Queue, WM_APP_FRAME, WM_APP_HIDE, WM_APP_NOTE, WM_APP_QUIT};
use crate::worker::{WM_APP_STATE, WM_APP_STOP, WM_APP_TRAY};
use pointback_core::config::Config;
use pointback_core::model::RemarkSource;
use pointback_core::platform::{Command, Input};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateFontW, DeleteObject, GetDC, ReleaseDC, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FW_NORMAL, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_ESCAPE, VK_RETURN, VK_SHIFT};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const EXAMPLE_CONFIG: &str = include_str!("../../../config.example.toml");

const MENU_TOGGLE: usize = 1;
const MENU_NOTE: usize = 2;
const MENU_UNDO: usize = 3;
const MENU_SNAPSHOT: usize = 4;
const MENU_FOLDER: usize = 5;
const MENU_CONFIG: usize = 6;
const MENU_QUIT: usize = 7;
const MENU_VOICE: usize = 8;
const MENU_LAST: usize = 9;
const MENU_SEND: usize = 10;
const SNAPSHOT_TIMER: usize = 1;

struct Overlay {
    hwnd: HWND,
    area: (i32, i32, i32, i32),
    shown: bool,
}

struct Note {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    started_unix_ms: u64,
    previous: Option<HWND>,
}

struct Ui {
    config_path: PathBuf,
    queue: Arc<Queue>,
    link: Arc<Link>,
    overlays: Vec<Overlay>,
    note: Option<Note>,
    /// The tray menu is open; true once the note box was asked for meanwhile.
    menu: Option<bool>,
    tray: Option<(HICON, HICON)>,
    /// Hidden for a capture: new frames must not bring the overlay back.
    hidden: bool,
    taskbar_created: u32,
    quitting: bool,
    /// Windows is signing out or shutting down.
    ending: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok()?.as_mut().map(f))
}

fn register(class: PCWSTR, procedure: WNDPROC) -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let info = WNDCLASSW {
            lpfnWndProc: procedure,
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(16 as *mut _),
            ..Default::default()
        };
        // Zero also when the class exists already, which is fine.
        RegisterClassW(&info);
        Ok(())
    }
}

unsafe extern "system" fn plain_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// The hidden window the worker posts to, with the overlay windows.
pub struct Host {
    pub hwnd: HWND,
}

impl Host {
    pub fn new(
        config: &Config,
        config_path: PathBuf,
        queue: Arc<Queue>,
        link: Arc<Link>,
        tray: bool,
    ) -> Result<Host, String> {
        register(w!("Pointback.Host"), Some(host_proc))?;
        register(w!("Pointback.Overlay"), Some(plain_proc))?;
        register(w!("Pointback.Note"), Some(note_proc))?;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW, w!("Pointback.Host"), w!("Pointback"), WS_POPUP, 0, 0, 0, 0, None, None, None, None,
            )
        }
        .map_err(|e| format!("cannot create a window: {e}"))?;
        link.set_host(hwnd);
        link.set_config(config.clone());
        let mut ui = Ui {
            config_path,
            queue,
            link,
            overlays: Vec::new(),
            note: None,
            menu: None,
            tray: None,
            hidden: false,
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            quitting: false,
            ending: false,
        };
        // Created up front so it is known whether captures can exclude them.
        for monitor in win::monitors() {
            let r = monitor.rect;
            ui.overlay((r.x as i32, r.y as i32, r.w as i32, r.h as i32))?;
        }
        if tray {
            ui.tray = Some((dot_icon([140, 140, 140])?, dot_icon([220, 40, 40])?));
        }
        UI.with(|u| *u.borrow_mut() = Some(ui));
        if tray {
            with(|u| u.tray_icon(NIM_ADD));
        }
        Ok(Host { hwnd })
    }

    /// Handle messages until the window is destroyed.
    pub fn pump(&self) {
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if note_key(&message) {
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let ui = UI.with(|u| u.borrow_mut().take());
        if let Some(ui) = ui {
            ui.link.set_host(HWND::default());
            for overlay in ui.overlays {
                unsafe {
                    let _ = DestroyWindow(overlay.hwnd);
                }
            }
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Ui {
    fn overlay(&mut self, area: (i32, i32, i32, i32)) -> Result<usize, String> {
        if let Some(i) = self.overlays.iter().position(|o| o.area == area) {
            return Ok(i);
        }
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let (x, y, width, height) = area;
        let hwnd = unsafe {
            CreateWindowExW(
                style, w!("Pointback.Overlay"), w!("Pointback overlay"), WS_POPUP, x, y, width, height, None, None,
                None, None,
            )
        }
        .map_err(|e| format!("cannot create the overlay: {e}"))?;
        if !leave_out_of_captures(hwnd) {
            self.link.hide_to_capture.store(true, Ordering::SeqCst);
        }
        self.overlays.push(Overlay { hwnd, area, shown: false });
        Ok(self.overlays.len() - 1)
    }

    fn draw(&mut self, frames: Vec<Frame>) {
        let areas: Vec<_> = frames.iter().map(|f| (f.x, f.y, f.width, f.height)).collect();
        for (frame, &area) in frames.into_iter().zip(&areas) {
            let Ok(i) = self.overlay(area) else { continue };
            let overlay = &mut self.overlays[i];
            overlay.shown = frame.bgra.is_some_and(|pixels| update_layered(overlay.hwnd, area, &pixels).is_ok());
            show_overlay(overlay.hwnd, overlay.shown && !self.hidden);
        }
        // Displays that are gone or changed size.
        self.overlays.retain(|o| {
            let keep = areas.contains(&o.area);
            if !keep {
                unsafe {
                    let _ = DestroyWindow(o.hwnd);
                }
            }
            keep
        });
    }

    fn tray_icon(&self, action: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
        let (Some((idle, active)), Some(host)) = (self.tray, self.link.host()) else { return };
        let recording = self.link.recording.load(Ordering::SeqCst);
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: host,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: if recording { active } else { idle },
            ..Default::default()
        };
        let key = self.link.config().hotkeys.toggle;
        let tip = if recording {
            format!("Pointback: recording ({key} stops)")
        } else {
            format!("Pointback ({key} starts)")
        };
        fill(&mut data.szTip, &tip);
        unsafe {
            let _ = Shell_NotifyIconW(action, &data);
        }
    }

    /// Show a notification at the tray icon.
    fn notify(&self, title: &str, text: &str) {
        let Some(host) = self.link.host() else { return };
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: host,
            uID: 1,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        fill(&mut data.szInfoTitle, title);
        fill(&mut data.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    fn quit(&mut self) {
        if self.quitting {
            // Asked twice: the worker is stuck, leave without it.
            unsafe { PostQuitMessage(0) };
        }
        self.quitting = true;
        self.queue.send(Msg::Quit);
    }
}

/// Copy `text` into a fixed, zero terminated field, cutting what does not fit.
fn fill(field: &mut [u16], text: &str) {
    let text = wide(text);
    let n = text.len().min(field.len() - 1);
    field[..n].copy_from_slice(&text[..n]);
}

/// False where the window would show up in captures (or blacken them).
fn leave_out_of_captures(hwnd: HWND) -> bool {
    win::can_exclude_from_capture() && unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok()
}

/// What the notification at the start says. `problem` is why the config file
/// could not be read.
fn welcome(config: &Config, problem: Option<&str>) -> String {
    let start = format!("{} starts a session, as does the tray icon's menu.", config.hotkeys.toggle);
    match problem {
        Some(error) => {
            // The reason is the last line; a source excerpt may come before it.
            let mut lines = error.lines().filter(|l| !l.trim().is_empty());
            let place = lines.next().unwrap_or_default();
            let reason = lines.next_back().map_or(String::new(), |reason| format!("{reason}\n"));
            format!("{start}\nThe config file has an error, so the defaults apply: {reason}{place}")
        }
        None if config.voice.enabled => format!("{start}\nSessions listen to your voice."),
        None => format!("{start}\nVoice is off; the menu turns it on."),
    }
}

/// The newest stored session under `root`; their names start with the time.
fn newest_session(root: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    entries.flatten().map(|e| e.path()).filter(|p| p.join("session.json").is_file()).max()
}

fn update_layered(hwnd: HWND, area: (i32, i32, i32, i32), pixels: &[u8]) -> Result<(), String> {
    let (x, y, width, height) = area;
    let mut dib = Dib::new(width, height)?;
    let target = dib.pixels();
    let n = target.len().min(pixels.len());
    target[..n].copy_from_slice(&pixels[..n]);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let screen = GetDC(None);
        let result = UpdateLayeredWindow(
            hwnd,
            Some(screen),
            Some(&POINT { x, y }),
            Some(&SIZE { cx: width, cy: height }),
            Some(dib.dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        ReleaseDC(None, screen);
        result.map_err(|e| e.to_string())
    }
}

/// Our open tray menu or note box; the overlay belongs behind it.
fn popup() -> Option<HWND> {
    [w!("#32768"), w!("Pointback.Note")].into_iter().find_map(|class| unsafe {
        let hwnd = FindWindowW(class, None).ok()?;
        (IsWindowVisible(hwnd).as_bool() && win::is_own_process(win::pid(hwnd))).then_some(hwnd)
    })
}

fn show_overlay(hwnd: HWND, show: bool) {
    unsafe {
        if show {
            // Show, then order: behind our own menu or note box if one is open.
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(hwnd, Some(popup().unwrap_or(HWND_TOPMOST)), 0, 0, 0, 0, flags);
        } else {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// A round tray icon in one colour.
fn dot_icon(rgb: [u8; 3]) -> Result<HICON, String> {
    const SIZE_PX: i32 = 32;
    let mut dib = Dib::new(SIZE_PX, SIZE_PX)?;
    for (i, px) in dib.pixels().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as i32 % SIZE_PX) as f64 - 15.5, (i as i32 / SIZE_PX) as f64 - 15.5);
        let cover = (14.0 - (x * x + y * y).sqrt()).clamp(0.0, 1.0);
        *px = [rgb[2], rgb[1], rgb[0], (cover * 255.0) as u8];
    }
    let zeros = [0u8; (SIZE_PX * SIZE_PX / 8) as usize];
    unsafe {
        let mask = CreateBitmap(SIZE_PX, SIZE_PX, 1, 1, Some(zeros.as_ptr().cast()));
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: dib.bitmap };
        let icon = CreateIconIndirect(&info).map_err(|e| format!("cannot create the tray icon: {e}"));
        let _ = DeleteObject(mask.into());
        icon
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_APP_TRAY => {
            let event = lparam.0 as u32 & 0xFFFF;
            if matches!(event, WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU) {
                show_menu(hwnd);
            } else if event == WM_MOUSEMOVE {
                hooks::set_tray_area(tray_area(hwnd));
            }
        }
        WM_APP_FRAME => {
            with(|u| {
                let frames = u.link.frames.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(frames) = frames {
                    u.draw(frames);
                }
            });
        }
        WM_APP_HIDE => {
            with(|u| {
                u.hidden = wparam.0 != 0;
                for o in u.overlays.iter().filter(|o| o.shown) {
                    show_overlay(o.hwnd, wparam.0 == 0);
                }
            });
        }
        WM_APP_NOTE => open_note(),
        WM_APP_STOP => {
            close_note(true);
            let command = if wparam.0 == 1 { Command::StopWithoutSending } else { Command::ToggleSession };
            with(|u| u.queue.push(Input::Command(command)));
        }
        WM_APP_STATE => {
            with(|u| u.tray_icon(NIM_MODIFY));
        }
        WM_APP_QUIT => {
            with(|u| u.tray_icon(NIM_DELETE));
            unsafe { PostQuitMessage(0) };
        }
        WM_TIMER if wparam.0 == SNAPSHOT_TIMER => unsafe {
            let _ = KillTimer(Some(hwnd), SNAPSHOT_TIMER);
            with(|u| u.queue.push(Input::Command(Command::Snapshot)));
        },
        // Sign-out or shutdown. With wparam 0 something else called it off.
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                end_session();
            }
        }
        WM_CLOSE => {
            // Also sent while signing out; that is not a second request.
            if with(|u| u.ending) != Some(true) {
                close_note(true);
                with(|u| u.quit());
            }
        }
        _ => {
            if with(|u| message == u.taskbar_created) == Some(true) {
                with(|u| u.tray_icon(NIM_ADD));
            }
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }
    }
    LRESULT(0)
}

/// Windows may end the process as soon as every program has returned from the
/// message, so stay until the session is stored.
fn end_session() {
    close_note(true);
    let link = with(|u| {
        u.ending = true;
        if !u.quitting {
            u.quit();
        }
        u.link.clone()
    });
    // Within the five seconds after which Windows calls a program hung.
    if let Some(link) = link {
        link.wait_finished(Duration::from_secs(4));
    }
}

fn tray_area(host: HWND) -> Option<RECT> {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: host,
        uID: 1,
        ..Default::default()
    };
    unsafe { Shell_NotifyIconGetRect(&icon) }.ok()
}

fn show_menu(host: HWND) {
    let Some((link, config_path)) = with(|u| (u.link.clone(), u.config_path.clone())) else { return };
    let (config, target) = (link.config(), link.target());
    let recording = link.recording.load(Ordering::SeqCst);
    let voice = link.voice.load(Ordering::SeqCst);
    let last = link.last_bundle.lock().ok().and_then(|l| l.clone()).or_else(|| newest_session(&config.sessions_dir()));
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else { return };
    let entry = |id: usize, text: &str, state: MENU_ITEM_FLAGS| {
        let text = wide(text);
        unsafe {
            let _ = AppendMenuW(menu, state, id, pcwstr(&text));
        }
    };
    let item = |id: usize, text: &str, enabled: bool| {
        entry(id, text, if enabled { MF_STRING } else { MF_STRING | MF_GRAYED });
    };
    let separator = || unsafe {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    };
    let h = &config.hotkeys;
    let toggle = match (recording, config.routing.send_on_stop) {
        (false, _) => "Start session",
        (true, true) => "Stop and hand off",
        (true, false) => "Stop session",
    };
    item(MENU_TOGGLE, &format!("{toggle}\t{}", h.toggle), true);
    item(MENU_NOTE, &format!("Add note\t{}", h.note), recording);
    item(MENU_UNDO, &format!("Undo last mark\t{}", h.undo), recording);
    item(MENU_SNAPSHOT, &format!("Snapshot\t{}", h.snapshot), recording);
    separator();
    entry(MENU_VOICE, "Listen to my voice", if voice { MF_STRING | MF_CHECKED } else { MF_STRING });
    separator();
    item(MENU_LAST, "Open last session", last.is_some());
    item(MENU_SEND, "Send last session", last.is_some() && !recording);
    item(MENU_FOLDER, "Open sessions folder", true);
    item(MENU_CONFIG, "Open config", true);
    separator();
    item(MENU_QUIT, "Quit", true);

    with(|u| u.menu = Some(false));
    hooks::set_menu_open(true);
    let chosen = unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without this the menu does not close when clicking elsewhere.
        let _ = SetForegroundWindow(host);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, host, None).0 as usize;
        let _ = PostMessageW(Some(host), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen
    };
    hooks::set_menu_open(false);
    let note_wanted = with(|u| u.menu.take()) == Some(Some(true));
    if with(|u| u.note.is_some()) == Some(true) {
        // A note hotkey closed the menu: the note box keeps the keyboard.
        open_note();
    } else if let Some(target) = target.filter(|&t| win::is_shown(t)) {
        unsafe {
            let _ = SetForegroundWindow(target);
        }
    }
    if note_wanted {
        open_note();
    }
    let command = |c| {
        with(|u| u.queue.push(Input::Command(c)));
    };
    match chosen {
        MENU_TOGGLE => {
            close_note(true);
            command(Command::ToggleSession);
        }
        MENU_NOTE => command(Command::Note),
        MENU_VOICE => command(Command::ToggleVoice),
        MENU_SEND => command(Command::SendLast),
        MENU_LAST => {
            if let Some(dir) = last {
                open(&dir.to_string_lossy(), None);
            }
        }
        MENU_UNDO => command(Command::Undo),
        // After the menu has faded from the screen.
        MENU_SNAPSHOT => unsafe {
            SetTimer(Some(host), SNAPSHOT_TIMER, 250, None);
        },
        MENU_FOLDER => {
            let dir = config.sessions_dir();
            let _ = std::fs::create_dir_all(&dir);
            open(&dir.to_string_lossy(), None);
        }
        MENU_CONFIG => {
            if !config_path.exists() {
                if let Some(parent) = config_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&config_path, EXAMPLE_CONFIG);
            }
            open("notepad.exe", Some(&format!("\"{}\"", config_path.display())));
        }
        MENU_QUIT => {
            close_note(true);
            with(|u| u.quit());
        }
        _ => {}
    }
}

fn open(file: &str, parameters: Option<&str>) {
    let file = wide(file);
    let parameters = parameters.map(wide);
    let parameters = parameters.as_deref().map_or(PCWSTR::null(), pcwstr);
    unsafe {
        ShellExecuteW(None, w!("open"), pcwstr(&file), parameters, None, SW_SHOWNORMAL);
    }
}

/// Windows only lets the foreground program hand over focus, so join its input
/// queue for a moment.
pub fn take_focus(hwnd: HWND) {
    unsafe {
        let front = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(front, None);
        let ours = GetCurrentThreadId();
        let attach = theirs != 0 && theirs != ours && !win::is_hung(front);
        if attach {
            let _ = AttachThreadInput(ours, theirs, true);
        }
        let _ = SetForegroundWindow(hwnd);
        if attach {
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

fn open_note() {
    // An open menu takes all typing, so it has to go first. `show_menu` then
    // opens the note.
    if with(|u| u.menu.as_mut().map(|wanted| *wanted = true).is_some()) == Some(true) {
        unsafe {
            let _ = EndMenu();
        }
        return;
    }
    if let Some(Some((hwnd, edit))) = with(|u| u.note.as_ref().map(|n| (n.hwnd, n.edit))) {
        take_focus(hwnd);
        unsafe {
            let _ = SetFocus(Some(edit));
        }
        return;
    }
    let previous = with(|u| u.link.target()).flatten();
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let monitors = win::monitors();
    let at = pointback_core::geom::Point::new(cursor.x as f64, cursor.y as f64);
    let Some(monitor) = monitors.iter().find(|m| m.rect.contains(at)).or(monitors.first()).copied() else { return };
    let px = |v: f64| (v * monitor.scale).round() as i32;
    let (width, height) = (px(520.0), px(170.0));
    let x = (monitor.rect.x + monitor.rect.w / 2.0) as i32 - width / 2;
    let y = monitor.rect.bottom() as i32 - height - px(90.0);
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("Pointback.Note"),
            w!("Pointback note  (Enter adds, Shift+Enter new line, Esc cancels)"),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            x, y, width, height, None, None, None, None,
        )
    }) else {
        return;
    };
    let mut client = RECT::default();
    let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
    let edit = unsafe {
        let _ = GetClientRect(hwnd, &mut client);
        CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), style, 0, 0, client.right, client.bottom, Some(hwnd), None, None,
            None,
        )
    };
    let Ok(edit) = edit else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let font = unsafe {
        let font = CreateFontW(
            -px(16.0), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
        );
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        leave_out_of_captures(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        font
    };
    with(|u| u.note = Some(Note { hwnd, edit, font, started_unix_ms: win::unix_ms(), previous }));
    hooks::set_note_area(window_area(hwnd));
    take_focus(hwnd);
    unsafe {
        let _ = SetFocus(Some(edit));
    }
}

fn window_area(hwnd: HWND) -> Option<RECT> {
    let mut area = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut area) }.ok().map(|_| area)
}

fn close_note(submit: bool) {
    let Some(Some((note, queue))) = with(|u| u.note.take().map(|n| (n, u.queue.clone()))) else { return };
    hooks::set_note_area(None);
    let text = unsafe {
        let mut buf = vec![0u16; GetWindowTextLengthW(note.edit).max(0) as usize + 1];
        let n = GetWindowTextW(note.edit, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n]).replace("\r\n", "\n").trim().to_string()
    };
    unsafe {
        let _ = DestroyWindow(note.hwnd);
        let _ = DeleteObject(note.font.into());
        if let Some(previous) = note.previous.filter(|&p| win::is_shown(p)) {
            let _ = SetForegroundWindow(previous);
        }
    }
    if submit && !text.is_empty() {
        queue.push(Input::Remark { text, source: RemarkSource::Typed, started_unix_ms: note.started_unix_ms });
    }
}

/// Enter and Escape in the note box.
fn note_key(message: &MSG) -> bool {
    if message.message != WM_KEYDOWN || with(|u| u.note.as_ref().is_some_and(|n| n.edit == message.hwnd)) != Some(true) {
        return false;
    }
    let key = message.wParam.0 as u16;
    if key == VK_ESCAPE.0 {
        close_note(false);
    } else if key == VK_RETURN.0 && unsafe { GetKeyState(VK_SHIFT.0 as i32) } >= 0 {
        close_note(true);
    } else {
        return false;
    }
    true
}

unsafe extern "system" fn note_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_CLOSE => close_note(false),
        WM_MOVE => {
            if with(|u| u.note.as_ref().is_some_and(|n| n.hwnd == hwnd)) == Some(true) {
                hooks::set_note_area(window_area(hwnd));
            }
        }
        WM_SETFOCUS => {
            if let Some(Some(edit)) = with(|u| u.note.as_ref().map(|n| n.edit)) {
                unsafe {
                    let _ = SetFocus(Some(edit));
                }
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
    LRESULT(0)
}

fn alert(message: &str) {
    let message = wide(message);
    unsafe {
        MessageBoxW(None, pcwstr(&message), w!("Pointback"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
    }
}

pub fn run(config: Config, config_path: PathBuf) -> Result<(), String> {
    win::set_dpi_aware();
    let mut attached = [0u32; 2];
    // Started by double click: the console that came with it is only ours.
    let own_console = unsafe { GetConsoleProcessList(&mut attached) } == 1;
    if own_console {
        // First, or its empty window covers a message box.
        unsafe {
            let _ = FreeConsole();
        }
    }
    let result = app(config, config_path);
    // Without a console nobody would see the error.
    if let (Err(message), true) = (&result, own_console) {
        alert(message);
    }
    result
}

fn app(config: Config, config_path: PathBuf) -> Result<(), String> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\Pointback.Instance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Err("Pointback is already running (see the tray)".into());
        }
        // The handle stays open until the process ends.
        mutex.map_err(|e| format!("cannot check for a running Pointback: {e}"))?;
    }
    let queue = Arc::new(Queue::default());
    let link = Arc::new(Link::default());
    let host = Host::new(&config, config_path.clone(), queue.clone(), link.clone(), true)?;
    let worker = {
        let (config, path, queue, link) = (config.clone(), config_path.clone(), queue.clone(), link.clone());
        std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || worker::run(config, path, queue, link))
            .map_err(|e| e.to_string())?
    };
    let hooks = hooks::install(&config, queue.clone(), link)?;
    let problem = Config::load(&config_path).err();
    with(|u| u.notify("Pointback is running", &welcome(&config, problem.as_deref())));
    host.pump();
    drop(hooks);
    queue.send(Msg::Quit);
    if !worker.is_finished() {
        // Give it a moment to store the session.
        std::thread::sleep(Duration::from_millis(500));
    }
    if worker.is_finished() && worker.join().is_err() {
        return Err("Pointback stopped because of an internal error".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_notification_names_the_key_and_fits() {
        let mut config = Config::default();
        let text = welcome(&config, None);
        assert!(text.contains("ctrl+alt+shift+f") && text.contains("Voice is off"), "{text}");
        config.voice.enabled = true;
        assert!(!welcome(&config, None).contains("off"));
        let broken = Config::parse("project = \"C:\\Users\"").unwrap_err();
        let shown = welcome(&config, Some(&format!("C:\\x\\config.toml: {broken}")));
        assert!(shown.contains("unicode") && !shown.contains('|'), "{shown}");
        let mut field = [0u16; 256];
        fill(&mut field, &welcome(&config, Some(&"x".repeat(400))));
        assert_eq!(field[255], 0);
        assert!(String::from_utf16_lossy(&field).starts_with("ctrl+alt+shift+f starts"));
    }

    #[test]
    fn finds_the_newest_stored_session() {
        let root = std::env::temp_dir().join(format!("pb-last-{}", std::process::id()));
        for name in ["2026-01-02_10-00-00Z", "2026-03-01_09-00-00Z", "2026-03-01_09-00-00Z-2", "2027-01-01_00-00-00Z"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            // The newest folder has nothing stored in it.
            if !name.starts_with("2027") {
                std::fs::write(root.join(name).join("session.json"), "{}").unwrap();
            }
        }
        assert_eq!(newest_session(&root), Some(root.join("2026-03-01_09-00-00Z-2")));
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(newest_session(&root), None);
    }
}
