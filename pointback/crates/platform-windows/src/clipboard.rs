//! Putting text on the clipboard.

use crate::win;
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE};

pub fn set(text: &str) -> Result<(), String> {
    let wide = win::wide(text);
    let failed = |e: windows::core::Error| format!("clipboard: {e}");
    unsafe {
        // The clipboard needs an owner window, or SetClipboardData fails.
        let owner = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None,
        )
        .map_err(failed)?;
        let result = (|| {
            let mut opened = OpenClipboard(Some(owner));
            for _ in 0..20 {
                if opened.is_ok() {
                    break;
                }
                // Another program holds it for a moment.
                std::thread::sleep(std::time::Duration::from_millis(10));
                opened = OpenClipboard(Some(owner));
            }
            opened.map_err(failed)?;
            let written = (|| {
                EmptyClipboard().map_err(failed)?;
                let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).map_err(failed)?;
                let target = GlobalLock(memory).cast::<u16>();
                if target.is_null() {
                    let _ = GlobalFree(Some(memory));
                    return Err("clipboard: out of memory".to_string());
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                let _ = GlobalUnlock(memory);
                const CF_UNICODETEXT: u32 = 13;
                // On success the system owns the memory.
                SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))).map_err(|e| {
                    let _ = GlobalFree(Some(memory));
                    failed(e)
                })?;
                Ok(())
            })();
            let _ = CloseClipboard();
            written
        })();
        let _ = DestroyWindow(owner);
        result
    }
}
