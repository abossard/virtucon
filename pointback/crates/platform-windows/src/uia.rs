//! UI Automation: what is on the screen, by name and role.
//!
//! Every call into another program is bounded: hung windows are skipped, the
//! client has timeouts, and tree walks have node and time budgets. Where the
//! tree does not answer, the Win32 child windows stand in.

use crate::win;
use pointback_core::geom::{Point, Rect};
use pointback_core::model::Element;
use pointback_core::select;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::*;

const MAX_NODES: usize = 2000;
const WALK_TIME: Duration = Duration::from_millis(800);
const MAX_DEPTH: usize = 40;
const MAX_VALUE: usize = 500;

pub struct Uia {
    pub auto: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    all: IUIAutomationCondition,
    walker: Option<IUIAutomationTreeWalker>,
}

pub fn int_of(v: &VARIANT) -> Option<i32> {
    (v.vt() == VT_I4).then(|| unsafe { v.Anonymous.Anonymous.Anonymous.lVal })
}

fn string_of(v: &VARIANT) -> Option<String> {
    (v.vt() == VT_BSTR).then(|| unsafe { String::from_utf16_lossy(&v.Anonymous.Anonymous.Anonymous.bstrVal) })
}

pub fn clip(mut s: String, max: usize) -> String {
    if let Some((end, _)) = s.char_indices().nth(max) {
        s.truncate(end);
    }
    s
}

// The bindings keep the names of the C constants.
#[allow(non_upper_case_globals)]
fn role(t: UIA_CONTROLTYPE_ID) -> (&'static str, &'static str) {
    match t {
        UIA_ButtonControlTypeId => ("button", "Button"),
        UIA_SplitButtonControlTypeId => ("button", "SplitButton"),
        UIA_CalendarControlTypeId => ("other", "Calendar"),
        UIA_CheckBoxControlTypeId => ("checkbox", "CheckBox"),
        UIA_ComboBoxControlTypeId => ("combobox", "ComboBox"),
        UIA_EditControlTypeId => ("textfield", "Edit"),
        UIA_HyperlinkControlTypeId => ("link", "Hyperlink"),
        UIA_ImageControlTypeId => ("image", "Image"),
        UIA_ListItemControlTypeId => ("listitem", "ListItem"),
        UIA_ListControlTypeId => ("list", "List"),
        UIA_MenuControlTypeId => ("menu", "Menu"),
        UIA_MenuBarControlTypeId => ("menu", "MenuBar"),
        UIA_MenuItemControlTypeId => ("menuitem", "MenuItem"),
        UIA_ProgressBarControlTypeId => ("other", "ProgressBar"),
        UIA_RadioButtonControlTypeId => ("radio", "RadioButton"),
        UIA_ScrollBarControlTypeId => ("other", "ScrollBar"),
        UIA_SliderControlTypeId => ("slider", "Slider"),
        UIA_SpinnerControlTypeId => ("other", "Spinner"),
        UIA_StatusBarControlTypeId => ("group", "StatusBar"),
        UIA_TabControlTypeId => ("group", "Tab"),
        UIA_TabItemControlTypeId => ("tab", "TabItem"),
        UIA_TextControlTypeId => ("text", "Text"),
        UIA_ToolBarControlTypeId => ("toolbar", "ToolBar"),
        UIA_ToolTipControlTypeId => ("other", "ToolTip"),
        UIA_TreeControlTypeId => ("tree", "Tree"),
        UIA_TreeItemControlTypeId => ("treeitem", "TreeItem"),
        UIA_CustomControlTypeId => ("other", "Custom"),
        UIA_GroupControlTypeId => ("group", "Group"),
        UIA_ThumbControlTypeId => ("other", "Thumb"),
        UIA_DataGridControlTypeId => ("table", "DataGrid"),
        UIA_DataItemControlTypeId => ("row", "DataItem"),
        UIA_DocumentControlTypeId => ("document", "Document"),
        UIA_WindowControlTypeId => ("window", "Window"),
        UIA_PaneControlTypeId => ("pane", "Pane"),
        UIA_HeaderControlTypeId => ("row", "Header"),
        UIA_HeaderItemControlTypeId => ("cell", "HeaderItem"),
        UIA_TableControlTypeId => ("table", "Table"),
        UIA_TitleBarControlTypeId => ("other", "TitleBar"),
        UIA_SeparatorControlTypeId => ("other", "Separator"),
        _ => ("other", "Unknown"),
    }
}

/// Controls whose value is worth reading.
#[allow(non_upper_case_globals)]
fn has_value(kind: UIA_CONTROLTYPE_ID) -> bool {
    matches!(
        kind,
        UIA_EditControlTypeId
            | UIA_ComboBoxControlTypeId
            | UIA_DocumentControlTypeId
            | UIA_SliderControlTypeId
            | UIA_SpinnerControlTypeId
            | UIA_ListItemControlTypeId
            | UIA_DataItemControlTypeId
            | UIA_HyperlinkControlTypeId
            | UIA_CustomControlTypeId
    )
}

fn non_empty(s: windows::core::Result<windows::core::BSTR>) -> Option<String> {
    s.ok().map(|s| String::from_utf16_lossy(&s)).filter(|s| !s.is_empty())
}

pub fn native_window(el: &IUIAutomationElement) -> HWND {
    unsafe { el.CachedNativeWindowHandle().or_else(|_| el.CurrentNativeWindowHandle()) }.unwrap_or_default()
}

pub fn control_type(el: &IUIAutomationElement) -> UIA_CONTROLTYPE_ID {
    unsafe { el.CachedControlType().or_else(|_| el.CurrentControlType()) }.unwrap_or_default()
}

/// Whether an element hides its content. `window` is the element's window where
/// the caller knows it and the element may not say.
pub fn is_secure(el: &IUIAutomationElement, window: HWND) -> bool {
    let flag = unsafe { el.CachedIsPassword().or_else(|_| el.CurrentIsPassword()) };
    let own = native_window(el);
    let style = win::password_style(if own.is_invalid() { window } else { own });
    match flag {
        Ok(hidden) => hidden.as_bool() || style == Some(true),
        // An edit field that cannot say whether it is protected counts as
        // protected, unless its window style answers.
        Err(_) => style.unwrap_or_else(|| control_type(el) == UIA_EditControlTypeId),
    }
}

impl Uia {
    pub fn new() -> Result<Uia, String> {
        let failed = |e: windows::core::Error| format!("UI Automation is not available: {e}");
        unsafe {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .map_err(failed)?;
            if let Ok(bounded) = auto.cast::<IUIAutomation2>() {
                let _ = bounded.SetConnectionTimeout(1000);
                let _ = bounded.SetTransactionTimeout(1500);
            }
            let cache = auto.CreateCacheRequest().map_err(failed)?;
            for property in [
                UIA_NamePropertyId,
                UIA_ControlTypePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ClassNamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsPasswordPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_HelpTextPropertyId,
                UIA_FrameworkIdPropertyId,
                UIA_NativeWindowHandlePropertyId,
                UIA_HeadingLevelPropertyId,
            ] {
                // Older Windows rejects newer properties.
                let _ = cache.AddProperty(property);
            }
            let all = auto.CreateTrueCondition().map_err(failed)?;
            let walker = auto.ControlViewWalker().ok();
            Ok(Uia { auto, cache, all, walker })
        }
    }

    pub fn element(&self, el: &IUIAutomationElement, path: Vec<String>, window: HWND) -> Element {
        unsafe {
            let kind = control_type(el);
            let (mut role_name, native) = role(kind);
            let secure = is_secure(el, window);
            let bounds = el.CachedBoundingRectangle().or_else(|_| el.CurrentBoundingRectangle());
            let heading_level = el
                .GetCachedPropertyValue(UIA_HeadingLevelPropertyId)
                .ok()
                .and_then(|v| int_of(&v))
                .map(|v| v - HeadingLevel_None.0)
                .filter(|n| (1..=9).contains(n))
                .map(|n| n as u8);
            // Never even ask a protected field for its content.
            let value = (has_value(kind) && !secure)
                .then(|| el.GetCurrentPropertyValue(UIA_ValueValuePropertyId).ok())
                .flatten()
                .and_then(|v| string_of(&v))
                .filter(|v| !v.is_empty())
                .map(|v| clip(v, MAX_VALUE));
            if role_name == "document" && value.as_deref().is_some_and(|v| v.starts_with("http")) {
                role_name = "web";
            } else if role_name == "text" && heading_level.is_some() {
                role_name = "heading";
            }
            Element {
                role: role_name.into(),
                native_role: format!("UIA:{native}"),
                name: clip(non_empty(el.CachedName().or_else(|_| el.CurrentName())).unwrap_or_default(), MAX_VALUE),
                value,
                description: non_empty(el.CachedHelpText().or_else(|_| el.CurrentHelpText())),
                identifier: non_empty(el.CachedAutomationId().or_else(|_| el.CurrentAutomationId())),
                class_name: non_empty(el.CachedClassName().or_else(|_| el.CurrentClassName())),
                bounds: bounds.map(win::rect_of).unwrap_or_default(),
                heading_level,
                path,
                secure,
            }
        }
    }

    pub fn element_of(&self, hwnd: HWND) -> Option<IUIAutomationElement> {
        unsafe { self.auto.ElementFromHandleBuildCache(hwnd, &self.cache).or_else(|_| self.auto.ElementFromHandle(hwnd)) }
            .ok()
    }

    /// The element at a point of the application window `hwnd`.
    /// With the child window it came from, where the fallback found it.
    pub fn raw_at(&self, hwnd: HWND, p: Point) -> Option<(IUIAutomationElement, HWND)> {
        let hit = unsafe { self.auto.ElementFromPointBuildCache(win::point_of(p), &self.cache) }.ok();
        let hit = hit.filter(|el| {
            let native = native_window(el);
            native.is_invalid() || !win::is_own(native)
        });
        hit.map(|el| (el, HWND::default())).or_else(|| {
            let child = win::child_windows(hwnd)
                .into_iter()
                .filter(|&c| win::is_shown(c) && win::bounds(c).contains(p))
                .min_by(|&a, &b| win::bounds(a).area().total_cmp(&win::bounds(b).area()));
            let window = child.unwrap_or(hwnd);
            self.element_of(window).map(|el| (el, window))
        })
    }

    pub fn parent(&self, el: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        unsafe { self.walker.as_ref()?.GetParentElementBuildCache(el, &self.cache) }.ok()
    }

    /// Labels of the ancestors, from the window down.
    fn path_of(&self, el: &IUIAutomationElement, top: HWND) -> Vec<String> {
        let mut path = Vec::new();
        let start = Instant::now();
        let mut current = el.clone();
        while path.len() < 16 && start.elapsed() < Duration::from_millis(200) && native_window(&current) != top {
            let Some(parent) = self.parent(&current) else { break };
            path.push(select::describe(&self.element(&parent, Vec::new(), HWND::default())));
            current = parent;
        }
        path.reverse();
        if path.is_empty() && native_window(el) != top {
            if let Some(window) = self.element_of(top) {
                path.push(select::describe(&self.element(&window, Vec::new(), top)));
            }
        }
        path
    }

    pub fn element_at(&self, p: Point) -> Option<Element> {
        let hwnd = win::window_at(p).filter(|&h| !win::is_hung(h))?;
        let (el, window) = self.raw_at(hwnd, p)?;
        let path = self.path_of(&el, hwnd);
        Some(self.element(&el, path, window))
    }

    fn children(&self, el: &IUIAutomationElement) -> Vec<IUIAutomationElement> {
        unsafe {
            let Ok(found) = el.FindAllBuildCache(TreeScope_Children, &self.all, &self.cache) else { return Vec::new() };
            let count = found.Length().unwrap_or(0).min(MAX_NODES as i32);
            (0..count).filter_map(|i| found.GetElement(i).ok()).collect()
        }
    }

    /// The tree of a window in document order. With `area`, only what
    /// intersects it, and hidden or distant branches are not entered.
    pub fn walk(&self, hwnd: HWND, area: Option<Rect>, time: Duration) -> Vec<Element> {
        let mut nodes = Vec::new();
        if win::is_hung(hwnd) {
            return nodes;
        }
        let Some(root) = self.element_of(hwnd) else { return nodes };
        let start = Instant::now();
        let mut visited = 0;
        let mut stack = vec![(root, Rc::new(Vec::<String>::new()), 0usize)];
        while let Some((raw, path, depth)) = stack.pop() {
            if visited >= MAX_NODES || start.elapsed() >= time {
                break;
            }
            visited += 1;
            if depth > 0 && area.is_some() {
                let offscreen = unsafe { raw.CachedIsOffscreen().or_else(|_| raw.CurrentIsOffscreen()) };
                if offscreen.is_ok_and(|b| b.as_bool()) {
                    continue;
                }
            }
            let window = if depth == 0 { hwnd } else { HWND::default() };
            let element = self.element(&raw, path.to_vec(), window);
            let sized = element.bounds.area() > 0.0;
            let touches = area.is_none_or(|a| sized && a.intersection(&element.bounds).is_some());
            // Containers without a rectangle of their own are still entered.
            if depth > 0 && sized && !touches {
                continue;
            }
            if depth < MAX_DEPTH {
                let children = self.children(&raw);
                if !children.is_empty() {
                    let mut below = path.to_vec();
                    below.push(select::describe(&element));
                    let below = Rc::new(below);
                    stack.extend(children.into_iter().rev().map(|c| (c, below.clone(), depth + 1)));
                }
            }
            if touches {
                nodes.push(element);
            }
        }
        // Only the window itself answered: fall back to its child windows.
        if visited == 1 {
            self.child_window_nodes(hwnd, area, start + time, &mut nodes);
        }
        nodes
    }

    fn child_window_nodes(&self, hwnd: HWND, area: Option<Rect>, until: Instant, nodes: &mut Vec<Element>) {
        let top = nodes.first().map(select::describe);
        for child in win::child_windows(hwnd) {
            if Instant::now() >= until {
                break;
            }
            let bounds = win::bounds(child);
            if !win::is_shown(child) || area.is_some_and(|a| a.intersection(&bounds).is_none()) {
                continue;
            }
            let Some(raw) = self.element_of(child) else { continue };
            let mut element = self.element(&raw, top.clone().into_iter().collect(), child);
            if element.secure {
                // Without a real tree the "name" may be the content.
                element.name.clear();
            }
            nodes.push(element);
        }
    }

    pub fn elements_in(&self, area: Rect) -> Vec<Element> {
        let Some(hwnd) = win::window_at(area.center()) else { return Vec::new() };
        self.walk(hwnd, Some(area), WALK_TIME)
    }

    /// Path and address of the document a window shows, where it says so.
    pub fn location(&self, hwnd: HWND) -> (Option<String>, Option<String>) {
        if win::is_hung(hwnd) {
            return (None, None);
        }
        let value = unsafe {
            let kind = VARIANT::from(UIA_DocumentControlTypeId.0);
            self.element_of(hwnd).and_then(|root| {
                let condition = self.auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &kind).ok()?;
                let found = root.FindFirstBuildCache(TreeScope_Subtree, &condition, &self.cache).ok()?;
                if is_secure(&found, HWND::default()) {
                    return None;
                }
                string_of(&found.GetCurrentPropertyValue(UIA_ValueValuePropertyId).ok()?)
            })
        };
        value.map(|v| read_location(&v)).unwrap_or((None, None))
    }
}

/// A document's value is an address, a path, or its whole text; keep only the
/// first two. Whether the file exists is for the caller to ask.
fn read_location(value: &str) -> (Option<String>, Option<String>) {
    let v = value.trim();
    if v.len() > 4096 || v.contains(['\r', '\n']) {
        return (None, None);
    }
    let bytes = v.as_bytes();
    if bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\" {
        return (Some(v.to_string()), None);
    }
    let scheme = v.split_once("://").map(|(s, _)| s);
    if !scheme.is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)))
        || v.contains(' ')
    {
        return (None, None);
    }
    let file = v.strip_prefix("file:///").map(|p| {
        let path = p.split(['?', '#']).next().unwrap_or_default();
        percent_decode(path).replace('/', "\\")
    });
    (file, Some(v.to_string()))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|&b| (b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 3;
            }
            (byte, ..) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_addresses_and_drops_document_text() {
        assert_eq!(read_location("http://localhost:3000/a?b=1").1.as_deref(), Some("http://localhost:3000/a?b=1"));
        assert_eq!(read_location("file:///C:/My%20Docs/a.html#x").0.as_deref(), Some("C:\\My Docs\\a.html"));
        for text in ["Dear all,\r\nsee http://x", "see http://x now", "plain words"] {
            assert_eq!(read_location(text), (None, None), "{text}");
        }
    }
}
