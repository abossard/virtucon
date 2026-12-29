//! Checks against the running OS: a window of its own with known controls, the
//! real platform code, and a session driven by synthetic input.

use crate::platform::WinPlatform;
use crate::ui::{self, Host};
use crate::win::{self, pcwstr, wide};
use crate::worker::{Link, Queue, WM_APP_QUIT};
use pointback_core::bundle;
use pointback_core::config::Config;
use pointback_core::engine::Engine;
use pointback_core::geom::{Point, Rect};
use pointback_core::model::{Element, RemarkSource, Session};
use pointback_core::platform::{Command, Highlight, Input, Platform, Scene};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use windows::core::{s, w};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::*;

const BUTTON: &str = "Pointback selftest button";
const STATIC: &str = "Pointback selftest text";
const VALUE: &str = "visible value 42";
const SECRET: &str = "s3cretPassw0rd";
const TITLE: &str = "Pointback selftest";
const WM_FOCUS_EDIT: u32 = WM_APP + 40;
const EM_SETSEL: u32 = 0x00B1;

/// Screen areas of the test window.
#[derive(Clone, Copy)]
struct Targets {
    window: usize,
    edit: usize,
    button: Rect,
    text: Rect,
    value: Rect,
    password: Rect,
    empty: Rect,
}

unsafe extern "system" fn target_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_FOCUS_EDIT {
        unsafe {
            let _ = SetFocus(Some(HWND(wparam.0 as *mut _)));
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn create_targets() -> Result<Targets, String> {
    let failed = |e: windows::core::Error| format!("cannot create the test window: {e}");
    unsafe {
        let instance = GetModuleHandleW(None).map_err(failed)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(target_proc),
            hInstance: instance.into(),
            lpszClassName: w!("PbSelftestTarget"),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(16 as *mut _),
            ..Default::default()
        };
        RegisterClassW(&class);
        let title = wide(TITLE);
        let window = CreateWindowExW(
            WS_EX_TOPMOST, w!("PbSelftestTarget"), pcwstr(&title), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 80, 640, 420,
            None, None, None, None,
        )
        .map_err(failed)?;
        let control = |class: windows::core::PCWSTR, text: &str, style: i32, y: i32, height: i32| {
            let text = wide(text);
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style as u32);
            let child = CreateWindowExW(
                WINDOW_EX_STYLE(0), class, pcwstr(&text), style, 30, y, 340, height, Some(window), None, None, None,
            )
            .map_err(failed)?;
            Ok::<_, String>(child)
        };
        let button = control(w!("BUTTON"), BUTTON, BS_PUSHBUTTON, 30, 48)?;
        let text = control(w!("STATIC"), STATIC, 0, 110, 24)?;
        let value = control(w!("EDIT"), VALUE, ES_AUTOHSCROLL, 170, 26)?;
        let password = control(w!("EDIT"), SECRET, ES_AUTOHSCROLL | ES_PASSWORD, 240, 26)?;
        ui::take_focus(window);
        let area = win::bounds(window);
        Ok(Targets {
            window: window.0 as usize,
            edit: value.0 as usize,
            button: win::bounds(button),
            text: win::bounds(text),
            value: win::bounds(value),
            password: win::bounds(password),
            empty: Rect::new(area.right() - 200.0, area.bottom() - 90.0, 150.0, 50.0),
        })
    }
}

fn under_wine() -> bool {
    unsafe { GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|m| GetProcAddress(m, s!("wine_get_version")).is_some()) }
}

#[derive(Default)]
struct Report {
    wine: bool,
    failed: u32,
}

impl Report {
    fn pass(&mut self, name: &str) {
        println!("PASS  {name}");
    }

    fn skip(&mut self, name: &str, why: &str) {
        println!("SKIP  {name}: {why}");
    }

    fn check(&mut self, name: &str, ok: bool, detail: impl FnOnce() -> String) {
        if ok {
            self.pass(name);
        } else {
            self.failed += 1;
            println!("FAIL  {name}: {}", detail());
        }
    }

    /// For what Wine does not implement: not a failure there.
    fn native(&mut self, name: &str, ok: bool, detail: impl FnOnce() -> String) {
        if !ok && self.wine {
            self.skip(name, &format!("not available under Wine ({})", detail()));
        } else {
            self.check(name, ok, detail);
        }
    }
}

fn wait(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn show(element: &Option<Element>) -> String {
    match element {
        Some(e) => format!("got {} \"{}\" value {:?} secure {}", e.role, e.name, e.value, e.secure),
        None => "no element".into(),
    }
}

fn check_platform(report: &mut Report, platform: &mut WinPlatform, link: &Link, t: Targets) {
    report.native("UI Automation starts", platform.uia.is_ok(), || platform.uia.as_ref().err().cloned().unwrap_or_default());

    let window = platform.active_window();
    report.check("the test window is the active window", window.as_ref().is_some_and(|w| w.id == t.window as u64), || {
        format!("got {:?}", window.as_ref().map(|w| (&w.app, &w.title)))
    });
    report.check("window title and program", window.as_ref().is_some_and(|w| w.title == TITLE && !w.app.is_empty()), || {
        format!("got {:?}", window.as_ref().map(|w| (&w.app, &w.title)))
    });

    let button = platform.element_at(t.button.center());
    report.native("element under the pointer", button.as_ref().is_some_and(|e| e.name == BUTTON), || show(&button));
    let password = platform.element_at(t.password.center());
    let hidden = password.as_ref().is_some_and(|e| e.secure && e.value.is_none() && !e.name.contains(SECRET));
    report.native("password field is marked secure, its value is not read", hidden, || {
        // Never print what was read from the field.
        password.as_ref().map_or("no element".into(), |e| format!("role {}, secure {}", e.role, e.secure))
    });
    let value = platform.element_at(t.value.center());
    report.native("edit field value", value.as_ref().is_some_and(|e| e.value.as_deref() == Some(VALUE)), || show(&value));
    let inside = platform.elements_in(t.button.expand(10.0));
    report.native("elements in an area", inside.iter().any(|e| e.name == BUTTON), || {
        format!("{} elements", inside.len())
    });
    let text = platform.text_in(t.text);
    report.native("text under a mark", text.as_ref().is_some_and(|c| c.text.contains(STATIC)), || {
        format!("got {:?}", text.as_ref().map(|c| &c.text))
    });
    let over_password = platform.text_in(t.password);
    report.check(
        "no text from the password field",
        over_password.as_ref().is_none_or(|c| !format!("{c:?}").contains(SECRET)),
        || "the protected content was returned".into(),
    );

    let edit = HWND(t.edit as *mut _);
    unsafe {
        SendMessageW(HWND(t.window as *mut _), WM_FOCUS_EDIT, Some(WPARAM(t.edit)), None);
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    wait(100);
    let selected = platform.selected_text();
    report.native("selected text", selected.as_ref().is_some_and(|c| c.text == VALUE && c.selected), || {
        format!("got {:?}", selected.as_ref().map(|c| &c.text))
    });

    // What a capture shows at a place with and without the overlay on it.
    let patch = |shot: &pointback_core::model::Screenshot| {
        let (x, y) = ((t.empty.x - shot.bounds.x) as usize, (t.empty.y - shot.bounds.y) as usize);
        let width = shot.image.width as usize;
        (0..t.empty.h as usize)
            .flat_map(|row| {
                let start = ((y + row) * width + x) * 4;
                shot.image.rgba.get(start..start + t.empty.w as usize * 4).unwrap_or_default().to_vec()
            })
            .collect::<Vec<u8>>()
    };
    let plain = platform.capture(t.empty.center());
    let scene = Scene {
        recording: true,
        highlights: vec![Highlight { rect: t.empty.expand(-4.0), label: "selftest".into(), preview: false }],
        hud: vec!["Pointback selftest".into()],
        ..Default::default()
    };
    platform.present(&scene);
    platform.flush(true);
    wait(400);
    let at = win::point_of(t.button.center());
    let hit = unsafe { WindowFromPoint(at) };
    let overlays: Vec<HWND> = win::top_windows()
        .into_iter()
        .filter(|&h| win::is_own_process(win::pid(h)) && win::class_name(h) == "Pointback.Overlay")
        .collect();
    let visible = overlays.iter().any(|&h| unsafe { IsWindowVisible(h) }.as_bool());
    report.check("overlay is shown", visible, || format!("{} overlay windows, none visible", overlays.len()));
    report.check("overlay lets the mouse through", !overlays.contains(&hit), || "the overlay takes clicks".into());
    let covered = platform.capture(t.empty.center());
    match (&plain, &covered) {
        (Ok(a), Ok(b)) => {
            let size_ok = a.image.rgba.len() == (a.image.width * a.image.height * 4) as usize;
            report.check("screen capture", size_ok && a.bounds.contains(t.button.center()) && patch(a).iter().any(|&v| v != 0), || {
                format!("{}x{} at {:?}", a.image.width, a.image.height, a.bounds)
            });
            let name = if link.hide_to_capture.load(std::sync::atomic::Ordering::SeqCst) {
                "overlay is not in captures (hidden while capturing)"
            } else {
                "overlay is not in captures"
            };
            report.native(name, patch(a) == patch(b), || "the capture changed where the overlay is".into());
        }
        (a, b) => {
            let error = a.as_ref().err().or(b.as_ref().err()).cloned().unwrap_or_default();
            report.check("screen capture", false, || error);
        }
    }
    platform.present(&Scene::default());
    platform.flush(true);
}

/// A closed loop around `area`, as a hand would draw it.
fn loop_around(area: Rect) -> Vec<Point> {
    let c = area.center();
    let (rx, ry) = (area.w / 2.0 + 18.0, area.h / 2.0 + 14.0);
    (0..=40)
        .map(|i| {
            let a = i as f64 / 40.0 * std::f64::consts::TAU;
            Point::new(c.x + rx * a.cos(), c.y + ry * a.sin())
        })
        .collect()
}

fn drive(engine: &mut Engine, platform: &mut WinPlatform, t: Targets) -> Option<Session> {
    let mut feed = |input: Input, ms: u64| {
        engine.handle(win::unix_ms(), input, platform);
        platform.flush(true);
        wait(ms);
    };
    let idle = |feed: &mut dyn FnMut(Input, u64)| (0..12).for_each(|_| feed(Input::Tick, 100));
    unsafe {
        let _ = SetForegroundWindow(HWND(t.window as *mut _));
    }
    feed(Input::Command(Command::ToggleSession), 100);
    for (area, remark) in [(t.button, "Please make this button bigger."), (t.password, "This field is fine.")] {
        let path = loop_around(area);
        feed(Input::PointerMove { pos: path[0] }, 10);
        feed(Input::ButtonDown { pos: path[0], button: 0, mark: true }, 10);
        for &pos in &path[1..] {
            feed(Input::PointerMove { pos }, 10);
        }
        feed(Input::ButtonUp { pos: path[path.len() - 1], button: 0, mark: true }, 100);
        idle(&mut feed);
        let remark = Input::Remark { text: remark.into(), source: RemarkSource::Typed, started_unix_ms: win::unix_ms() };
        feed(remark, 100);
        idle(&mut feed);
    }
    feed(Input::Command(Command::ToggleSession), 100);
    // The engine may wait a moment for spoken words before it writes the bundle.
    for _ in 0..50 {
        if engine.session().is_none() {
            break;
        }
        engine.handle(win::unix_ms(), Input::Tick, platform);
        wait(100);
    }
    engine.last_bundle().and_then(|d| bundle::load(d).ok())
}

/// Whether any stored file contains the protected content.
fn leaks(dir: &Path) -> Vec<String> {
    let wide: Vec<u8> = SECRET.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let has = |data: &[u8], what: &[u8]| data.windows(what.len()).any(|w| w == what);
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if std::fs::read(&path).is_ok_and(|d| has(&d, SECRET.as_bytes()) || has(&d, &wide)) {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

fn check_session(report: &mut Report, config: Config, platform: &mut WinPlatform, t: Targets, dir: &Path) {
    let mut engine = Engine::new(config);
    let session = drive(&mut engine, platform, t);
    report.check("the engine stopped the session", !engine.is_recording(), || "still recording".into());
    let Some(session) = session else {
        report.check("session stored", false, || "no session".into());
        return;
    };
    let bundle = engine.last_bundle().map(Path::to_path_buf);
    report.check("session stored", bundle.as_deref().is_some_and(|d| d.join("session.json").is_file()), || {
        format!("bundle {bundle:?}")
    });
    report.check("both marks recorded", session.marks.len() == 2, || format!("{} marks", session.marks.len()));
    report.check("remarks recorded", session.remarks.len() == 2, || format!("{} remarks", session.remarks.len()));
    let labels: Vec<&str> =
        session.marks.first().map(|m| m.elements.iter().map(|e| e.name.as_str()).collect()).unwrap_or_default();
    report.native("the mark names the circled button", labels.contains(&BUTTON), || format!("elements {labels:?}"));
    let missing: Vec<&str> = session
        .screenshots
        .iter()
        .filter(|s| !bundle.as_ref().is_some_and(|d| d.join(&s.file).is_file()))
        .map(|s| s.file.as_str())
        .collect();
    report.check("screenshot files exist", !session.screenshots.is_empty() && missing.is_empty(), || {
        format!("{} screenshots, missing {missing:?}", session.screenshots.len())
    });
    let saw_password = session.marks.iter().flat_map(|m| &m.elements).any(|e| e.secure);
    let leaked = leaks(dir);
    if !leaked.is_empty() {
        report.check("password is nowhere in the stored session", false, || format!("found in {leaked:?}"));
    } else if saw_password {
        report.pass("password is nowhere in the stored session");
    } else {
        report.native("password is nowhere in the stored session", false, || "the field was never captured".into());
    }
}

pub fn run(dir: &Path) -> Result<(), String> {
    win::set_dpi_aware();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let mut config = Config::default();
    config.output.dir = dir.to_string_lossy().into_owned();
    config.routing.send_on_stop = false;

    let queue = Arc::new(Queue::default());
    let link = Arc::new(Link::default());
    let (ready, started) = mpsc::channel();
    let ui_thread = {
        let (config, queue, link) = (config.clone(), queue.clone(), link.clone());
        std::thread::spawn(move || {
            let created = Host::new(&config, PathBuf::new(), queue, link, false)
                .and_then(|host| Ok((host, create_targets()?)));
            match created {
                Ok((host, targets)) => {
                    let _ = ready.send(Ok(targets));
                    host.pump();
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            }
        })
    };
    let targets = started.recv().map_err(|_| "the window thread stopped")??;
    wait(700);

    let mut report = Report { wine: under_wine(), failed: 0 };
    let mut platform = WinPlatform::new(&config, queue, link.clone());
    check_platform(&mut report, &mut platform, &link, targets);
    let engine = catch_unwind(AssertUnwindSafe(|| {
        check_session(&mut report, config, &mut platform, targets, &dir);
    }));
    report.check("the engine ran without an internal error", engine.is_ok(), || "it panicked (see above)".into());

    drop(platform);
    link.post(WM_APP_QUIT, 0);
    let _ = ui_thread.join();
    match report.failed {
        0 => Ok(()),
        n => Err(format!("{n} checks failed")),
    }
}
