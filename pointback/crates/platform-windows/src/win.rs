//! Windows, monitors and small Win32 helpers.

use pointback_core::geom::{Point, Rect};
use pointback_core::model::WindowInfo;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, GA_ROOT, GWL_EXSTYLE,
    GWL_STYLE, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

/// Prefix of the class names of Pointback's own windows.
pub const OWN_CLASS: &str = "Pointback.";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcwstr(w: &[u16]) -> PCWSTR {
    PCWSTR(w.as_ptr())
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn set_dpi_aware() {
    // Fails when a manifest already set it, which is fine.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Window title. For another process this reads the kernel's copy, so a hung
/// application cannot block it.
pub fn title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

pub fn pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

pub fn is_own_process(pid: u32) -> bool {
    pid == unsafe { GetCurrentProcessId() }
}

pub fn is_own(hwnd: HWND) -> bool {
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let class = class_name(if root.is_invalid() { hwnd } else { root });
    class.starts_with(OWN_CLASS) || (class == "#32768" && is_own_process(pid(hwnd)))
}

pub fn style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 }
}

fn ex_style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 }
}

/// For a Win32 edit control, whether it hides its content; `None` for any
/// other window.
pub fn password_style(hwnd: HWND) -> Option<bool> {
    const ES_PASSWORD: u32 = 0x20;
    let edit = !hwnd.is_invalid() && class_name(hwnd).to_ascii_lowercase().contains("edit");
    edit.then(|| style(hwnd) & ES_PASSWORD != 0)
}

pub fn is_hung(hwnd: HWND) -> bool {
    unsafe { IsHungAppWindow(hwnd) }.as_bool()
}

pub fn is_shown(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        let ok = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        ok.is_err() || cloaked == 0
    }
}

pub fn rect_of(r: RECT) -> Rect {
    Rect::new(r.left as f64, r.top as f64, (r.right - r.left) as f64, (r.bottom - r.top) as f64)
}

pub fn point_of(p: Point) -> POINT {
    POINT { x: p.x.round() as i32, y: p.y.round() as i32 }
}

/// Visible frame of a window, without the invisible resize border.
pub fn bounds(hwnd: HWND) -> Rect {
    let mut r = RECT::default();
    unsafe {
        let size = std::mem::size_of::<RECT>() as u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut r as *mut RECT).cast(), size).is_err()
            || r.right <= r.left
        {
            let _ = GetWindowRect(hwnd, &mut r);
        }
    }
    rect_of(r)
}

/// Top level windows from the top of the Z order down.
pub fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        unsafe { &mut *(list.0 as *mut Vec<HWND>) }.push(hwnd);
        true.into()
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// All descendant windows, parents before children.
pub fn child_windows(parent: HWND) -> Vec<HWND> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<HWND>) };
        list.push(hwnd);
        (list.len() < 1000).into()
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(parent), Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// The topmost window of another program that covers `p`.
pub fn window_at(p: Point) -> Option<HWND> {
    let click_through = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0;
    top_windows()
        .into_iter()
        .find(|&h| is_shown(h) && !is_own(h) && ex_style(h) & click_through != click_through && bounds(h).contains(p))
}

fn is_taskbar(hwnd: HWND) -> bool {
    matches!(class_name(hwnd).as_str(), "Shell_TrayWnd" | "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland")
}

/// The window the person works in: the foreground window, or, while that is
/// Pointback itself (note box, tray menu), the one before it.
pub fn foreground_target(last: Option<HWND>) -> Option<HWND> {
    let fg = unsafe { GetForegroundWindow() };
    if !fg.is_invalid() && !is_own(fg) && !is_taskbar(fg) && is_shown(fg) {
        return Some(fg);
    }
    last.filter(|&h| is_shown(h) && !is_own(h)).or_else(|| {
        top_windows().into_iter().find(|&h| {
            is_shown(h) && !is_own(h) && !is_taskbar(h) && ex_style(h) & WS_EX_TOOLWINDOW.0 == 0 && !title(h).is_empty()
        })
    })
}

/// Executable name, such as "chrome.exe".
fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        let path = if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() };
        path.rsplit('\\').next().unwrap_or_default().to_string()
    }
}

pub fn info(hwnd: HWND) -> WindowInfo {
    let mut pid = pid(hwnd);
    let mut app = process_name(pid);
    // Store apps are framed by a host process; the app is in a child window.
    if app.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        if let Some(inner) = child_windows(hwnd).into_iter().map(self::pid).find(|&p| p != pid) {
            pid = inner;
            app = process_name(inner);
        }
    }
    WindowInfo { id: hwnd.0 as u64, pid, app, title: title(hwnd), bounds: bounds(hwnd), document: None, url: None }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub rect: Rect,
    /// Display scaling: 1.0 at 96 DPI.
    pub scale: f64,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<Monitor>) };
        if let Some(rect) = monitor_rect(monitor) {
            let (mut x, mut y) = (96u32, 96u32);
            let scale = match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
                Ok(()) if x > 0 => x as f64 / 96.0,
                _ => 1.0,
            };
            list.push(Monitor { rect, scale });
        }
        true.into()
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn monitor_rect(monitor: HMONITOR) -> Option<Rect> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then(|| rect_of(info.rcMonitor))
}
