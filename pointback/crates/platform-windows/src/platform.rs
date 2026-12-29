//! The engine's view of Windows. Lives on the worker thread.

use crate::uia::Uia;
use crate::voice::Voice;
use crate::win::{self, Monitor};
use crate::worker::{Frame, Link, Queue, WM_APP_FRAME, WM_APP_HIDE, WM_APP_NOTE};
use crate::{capture, clipboard, launch};
use pointback_core::config::Config;
use pointback_core::geom::{Point, Rect};
use pointback_core::handoff::LaunchPlan;
use pointback_core::model::{Element, Screenshot, TextContext, WindowInfo};
use pointback_core::platform::{Platform, Scene};
use pointback_core::render::{self, Font};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SendMessageTimeoutW, SMTO_ABORTIFHUNG};

/// While input is queued, the overlay is redrawn at most this often.
const FRAME: Duration = Duration::from_millis(33);

struct Document {
    window: u64,
    title: String,
    read: Instant,
    /// How long the reading stays valid: longer for slow applications.
    keep: Duration,
    document: Option<String>,
    url: Option<String>,
}

pub struct WinPlatform {
    queue: Arc<Queue>,
    link: Arc<Link>,
    pub uia: Result<Uia, String>,
    font: Option<Font>,
    pending: Option<Scene>,
    shown: Option<(Vec<Monitor>, Scene)>,
    drawn: Instant,
    documents: Option<Document>,
    exclude: Vec<String>,
    voice: Option<Voice>,
}

impl WinPlatform {
    /// Call on the thread that will use it.
    pub fn new(config: &Config, queue: Arc<Queue>, link: Arc<Link>) -> Self {
        // UI Automation clients belong in a multithreaded apartment.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        Self {
            queue,
            link,
            uia: Uia::new(),
            font: Font::system(),
            pending: None,
            shown: None,
            drawn: Instant::now(),
            documents: None,
            exclude: config.capture.exclude_apps.iter().map(|a| a.to_lowercase()).collect(),
            voice: None,
        }
    }

    /// Draw a presented scene. Without `force`, rate limited.
    pub fn flush(&mut self, force: bool) {
        if !force && self.drawn.elapsed() < FRAME {
            return;
        }
        let Some(scene) = self.pending.take() else { return };
        let monitors = win::monitors();
        if self.shown.as_ref().is_some_and(|(m, s)| *m == monitors && *s == scene) {
            return;
        }
        let hud = hud_monitor(&scene, &monitors);
        let frames = monitors
            .iter()
            .enumerate()
            .map(|(i, m)| Frame {
                x: m.rect.x as i32,
                y: m.rect.y as i32,
                width: m.rect.w as i32,
                height: m.rect.h as i32,
                bgra: draw(&scene, *m, i == hud, self.font.as_ref()),
            })
            .collect();
        *self.link.frames.lock().unwrap_or_else(|e| e.into_inner()) = Some(frames);
        self.link.post(WM_APP_FRAME, 0);
        self.shown = Some((monitors, scene));
        self.drawn = Instant::now();
    }

    /// Show or hide the overlay and wait until the UI thread has done it.
    fn hide_overlay(&self, hide: bool) {
        if let Some(host) = self.link.host() {
            unsafe {
                SendMessageTimeoutW(host, WM_APP_HIDE, WPARAM(hide as usize), LPARAM(0), SMTO_ABORTIFHUNG, 200, None);
                let _ = DwmFlush();
            }
        }
    }

    fn excluded(&self, app: &str) -> bool {
        let app = app.to_lowercase();
        self.exclude.iter().any(|x| !x.is_empty() && app.contains(x))
    }

    /// Document path and web address of a window, read at most every two
    /// seconds (less often where reading is slow) unless its title changes.
    fn locate(&mut self, window: &mut WindowInfo) {
        if self.excluded(&window.app) {
            return;
        }
        let fresh = self
            .documents
            .as_ref()
            .is_some_and(|d| d.window == window.id && d.title == window.title && d.read.elapsed() < d.keep);
        if !fresh {
            let started = Instant::now();
            let (mut document, url) = match &self.uia {
                Ok(uia) => uia.location(HWND(window.id as *mut _)),
                Err(_) => (None, None),
            };
            document = document.or_else(|| path_in_title(&window.title));
            let mut url = url;
            // One unanswered lookup must not look like a change of page.
            if let Some(last) = self.documents.as_ref().filter(|d| d.window == window.id && d.title == window.title) {
                if document.is_none() && url.is_none() {
                    (document, url) = (last.document.clone(), last.url.clone());
                }
            }
            self.documents = Some(Document {
                window: window.id,
                title: window.title.clone(),
                read: Instant::now(),
                keep: (started.elapsed() * 50).clamp(Duration::from_secs(2), Duration::from_secs(30)),
                document,
                url,
            });
        }
        if let Some(d) = &self.documents {
            window.document = d.document.clone();
            window.url = d.url.clone();
        }
    }

    fn with_document(&self, text: Option<TextContext>) -> Option<TextContext> {
        let mut text = text?;
        if let Some(d) = &self.documents {
            text.document = text.document.or_else(|| d.document.clone()).or_else(|| d.url.clone());
        }
        Some(text)
    }
}

/// A full file path shown in a window title, as many editors do.
fn path_in_title(title: &str) -> Option<String> {
    let start = title.as_bytes().windows(3).position(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && w[2] == b'\\')?;
    let rest = &title[start..];
    let end = [" - ", " \u{2013} ", " \u{2014} ", " [", " (", "*"].iter().filter_map(|s| rest.find(s)).min();
    let path = rest[..end.unwrap_or(rest.len())].trim();
    // Only local drives: a dead network share could block the test.
    std::path::Path::new(path).is_file().then(|| path.to_string())
}

/// The display that shows the feedback lines: where the newest mark is, else
/// where the pointer is.
fn hud_monitor(scene: &Scene, monitors: &[Monitor]) -> usize {
    let newest = scene
        .highlights
        .last()
        .map(|h| h.rect.center())
        .or_else(|| scene.strokes.last().and_then(|s| s.last()).copied())
        .or_else(|| {
            let mut p = POINT::default();
            unsafe { GetCursorPos(&mut p) }.ok().map(|_| Point::new(p.x as f64, p.y as f64))
        });
    newest.and_then(|p| monitors.iter().position(|m| m.rect.contains(p))).unwrap_or(0)
}

/// Premultiplied BGRA of the overlay on one display, or `None` if it is empty.
fn draw(scene: &Scene, monitor: Monitor, hud: bool, font: Option<&Font>) -> Option<Vec<u8>> {
    if !scene.recording && scene.strokes.is_empty() && scene.highlights.is_empty() && (!hud || scene.hud.is_empty()) {
        return None;
    }
    // The renderer works in 96 DPI units, so text and lines follow the
    // display's scaling.
    let f = if monitor.scale > 0.0 { monitor.scale } else { 1.0 };
    let shrink = |p: Point| Point::new(p.x / f, p.y / f);
    let rect = |r: Rect| Rect::new(r.x / f, r.y / f, r.w / f, r.h / f);
    let mut scaled = scene.clone();
    scaled.strokes.iter_mut().flatten().for_each(|p| *p = shrink(*p));
    scaled.highlights.iter_mut().for_each(|h| h.rect = rect(h.rect));
    if !hud {
        scaled.hud.clear();
    }
    let image = render::overlay(&scaled, rect(monitor.rect), f, font);

    let (w, h) = (monitor.rect.w as usize, monitor.rect.h as usize);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h.min(image.height as usize) {
        let source = &image.rgba[y * image.width as usize * 4..][..image.width as usize * 4];
        let row = out[y * w * 4..][..w * 4].as_chunks_mut::<4>().0;
        for (to, from) in row.iter_mut().zip(source.as_chunks::<4>().0) {
            let a = from[3] as u32;
            if a != 0 {
                let mul = |c: u8| ((c as u32 * a + 127) / 255) as u8;
                *to = [mul(from[2]), mul(from[1]), mul(from[0]), a as u8];
            }
        }
    }
    Some(out)
}

impl Platform for WinPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn active_window(&mut self) -> Option<WindowInfo> {
        let hwnd = win::foreground_target(self.link.target())?;
        self.link.last_target.store(hwnd.0 as usize, Ordering::SeqCst);
        let mut info = win::info(hwnd);
        self.locate(&mut info);
        Some(info)
    }

    fn capture(&mut self, around: Point) -> Result<Screenshot, String> {
        let hide = self.link.hide_to_capture.load(Ordering::SeqCst);
        if hide {
            self.hide_overlay(true);
        } else {
            self.flush(true);
        }
        let shot = capture::display(around);
        if hide {
            self.hide_overlay(false);
        }
        shot
    }

    fn element_at(&mut self, p: Point) -> Option<Element> {
        self.uia.as_ref().ok()?.element_at(p)
    }

    fn elements_in(&mut self, area: Rect) -> Vec<Element> {
        self.flush(true);
        self.uia.as_ref().map(|u| u.elements_in(area)).unwrap_or_default()
    }

    fn text_in(&mut self, area: Rect) -> Option<TextContext> {
        let text = self.uia.as_ref().ok()?.text_in(area);
        self.with_document(text)
    }

    fn selected_text(&mut self) -> Option<TextContext> {
        let text = self.uia.as_ref().ok()?.selected_text();
        self.with_document(text)
    }

    fn present(&mut self, scene: &Scene) {
        self.pending = Some(scene.clone());
    }

    fn open_note(&mut self) {
        self.link.post(WM_APP_NOTE, 0);
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        clipboard::set(text)
    }

    fn set_listening(&mut self, on: bool, language: &str) -> Result<(), String> {
        if !on {
            self.voice = None;
        } else if self.voice.is_none() {
            self.flush(true);
            self.voice = Some(Voice::start(language, self.queue.clone())?);
        }
        Ok(())
    }

    fn launch(&mut self, plan: &LaunchPlan) -> Result<(), String> {
        self.flush(true);
        launch::start(plan)
    }
}
