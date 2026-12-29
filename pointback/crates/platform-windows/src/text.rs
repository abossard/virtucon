//! Text under a mark and the selected text, with its place in the document.

use crate::uia::{self, clip, int_of, Uia};
use crate::win;
use pointback_core::geom::{Point, Rect};
use pointback_core::model::{Heading, TextContext};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::*;

const AROUND: i32 = 120;
const MAX_TEXT: i32 = 4000;
const MAX_DOCUMENT: i32 = 200_000;

/// A text provider and the element that offers it.
struct Source {
    pattern: IUIAutomationTextPattern,
    element: IUIAutomationElement,
}

fn pattern_of(el: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    unsafe { el.GetCurrentPatternAs(UIA_TextPatternId) }.ok()
}

fn text_of(range: &IUIAutomationTextRange, max: i32) -> String {
    unsafe { range.GetText(max) }.map(|s| String::from_utf16_lossy(&s)).unwrap_or_default()
}

/// Screen rectangles of a range, one per line.
fn rectangles(range: &IUIAutomationTextRange) -> Vec<Rect> {
    let mut out = Vec::new();
    unsafe {
        let Ok(array) = range.GetBoundingRectangles() else { return out };
        if array.is_null() {
            return out;
        }
        let low = SafeArrayGetLBound(array, 1).unwrap_or(0);
        let high = SafeArrayGetUBound(array, 1).unwrap_or(-1);
        let count = (high - low + 1).max(0) as usize;
        let mut data = std::ptr::null_mut();
        if count >= 4 && SafeArrayAccessData(array, &mut data).is_ok() {
            let values = std::slice::from_raw_parts(data.cast::<f64>(), count);
            out.extend(values.as_chunks::<4>().0.iter().map(|v| Rect::new(v[0], v[1], v[2], v[3])));
            let _ = SafeArrayUnaccessData(array);
        }
        let _ = SafeArrayDestroy(array);
    }
    out
}

/// The headings above `range`, outermost first, from the text's style ids.
fn headings_before(range: &IUIAutomationTextRange) -> Vec<Heading> {
    let mut found: Vec<Heading> = Vec::new();
    let start = Instant::now();
    unsafe {
        let Ok(paragraph) = range.Clone() else { return found };
        let _ = paragraph.MoveEndpointByRange(TextPatternRangeEndpoint_End, range, TextPatternRangeEndpoint_Start);
        if paragraph.ExpandToEnclosingUnit(TextUnit_Paragraph).is_err() {
            return found;
        }
        for _ in 0..500 {
            let style = paragraph.GetAttributeValue(UIA_StyleIdAttributeId).ok().and_then(|v| int_of(&v));
            let level = style.map(|s| s - StyleId_Heading1.0 + 1).filter(|l| (1..=9).contains(l));
            if let Some(level) = level.map(|l| l as u8) {
                if found.last().is_none_or(|h| level < h.level) {
                    let title = clip(text_of(&paragraph, 300).trim().to_string(), 200);
                    found.push(Heading { level, title });
                    if level == 1 {
                        break;
                    }
                }
            }
            if start.elapsed() > Duration::from_millis(300) || paragraph.Move(TextUnit_Paragraph, -1).unwrap_or(0) == 0
            {
                break;
            }
        }
    }
    found.reverse();
    found
}

impl Uia {
    /// The text provider of an element or of its ancestors up to the document.
    /// Nothing inside a protected field has one.
    fn source_at(&self, hwnd: HWND, p: Point) -> Option<Source> {
        let (mut element, mut window) = self.raw_at(hwnd, p)?;
        let mut best = None;
        for _ in 0..12 {
            if uia::is_secure(&element, window) {
                return None;
            }
            window = HWND::default();
            if let Some(pattern) = pattern_of(&element) {
                best = Some(Source { pattern, element: element.clone() });
                if uia::control_type(&element) == UIA_DocumentControlTypeId {
                    break;
                }
            }
            match self.parent(&element) {
                Some(parent) => element = parent,
                None => break,
            }
        }
        best
    }

    fn context(&self, source: &Source, range: &IUIAutomationTextRange, text: String, selected: bool) -> TextContext {
        let mut context = TextContext { text, selected, ..Default::default() };
        unsafe {
            if let Ok(before) = range.Clone() {
                let _ = before.MoveEndpointByRange(TextPatternRangeEndpoint_End, range, TextPatternRangeEndpoint_Start);
                let _ = before.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -AROUND);
                context.before = text_of(&before, AROUND * 2);
            }
            if let Ok(after) = range.Clone() {
                let _ = after.MoveEndpointByRange(TextPatternRangeEndpoint_Start, range, TextPatternRangeEndpoint_End);
                let _ = after.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, AROUND);
                context.after = text_of(&after, AROUND * 2);
            }
            context.headings = headings_before(range);
            // Line numbers mean something in editors, not in web pages.
            let framework = source.element.CurrentFrameworkId().map(|s| String::from_utf16_lossy(&s)).unwrap_or_default();
            if !matches!(framework.as_str(), "Chrome" | "Gecko") {
                if let Ok(above) = source.pattern.DocumentRange() {
                    let _ = above.MoveEndpointByRange(
                        TextPatternRangeEndpoint_End,
                        range,
                        TextPatternRangeEndpoint_Start,
                    );
                    let above = text_of(&above, MAX_DOCUMENT);
                    if above.encode_utf16().count() < MAX_DOCUMENT as usize {
                        context.char_offset = Some(above.chars().count() as u32);
                        let breaks = above.matches('\n').count();
                        let breaks = if breaks == 0 { above.matches('\r').count() } else { breaks };
                        context.line = Some(breaks as u32 + 1);
                    }
                }
            }
        }
        context
    }

    /// The words between the first and last position the area covers.
    fn provider_text(&self, hwnd: HWND, area: Rect) -> Option<TextContext> {
        let source = self.source_at(hwnd, area.center())?;
        let inset = (area.h * 0.2).clamp(1.0, 12.0);
        let from = Point::new(area.x + 1.0, area.y + inset);
        let to = Point::new(area.right() - 1.0, area.bottom() - inset);
        unsafe {
            let word_at = |p: Point| {
                let range = source.pattern.RangeFromPoint(win::point_of(p)).ok()?;
                range.ExpandToEnclosingUnit(TextUnit_Word).ok()?;
                Some(range)
            };
            let (first, last) = (word_at(from)?, word_at(to)?);
            let ordered = first
                .CompareEndpoints(TextPatternRangeEndpoint_Start, &last, TextPatternRangeEndpoint_Start)
                .is_ok_and(|c| c <= 0);
            let (first, last) = if ordered { (first, last) } else { (last, first) };
            first.MoveEndpointByRange(TextPatternRangeEndpoint_End, &last, TextPatternRangeEndpoint_End).ok()?;
            let text = text_of(&first, MAX_TEXT).trim().to_string();
            // A point beside all text snaps to the nearest one; that is not a hit.
            let hit = rectangles(&first).iter().any(|r| r.intersection(&area).is_some());
            (hit && !text.is_empty()).then(|| self.context(&source, &first, text, false))
        }
    }

    /// Without a text provider: the labels of the text elements in the area.
    fn label_text(&self, hwnd: HWND, area: Rect) -> Option<TextContext> {
        let time = Duration::from_millis(500);
        let covered: Vec<String> = self
            .walk(hwnd, Some(area), time)
            .into_iter()
            .filter(|e| matches!(e.role.as_str(), "text" | "heading" | "link" | "listitem" | "cell"))
            .filter(|e| !e.secure && area.expand(4.0).contains(e.bounds.center()) && !e.name.is_empty())
            .map(|e| e.name)
            .collect();
        if covered.is_empty() {
            return None;
        }
        let mut headings: Vec<Heading> = Vec::new();
        for e in self.walk(hwnd, None, time) {
            if let Some(level) = e.heading_level.filter(|_| e.bounds.y < area.y) {
                headings.retain(|h| h.level < level);
                headings.push(Heading { level, title: clip(e.name, 200) });
            }
        }
        Some(TextContext { text: clip(covered.join(" "), MAX_TEXT as usize), headings, ..Default::default() })
    }

    pub fn text_in(&self, area: Rect) -> Option<TextContext> {
        let hwnd = win::window_at(area.center()).filter(|&h| !win::is_hung(h))?;
        self.provider_text(hwnd, area).or_else(|| self.label_text(hwnd, area))
    }

    pub fn selected_text(&self) -> Option<TextContext> {
        let mut element = unsafe { self.auto.GetFocusedElement() }.ok()?;
        let native = uia::native_window(&element);
        if (!native.is_invalid() && (win::is_own(native) || win::is_hung(native))) || uia::is_secure(&element, HWND::default()) {
            return None;
        }
        for _ in 0..8 {
            if let Some(pattern) = pattern_of(&element) {
                unsafe {
                    let ranges = pattern.GetSelection().ok()?;
                    let count = ranges.Length().unwrap_or(0).min(16);
                    let parts: Vec<_> = (0..count).filter_map(|i| ranges.GetElement(i).ok()).collect();
                    let text = parts.iter().map(|r| text_of(r, MAX_TEXT)).collect::<Vec<_>>().join("\n");
                    if let Some(first) = parts.first().filter(|_| !text.trim().is_empty()) {
                        let source = Source { pattern, element };
                        return Some(self.context(&source, first, clip(text, MAX_TEXT as usize), true));
                    }
                }
            }
            element = self.parent(&element)?;
            if uia::is_secure(&element, HWND::default()) {
                return None;
            }
        }
        None
    }
}
