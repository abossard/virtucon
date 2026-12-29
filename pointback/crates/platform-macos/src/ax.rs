//! Facts from the accessibility API. Every call into another application has a
//! messaging timeout, and every tree walk has a node and time budget. The value
//! of a password field is never requested.

use crate::helpers::Searched;
use crate::screen::{self, Win};
use crate::text::{covers_text, file_url_path, role, truncate, whole_words};
use objc2_application_services::{AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRange, CFRetained, CFString, CFType, CGPoint, CGSize, CFURL,
};
use pointback_core::geom::{Point, Rect};
use pointback_core::model::{Element, Heading, TextContext};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

type Node = CFRetained<AXUIElement>;

const TIMEOUT_S: f32 = 0.25;
const MAX_CHILDREN: isize = 500;
/// Characters of context on either side of marked text.
const CONTEXT: usize = 200;
/// Beyond this offset the text before is not read to count characters and lines.
const MAX_PREFIX: isize = 200_000;
const SEARCH_AGAIN: Duration = Duration::from_secs(3);

const CHROMIUM: [&str; 7] = ["Google Chrome", "Chromium", "Microsoft Edge", "Brave Browser", "Arc", "Vivaldi", "Opera"];

struct Budget {
    nodes: usize,
    deadline: Instant,
}

impl Budget {
    fn new(nodes: usize, millis: u64) -> Self {
        Self { nodes, deadline: Instant::now() + Duration::from_millis(millis) }
    }

    fn spend(&mut self) -> bool {
        if self.nodes == 0 || Instant::now() >= self.deadline {
            return false;
        }
        self.nodes -= 1;
        true
    }
}

pub struct Ax {
    system: Node,
    own_pid: i32,
    /// Applications already prepared; true where AXEnhancedUserInterface was turned on.
    apps: HashMap<i32, bool>,
    /// The web area of each window that was looked at.
    web_areas: HashMap<u32, Searched<Node>>,
}

impl Ax {
    pub fn new(own_pid: i32) -> Self {
        // SAFETY: creating the system-wide element has no preconditions. A
        // timeout set on it applies to every element in this process.
        let system = unsafe { AXUIElement::new_system_wide() };
        unsafe { system.set_messaging_timeout(TIMEOUT_S) };
        Self { system, own_pid, apps: HashMap::new(), web_areas: HashMap::new() }
    }

    fn app(&mut self, pid: i32) -> Node {
        // SAFETY: any pid is accepted; calls on a dead one return errors.
        let app = unsafe { AXUIElement::new_application(pid) };
        unsafe { app.set_messaging_timeout(TIMEOUT_S) };
        // Chromium and Electron build their tree only when asked to.
        if let std::collections::hash_map::Entry::Vacant(slot) = self.apps.entry(pid) {
            // Without trust, or while the app is busy, it was not asked: try
            // again next time. Other errors only mean it has no such switch.
            let asked = set(&app, "AXManualAccessibility", true);
            if !matches!(asked, AXError::APIDisabled | AXError::CannotComplete) {
                let chromium = string(&app, "AXTitle").is_some_and(|t| CHROMIUM.contains(&t.as_str()));
                let turn_on = chromium && bool_attr(&app, "AXEnhancedUserInterface") != Some(true);
                slot.insert(turn_on && set_bool(&app, "AXEnhancedUserInterface", true));
            }
        }
        app
    }

    /// The window's title, document path and web address. With `or_focused`,
    /// the application's focused window stands in when none has `win`'s frame.
    pub fn window_details(&mut self, win: &Win, or_focused: bool) -> (Option<String>, Option<String>, Option<String>) {
        let app = self.app(win.pid);
        let close = |w: &AXUIElement| {
            let f = frame(w);
            (f.x - win.bounds.x).abs() < 4.0 && (f.y - win.bounds.y).abs() < 4.0 && (f.w - win.bounds.w).abs() < 4.0
        };
        let focused = node(&app, "AXFocusedWindow");
        let window = match focused {
            Some(w) if close(&w) => Some(w),
            other => children(&app, "AXWindows", 50).into_iter().find(|w| close(w)).or(other.filter(|_| or_focused)),
        };
        let Some(window) = window else { return (None, None, None) };
        let title = string(&window, "AXTitle");
        let mut document = string(&window, "AXDocument").and_then(|u| file_url_path(&u));
        // Searched again now and then: pages load late, tabs and views change.
        let seen = self.web_areas.entry(win.id).or_default();
        let key = title.as_deref().unwrap_or_default();
        let web = seen.get(key, Instant::now(), SEARCH_AGAIN, || find_web_area(&window));
        let url = web.and_then(|w| url_attr(w));
        if document.is_none() {
            document = url.as_deref().and_then(file_url_path);
        }
        (title, document, url)
    }

    /// The deepest element at `p` in another application.
    fn hit(&mut self, p: Point) -> Option<Node> {
        if let Some(found) = at_position(&self.system, p) {
            if let Some(pid) = pid_of(&found).filter(|pid| *pid != self.own_pid) {
                if !self.apps.contains_key(&pid) {
                    let app = self.app(pid);
                    // Ask again now that the application exposes its tree.
                    return at_position(&app, p).or(Some(found));
                }
                return Some(found);
            }
        }
        // Our own overlay answered, or nothing did.
        let win = screen::window_at(p, self.own_pid)?;
        let app = self.app(win.pid);
        at_position(&app, p)
    }

    pub fn element_at(&mut self, p: Point) -> Option<Element> {
        let found = self.hit(p)?;
        let basics = basics(&found)?;
        let mut element = element(&found, &basics);
        element.path = path(&found);
        Some(element)
    }

    pub fn elements_in(&mut self, area: Rect) -> Vec<Element> {
        self.walk(area).into_iter().map(|(e, _)| e).collect()
    }

    /// Elements of the window under the area's centre that intersect it, in
    /// document order.
    fn walk(&mut self, area: Rect) -> Vec<(Element, Node)> {
        let mut out = Vec::new();
        let Some(hit) = self.hit(area.center()) else { return out };
        let root = node(&hit, "AXWindow").unwrap_or_else(|| top_of(hit));
        let mut budget = Budget::new(2000, 600);
        let mut stack: Vec<(Node, Vec<String>)> = vec![(root, Vec::new())];
        while let Some((current, path)) = stack.pop() {
            if !budget.spend() || out.len() >= 300 {
                break;
            }
            let Some(b) = basics(&current) else { continue };
            let sized = b.frame.w > 0.0 && b.frame.h > 0.0;
            if sized && b.frame.intersection(&area).is_none() {
                continue;
            }
            let mut below = path.clone();
            below.extend(label(&b));
            let kids = if b.secure() { Vec::new() } else { children(&current, "AXChildren", MAX_CHILDREN) };
            stack.extend(kids.into_iter().rev().map(|k| (k, below.clone())));
            if sized {
                let mut element = element(&current, &b);
                element.path = path;
                out.push((element, current));
            }
        }
        out
    }

    /// Text covered by `area`.
    pub fn text_in(&mut self, area: Rect) -> Option<TextContext> {
        self.text_by_position(area).or_else(|| self.text_by_elements(area))
    }

    /// Text views that can map a point to a character.
    fn text_by_position(&mut self, area: Rect) -> Option<TextContext> {
        let mut current = self.hit(area.center())?;
        for _ in 0..3 {
            if basics(&current)?.secure() {
                return None;
            }
            let inset = (area.h / 2.0).min(8.0);
            let first = range_at(&current, Point::new(area.x + 1.0, area.y + inset));
            let last = range_at(&current, Point::new(area.right() - 1.0, area.bottom() - inset));
            if let (Some(a), Some(b)) = (first, last) {
                let start = a.location.min(b.location).max(0);
                let end = (a.location + a.length).max(b.location + b.length).max(start);
                // A point beside all text snaps to the nearest character; that
                // is not a hit.
                let range = CFRange { location: start, length: end - start };
                if bounds_of(&current, range).is_some_and(|b| b.intersection(&area).is_none()) {
                    return None;
                }
                let mut context = around(&current, start, end, true)?;
                context.headings = chapter(&current);
                return Some(context);
            }
            current = node(&current, "AXParent")?;
        }
        None
    }

    /// Elsewhere: the text of the text elements that lie mostly in the area.
    fn text_by_elements(&mut self, area: Rect) -> Option<TextContext> {
        let found: Vec<(Element, Node)> = self
            .walk(area)
            .into_iter()
            .filter(|(e, _)| {
                matches!(e.role.as_str(), "text" | "textfield") && !e.secure && covers_text(area, e.bounds)
            })
            .collect();
        let (_, first) = found.first()?;
        let (_, last) = found.last()?;
        let words: Vec<String> = found.iter().map(|(e, _)| shown_text(e)).filter(|t| !t.is_empty()).collect();
        if words.is_empty() {
            return None;
        }
        Some(TextContext {
            text: truncate(&words.join(" "), 2000),
            before: neighbours(first, true),
            after: neighbours(last, false),
            headings: chapter(first),
            ..TextContext::default()
        })
    }

    pub fn selected_text(&mut self) -> Option<TextContext> {
        let pid = screen::front_window(self.own_pid)?.pid;
        let app = self.app(pid);
        let focused = node(&app, "AXFocusedUIElement")?;
        if basics(&focused)?.secure() {
            return None;
        }
        let selected = string(&focused, "AXSelectedText").filter(|s| !s.trim().is_empty())?;
        let range = attr(&focused, "AXSelectedTextRange").and_then(|v| range_value(&v));
        let around = range.and_then(|r| around(&focused, r.location, r.location + r.length, false));
        let mut context = around.unwrap_or_default();
        context.text = truncate(&selected, 4000);
        context.selected = true;
        // In a web page the focused element is the whole document; look for the
        // chapter at the place of the selection instead.
        let place = range.and_then(|r| bounds_of(&focused, r)).and_then(|r| self.hit(r.center()));
        context.headings = chapter(place.as_deref().unwrap_or(&focused));
        Some(context)
    }
}

impl Drop for Ax {
    fn drop(&mut self) {
        for (&pid, _) in self.apps.iter().filter(|(_, on)| **on) {
            // SAFETY: as in `app`.
            let app = unsafe { AXUIElement::new_application(pid) };
            set_bool(&app, "AXEnhancedUserInterface", false);
        }
    }
}

fn attr(of: &AXUIElement, name: &'static str) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out pointer; on success it holds a retained
    // object that we own.
    let error = unsafe { of.copy_attribute_value(&CFString::from_static_str(name), NonNull::from(&mut value)) };
    let value = NonNull::new(value.cast_mut()).filter(|_| error == AXError::Success)?;
    Some(unsafe { CFRetained::from_raw(value) })
}

fn param(of: &AXUIElement, name: &'static str, argument: &CFType) -> Option<CFRetained<CFType>> {
    let mut value: *const CFType = std::ptr::null();
    let name = CFString::from_static_str(name);
    // SAFETY: as in `attr`.
    let error = unsafe { of.copy_parameterized_attribute_value(&name, argument, NonNull::from(&mut value)) };
    let value = NonNull::new(value.cast_mut()).filter(|_| error == AXError::Success)?;
    Some(unsafe { CFRetained::from_raw(value) })
}

fn text_of(value: CFRetained<CFType>) -> Option<String> {
    value.downcast::<CFString>().ok().map(|s| s.to_string())
}

fn string(of: &AXUIElement, name: &'static str) -> Option<String> {
    attr(of, name).and_then(text_of).filter(|s| !s.is_empty())
}

fn bool_attr(of: &AXUIElement, name: &'static str) -> Option<bool> {
    attr(of, name)?.downcast::<CFBoolean>().ok().map(|b| b.as_bool())
}

fn set(of: &AXUIElement, name: &'static str, value: bool) -> AXError {
    // SAFETY: a CFBoolean is a valid value for any attribute; unsupported ones
    // just return an error.
    unsafe { of.set_attribute_value(&CFString::from_static_str(name), CFBoolean::new(value)) }
}

fn set_bool(of: &AXUIElement, name: &'static str, value: bool) -> bool {
    set(of, name, value) == AXError::Success
}

fn node(of: &AXUIElement, name: &'static str) -> Option<Node> {
    attr(of, name)?.downcast::<AXUIElement>().ok()
}

fn children(of: &AXUIElement, name: &'static str, max: isize) -> Vec<Node> {
    let mut values: *const CFArray = std::ptr::null();
    let name = CFString::from_static_str(name);
    // SAFETY: valid out pointer; a successful copy returns a retained array of
    // CF objects.
    unsafe {
        let error = of.copy_attribute_values(&name, 0, max, NonNull::from(&mut values));
        let Some(values) = NonNull::new(values.cast_mut()).filter(|_| error == AXError::Success) else {
            return Vec::new();
        };
        let values = CFRetained::cast_unchecked::<CFArray<CFType>>(CFRetained::from_raw(values));
        values.iter().filter_map(|v| v.downcast::<AXUIElement>().ok()).collect()
    }
}

fn pid_of(of: &AXUIElement) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: valid out pointer.
    let error = unsafe { of.pid(NonNull::from(&mut pid)) };
    (error == AXError::Success).then_some(pid)
}

fn at_position(of: &AXUIElement, p: Point) -> Option<Node> {
    let mut found: *const AXUIElement = std::ptr::null();
    // SAFETY: valid out pointer; a successful copy returns a retained element.
    let error = unsafe { of.copy_element_at_position(p.x as f32, p.y as f32, NonNull::from(&mut found)) };
    let found = NonNull::new(found.cast_mut()).filter(|_| error == AXError::Success)?;
    Some(unsafe { CFRetained::from_raw(found) })
}

/// Read an AXValue of the given type into `out`.
///
/// # Safety
/// `T` must be the C type that `kind` stands for.
unsafe fn unpack<T>(value: &CFType, kind: AXValueType, out: &mut T) -> bool {
    value.downcast_ref::<AXValue>().is_some_and(|v| unsafe { v.value(kind, NonNull::from(out).cast::<c_void>()) })
}

fn point_value(value: &CFType) -> Option<CGPoint> {
    let mut p = CGPoint::default();
    // SAFETY: CGPoint matches the type constant.
    unsafe { unpack(value, AXValueType::CGPoint, &mut p) }.then_some(p)
}

fn size_value(value: &CFType) -> Option<CGSize> {
    let mut s = CGSize::default();
    // SAFETY: CGSize matches the type constant.
    unsafe { unpack(value, AXValueType::CGSize, &mut s) }.then_some(s)
}

fn range_value(value: &CFType) -> Option<CFRange> {
    let mut r = CFRange { location: 0, length: 0 };
    // SAFETY: CFRange matches the type constant.
    unsafe { unpack(value, AXValueType::CFRange, &mut r) }.then_some(r)
}

fn frame(of: &AXUIElement) -> Rect {
    let p = attr(of, "AXPosition").and_then(|v| point_value(&v)).unwrap_or_default();
    let s = attr(of, "AXSize").and_then(|v| size_value(&v)).unwrap_or_default();
    Rect::new(p.x, p.y, s.width, s.height)
}

struct Basics {
    role: String,
    subrole: String,
    frame: Rect,
    title: String,
    description: String,
}

impl Basics {
    fn secure(&self) -> bool {
        self.subrole == "AXSecureTextField" || self.role == "AXSecureTextField"
    }
}

/// The attributes every node needs, in one round trip. `None` when the element
/// is gone or does not answer.
fn basics(of: &AXUIElement) -> Option<Basics> {
    const NAMES: [&str; 6] = ["AXRole", "AXSubrole", "AXPosition", "AXSize", "AXTitle", "AXDescription"];
    let names = CFArray::from_retained_objects(&NAMES.map(CFString::from_static_str));
    let mut values: *const CFArray = std::ptr::null();
    // SAFETY: an array of CFStrings goes in; on success a retained array with
    // one CF object per name comes out.
    let values = unsafe {
        let names = CFRetained::cast_unchecked::<CFArray>(names);
        let error = of.copy_multiple_attribute_values(
            &names,
            AXCopyMultipleAttributeOptions::empty(),
            NonNull::from(&mut values),
        );
        let values = NonNull::new(values.cast_mut()).filter(|_| error == AXError::Success)?;
        CFRetained::cast_unchecked::<CFArray<CFType>>(CFRetained::from_raw(values))
    };
    // A missing attribute is an AXValue holding an error and fails to convert.
    let text = |i| values.get(i).and_then(text_of).unwrap_or_default();
    let p = values.get(2).and_then(|v| point_value(&v)).unwrap_or_default();
    let s = values.get(3).and_then(|v| size_value(&v)).unwrap_or_default();
    let role = text(0);
    (!role.is_empty()).then(|| Basics {
        role,
        subrole: text(1),
        frame: Rect::new(p.x, p.y, s.width, s.height),
        title: text(4),
        description: text(5),
    })
}

fn value_of(of: &AXUIElement) -> Option<String> {
    let value = attr(of, "AXValue")?;
    let value = match value.downcast::<CFString>() {
        Ok(s) => return Some(truncate(&s.to_string(), 500)).filter(|s| !s.is_empty()),
        Err(other) => other,
    };
    match value.downcast::<CFNumber>() {
        Ok(n) => n.as_i64().map(|i| i.to_string()).or_else(|| n.as_f64().map(|f| f.to_string())),
        Err(other) => other.downcast::<CFBoolean>().ok().map(|b| b.as_bool().to_string()),
    }
}

/// Text of the static text elements below `of`.
fn inner_text(of: &AXUIElement, depth: u8, budget: &mut Budget, out: &mut Vec<String>) {
    for child in children(of, "AXChildren", 50) {
        if !budget.spend() {
            return;
        }
        if string(&child, "AXRole").as_deref() == Some("AXStaticText") {
            out.extend(string(&child, "AXValue"));
        } else if depth > 0 {
            inner_text(&child, depth - 1, budget, out);
        }
    }
}

fn joined_text(of: &AXUIElement) -> String {
    let mut parts = Vec::new();
    inner_text(of, 3, &mut Budget::new(60, 100), &mut parts);
    truncate(&parts.join(" "), 200)
}

fn element(of: &AXUIElement, b: &Basics) -> Element {
    let secure = b.secure();
    let kind = role(&b.role, &b.subrole);
    let mut value = if secure || matches!(kind, "heading" | "window" | "web") { None } else { value_of(of) };
    let mut name = if b.title.is_empty() { b.description.clone() } else { b.title.clone() };
    if name.is_empty() && kind == "text" {
        name = value.take().unwrap_or_default();
    }
    if name.is_empty() {
        name = node(of, "AXTitleUIElement")
            .and_then(|t| value_of(&t).or_else(|| string(&t, "AXTitle")))
            .unwrap_or_default();
    }
    if name.is_empty() && matches!(kind, "button" | "link" | "heading" | "menuitem" | "cell" | "tab") {
        name = joined_text(of);
    }
    let description =
        Some(b.description.clone()).filter(|d| !d.is_empty() && *d != name).or_else(|| string(of, "AXHelp"));
    let class_name = attr(of, "AXDOMClassList").and_then(|v| v.downcast::<CFArray>().ok()).and_then(|list| {
        // SAFETY: the class list is an array of CF objects.
        let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(list) };
        Some(list.iter().filter_map(text_of).collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty())
    });
    Element {
        role: kind.into(),
        native_role: b.role.clone(),
        name: truncate(&name, 500),
        value,
        description,
        identifier: string(of, "AXIdentifier").or_else(|| string(of, "AXDOMIdentifier")),
        class_name,
        bounds: b.frame,
        heading_level: (kind == "heading").then(|| level(of)),
        path: Vec::new(),
        secure,
    }
}

/// Ancestor label such as "toolbar 'Main'"; unnamed boxes are left out.
fn label(b: &Basics) -> Option<String> {
    let kind = role(&b.role, &b.subrole);
    let name = if b.title.is_empty() { &b.description } else { &b.title };
    if !name.is_empty() {
        Some(format!("{kind} '{}'", truncate(name, 40)))
    } else {
        (!matches!(kind, "group" | "other" | "pane")).then(|| kind.to_string())
    }
}

/// Labels from the window down to the parent.
fn path(of: &AXUIElement) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = node(of, "AXParent");
    let mut budget = Budget::new(20, 200);
    while let Some(n) = current.filter(|_| budget.spend()) {
        let Some(b) = basics(&n).filter(|b| b.role != "AXApplication") else { break };
        out.extend(label(&b));
        current = node(&n, "AXParent");
    }
    out.reverse();
    out
}

/// The highest ancestor below the application, for elements without a window.
fn top_of(mut current: Node) -> Node {
    for _ in 0..20 {
        match node(&current, "AXParent") {
            Some(parent) if string(&parent, "AXRole").as_deref() != Some("AXApplication") => current = parent,
            _ => break,
        }
    }
    current
}

fn find_web_area(window: &Node) -> Option<Node> {
    let mut budget = Budget::new(300, 250);
    let mut queue = std::collections::VecDeque::from([window.clone()]);
    while let Some(current) = queue.pop_front().filter(|_| budget.spend()) {
        if string(&current, "AXRole").as_deref() == Some("AXWebArea") {
            return Some(current);
        }
        queue.extend(children(&current, "AXChildren", 50));
    }
    None
}

fn url_attr(of: &AXUIElement) -> Option<String> {
    let value = attr(of, "AXURL")?;
    match value.downcast::<CFURL>() {
        Ok(url) => Some(url.string().to_string()),
        Err(other) => text_of(other),
    }
}

fn level(heading: &AXUIElement) -> u8 {
    let number = attr(heading, "AXValue").and_then(|v| v.downcast::<CFNumber>().ok()).and_then(|n| n.as_i64());
    number.map_or(2, |n| n.clamp(1, 6) as u8)
}

/// Headings in a subtree, in document order.
fn headings_in(of: &Node, depth: u8, budget: &mut Budget, out: &mut Vec<Heading>) {
    if !budget.spend() {
        return;
    }
    if string(of, "AXRole").as_deref() == Some("AXHeading") {
        let title = string(of, "AXTitle").or_else(|| string(of, "AXDescription")).unwrap_or_else(|| joined_text(of));
        if !title.is_empty() {
            out.push(Heading { level: level(of), title: truncate(&title, 200) });
        }
    } else if depth > 0 {
        for child in children(of, "AXChildren", MAX_CHILDREN) {
            headings_in(&child, depth - 1, budget, out);
        }
    }
}

/// Chapter path of an element: going up, each earlier sibling that holds a
/// heading of a higher rank than those already found adds it.
fn chapter(of: &AXUIElement) -> Vec<Heading> {
    let mut found: Vec<Heading> = Vec::new();
    let mut lowest = u8::MAX;
    let mut budget = Budget::new(1500, 400);
    let mut add = |h: Heading, found: &mut Vec<Heading>| {
        if h.level < lowest {
            lowest = h.level;
            found.push(h);
        }
        lowest > 1
    };
    // SAFETY: retaining a live element.
    let mut current = unsafe { CFRetained::retain(NonNull::from(of)) };
    'up: for _ in 0..30 {
        if string(&current, "AXRole").as_deref() == Some("AXHeading") {
            let mut own = Vec::new();
            headings_in(&current, 0, &mut budget, &mut own);
            if own.pop().is_some_and(|h| !add(h, &mut found)) {
                break;
            }
        }
        let Some(parent) = node(&current, "AXParent") else { break };
        let siblings = children(&parent, "AXChildren", 2000);
        let at = siblings.iter().position(|s| **s == *current).unwrap_or(0);
        for sibling in siblings[..at].iter().rev() {
            let mut inside = Vec::new();
            headings_in(sibling, 8, &mut budget, &mut inside);
            for heading in inside.into_iter().rev() {
                if !add(heading, &mut found) {
                    break 'up;
                }
            }
            if budget.nodes == 0 || Instant::now() >= budget.deadline {
                break 'up;
            }
        }
        if matches!(string(&parent, "AXRole").as_deref(), Some("AXWebArea" | "AXWindow" | "AXApplication")) {
            break;
        }
        current = parent;
    }
    found.reverse();
    found
}

fn shown_text(e: &Element) -> String {
    e.value.clone().unwrap_or_else(|| e.name.clone())
}

/// Text of the two elements before or after `of` under the same parent.
fn neighbours(of: &AXUIElement, before: bool) -> String {
    let Some(parent) = node(of, "AXParent") else { return String::new() };
    let siblings = children(&parent, "AXChildren", MAX_CHILDREN);
    let Some(at) = siblings.iter().position(|s| **s == *of) else { return String::new() };
    let range = if before { at.saturating_sub(2)..at } else { at + 1..(at + 3).min(siblings.len()) };
    let parts: Vec<String> = siblings[range]
        .iter()
        .filter_map(|s| {
            let b = basics(s).filter(|b| !b.secure())?;
            if b.role == "AXStaticText" {
                value_of(s)
            } else {
                Some(joined_text(s))
            }
        })
        .filter(|t| !t.is_empty())
        .collect();
    truncate(&parts.join(" "), CONTEXT)
}

fn range_argument(mut range: CFRange) -> Option<CFRetained<AXValue>> {
    // SAFETY: the pointer is to a CFRange, matching the type.
    unsafe { AXValue::new(AXValueType::CFRange, NonNull::from(&mut range).cast()) }
}

fn range_at(of: &AXUIElement, p: Point) -> Option<CFRange> {
    let mut point = CGPoint::new(p.x, p.y);
    // SAFETY: the pointer is to a CGPoint, matching the type.
    let argument = unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut point).cast()) }?;
    param(of, "AXRangeForPosition", &argument).and_then(|v| range_value(&v))
}

fn string_for(of: &AXUIElement, location: isize, length: isize) -> Option<String> {
    let argument = range_argument(CFRange { location, length })?;
    param(of, "AXStringForRange", &argument).and_then(text_of)
}

fn bounds_of(of: &AXUIElement, range: CFRange) -> Option<Rect> {
    let argument = range_argument(range)?;
    let value = param(of, "AXBoundsForRange", &argument)?;
    let mut r = objc2_core_foundation::CGRect::default();
    // SAFETY: CGRect matches the type constant.
    unsafe { unpack(&value, AXValueType::CGRect, &mut r) }.then(|| screen::rect(r))
}

/// The text at `[start, end)` with its surroundings and position. AX counts in
/// UTF-16 units.
fn around(of: &AXUIElement, start: isize, end: isize, widen: bool) -> Option<TextContext> {
    let total = attr(of, "AXNumberOfCharacters")
        .and_then(|v| v.downcast::<CFNumber>().ok())
        .and_then(|n| n.as_i64())
        .unwrap_or(0) as isize;
    let from = (start - CONTEXT as isize).max(0);
    let to = (end + CONTEXT as isize).min(total.max(end));
    let units: Vec<u16> = string_for(of, from, to - from)?.encode_utf16().collect();
    let local = |i: isize| ((i - from).max(0) as usize).min(units.len());
    let (mut s, mut e) = (local(start), local(end));
    if widen {
        (s, e) = whole_words(&units, s, e);
    }
    let take = |u: &[u16]| String::from_utf16_lossy(u);
    let text = take(&units[s..e]);
    if text.trim().is_empty() {
        return None;
    }
    let offset = from + s as isize;
    let prefix = match offset {
        0 => Some(String::new()),
        1..=MAX_PREFIX => string_for(of, 0, offset),
        _ => None,
    };
    Some(TextContext {
        text: truncate(&text, 4000),
        before: take(&units[..s]),
        after: take(&units[e..]),
        line: prefix.as_ref().map(|p| p.matches('\n').count() as u32 + 1),
        char_offset: prefix.as_ref().map(|p| p.chars().count() as u32),
        ..TextContext::default()
    })
}
