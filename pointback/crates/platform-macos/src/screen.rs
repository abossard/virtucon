//! Windows and displays. All rectangles are CoreGraphics global points (origin
//! top left of the main display), which is what `pointback_core` calls screen
//! coordinates. These calls work on any thread.

use crate::shot::shows_private;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::{
    kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerName,
    kCGWindowOwnerPID, CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGGetActiveDisplayList,
    CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
};
use pointback_core::geom::{Point, Rect};

pub fn rect(r: CGRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

#[derive(Clone, Debug)]
pub struct Win {
    pub id: u32,
    pub pid: i32,
    /// Application name.
    pub owner: String,
    /// Window title; empty without the Screen Recording permission.
    pub name: String,
    pub bounds: Rect,
    /// 0 is the layer of ordinary windows.
    pub layer: i64,
    pub alpha: f64,
}

/// On-screen windows, front to back.
pub fn windows() -> Vec<Win> {
    let option = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(option, 0) else { return Vec::new() };
    // SAFETY: the documented result is an array of dictionaries with string keys.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(list) };
    list.iter()
        .filter_map(|d| {
            let number = |key: &CFString| d.get(key)?.downcast::<CFNumber>().ok()?.as_f64();
            let string = |key: &CFString| {
                d.get(key).and_then(|v| v.downcast::<CFString>().ok()).map_or_else(String::new, |s| s.to_string())
            };
            // SAFETY: the keys are constants exported by CoreGraphics.
            unsafe {
                let bounds = d.get(kCGWindowBounds)?.downcast::<CFDictionary>().ok()?;
                let mut r = CGRect::default();
                if !CGRectMakeWithDictionaryRepresentation(Some(&bounds), &mut r) {
                    return None;
                }
                Some(Win {
                    id: number(kCGWindowNumber)? as u32,
                    pid: number(kCGWindowOwnerPID)? as i32,
                    owner: string(kCGWindowOwnerName),
                    name: string(kCGWindowName),
                    bounds: rect(r),
                    layer: number(kCGWindowLayer)? as i64,
                    alpha: number(kCGWindowAlpha).unwrap_or(1.0),
                })
            }
        })
        .collect()
}

/// The frontmost ordinary window that is not ours.
pub fn front_window(own_pid: i32) -> Option<Win> {
    windows()
        .into_iter()
        .find(|w| w.layer == 0 && w.pid != own_pid && w.alpha > 0.0 && w.bounds.w >= 40.0 && w.bounds.h >= 40.0)
}

/// The window a click at `p` would most likely reach, never one of ours.
pub fn window_at(p: Point, own_pid: i32) -> Option<Win> {
    // Ordinary, floating, modal panel and menu layers. Higher or lower layers
    // hold the system's see-through helper windows.
    windows()
        .into_iter()
        .find(|w| matches!(w.layer, 0 | 3 | 8 | 101) && w.pid != own_pid && w.alpha > 0.0 && w.bounds.contains(p))
}

/// An excluded app with something on screen, by name.
pub fn private_app(exclude: &[String]) -> Option<String> {
    let all = windows();
    // Without the list nobody can say that none is shown.
    if all.is_empty() && !exclude.is_empty() {
        return Some("an app that cannot be identified".into());
    }
    all.into_iter().find(|w| shows_private(exclude, &w.owner, w.layer, w.alpha, w.bounds.h)).map(|w| w.owner)
}

/// The number `screencapture -D` knows a display by: from 1, the main one first.
pub fn number(display_id: u32) -> usize {
    let main = CGMainDisplayID();
    let others = displays().into_iter().map(|d| d.id).filter(|&id| id != main);
    1 + std::iter::once(main).chain(others).position(|id| id == display_id).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    pub id: u32,
    pub bounds: Rect,
    /// Pixels per point.
    pub scale: f64,
}

pub fn displays() -> Vec<Display> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: `ids` holds the number of entries passed as the maximum.
    let error = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if error != CGError::Success {
        return Vec::new();
    }
    ids[..(count as usize).min(ids.len())]
        .iter()
        .map(|&id| {
            let bounds = rect(CGDisplayBounds(id));
            let pixels = CGDisplayMode::pixel_width(CGDisplayCopyDisplayMode(id).as_deref()) as f64;
            let scale = if bounds.w > 0.0 && pixels > 0.0 { pixels / bounds.w } else { 1.0 };
            Display { id, bounds, scale }
        })
        .collect()
}

/// The display that contains `p`, else the main one.
pub fn display_at(p: Point) -> Option<Display> {
    let all = displays();
    let main = CGMainDisplayID();
    all.iter().find(|d| d.bounds.contains(p)).or_else(|| all.iter().find(|d| d.id == main)).copied()
}

/// Height of the main display, needed to convert to AppKit's bottom-left origin.
pub fn main_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}
