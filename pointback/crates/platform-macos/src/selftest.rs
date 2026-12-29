//! Checks against the real system. A missing permission is SKIP, not FAIL, so
//! it can run on a build server.

use crate::worker::{now_ms, MacPlatform, Msg};
use crate::{overlay, perms, screen, speech, tap};
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop};
use objc2_core_graphics::CGSessionCopyCurrentDictionary;
use pointback_core::config::Config;
use pointback_core::engine::Engine;
use pointback_core::geom::{Point, Rect};
use pointback_core::platform::{Command, Highlight, Input, Platform, Scene};
use pointback_core::{model::RemarkSource, render};
use std::path::Path;
use std::time::Duration;

enum Outcome {
    Pass(String),
    Skip(String),
    Fail(String),
}
use Outcome::{Fail, Pass, Skip};

#[derive(Default)]
struct Report {
    failed: u32,
}

impl Report {
    fn check(&mut self, name: &str, test: impl FnOnce() -> Outcome) {
        let outcome = autoreleasepool(|_| std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)))
            .unwrap_or_else(|_| Fail("panicked, see above".into()));
        match outcome {
            Pass(detail) => println!("PASS {name}: {detail}"),
            Skip(why) => println!("SKIP {name}: {why}"),
            Fail(why) => {
                println!("FAIL {name}: {why}");
                self.failed += 1;
            }
        }
    }
}

/// Let AppKit put windows on screen.
fn pump(seconds: f64) {
    // SAFETY: reading an exported constant.
    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, seconds, false);
}

pub fn run(dir: &Path) -> Result<(), String> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(90));
        println!("FAIL selftest: still running after 90 seconds");
        std::process::exit(1);
    });
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut report = Report::default();
    if CGSessionCopyCurrentDictionary().is_none() {
        println!("SKIP everything: no graphical login session");
        return Ok(());
    }
    let mtm = MainThreadMarker::new().ok_or("selftest must run on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();

    let have = perms::check();
    for (granted, name, purpose, _) in have.list() {
        report.check(&format!("permission {name}"), || {
            if granted {
                Pass("granted".into())
            } else {
                Skip(format!("not granted (needed for {purpose})"))
            }
        });
    }

    let (tx, _rx) = std::sync::mpsc::channel::<Msg>();
    let mut platform = MacPlatform::new(tx);
    let displays = screen::displays();
    report.check("displays", || match displays.as_slice() {
        [] => Skip("none".into()),
        all => Pass(
            all.iter().map(|d| format!("{}x{} @{}", d.bounds.w, d.bounds.h, d.scale)).collect::<Vec<_>>().join(", "),
        ),
    });
    let mut window = None;
    report.check("window info", || {
        window = platform.active_window();
        match &window {
            Some(w) => Pass(format!("{} '{}' {:?}", w.app, w.title, w.bounds)),
            None => Skip("no ordinary window on screen".into()),
        }
    });
    let middle = window.as_ref().map(|w| w.bounds.center());
    report.check("window at a point", || {
        let Some(p) = middle else { return Skip("no ordinary window on screen".into()) };
        match platform.window_at(p) {
            Some(w) => Pass(format!("{} '{}' {:?}", w.app, w.title, w.bounds)),
            None => Fail("no window at the centre of the active one".into()),
        }
    });
    report.check("elements", || {
        let Some(p) = middle.filter(|_| have.accessibility) else {
            return Skip("needs Accessibility and a window".into());
        };
        let at = platform.element_at(p);
        let around = platform.elements_in(Rect::new(p.x - 100.0, p.y - 100.0, 200.0, 200.0));
        match at {
            Some(e) => Pass(format!("{} '{}' at the centre, {} around it", e.role, e.name, around.len())),
            None if !around.is_empty() => Pass(format!("{} around the centre", around.len())),
            None => Fail("no accessibility element in the active window".into()),
        }
    });
    let spot = middle.or_else(|| displays.first().map(|d| d.bounds.center())).unwrap_or(Point::new(100.0, 100.0));
    report.check("screen capture", || {
        if !have.screen_recording {
            return Skip("needs Screen Recording".into());
        }
        match platform.capture(spot) {
            Ok(shot) => {
                let file = dir.join("selftest-capture.png");
                match render::save_png(&shot.image, &file) {
                    Ok(()) => {
                        let how = platform.capture_note().map_or_else(String::new, |why| {
                            format!(" with /usr/sbin/screencapture, because {why}")
                        });
                        Pass(format!("{}x{} to {}{how}", shot.image.width, shot.image.height, file.display()))
                    }
                    Err(e) => Fail(format!("{}: {e}", file.display())),
                }
            }
            Err(e) => Fail(e),
        }
    });
    report.check("overlay", || {
        if displays.is_empty() {
            return Skip("no display".into());
        }
        let highlight = Highlight {
            rect: Rect::new(spot.x - 50.0, spot.y - 25.0, 100.0, 50.0),
            label: "selftest".into(),
            preview: false,
        };
        platform.present(&Scene { recording: true, highlights: vec![highlight], ..Scene::default() });
        platform.draw();
        pump(0.5);
        let ours = overlay::window_numbers();
        let on_screen = screen::windows().iter().filter(|w| ours.contains(&(w.id as isize))).count();
        platform.present(&Scene::default());
        platform.draw();
        pump(0.2);
        if on_screen == displays.len() {
            Pass(format!("{on_screen} window(s) on screen"))
        } else {
            Fail(format!("{on_screen} of {} overlay windows on screen", displays.len()))
        }
    });
    report.check("event tap", || {
        if !have.accessibility {
            Skip("needs Accessibility".into())
        } else if tap::probe() {
            Pass("created".into())
        } else {
            Fail("could not be created".into())
        }
    });
    report.check("voice", || match speech::check() {
        Ok(()) => Pass("usage strings present, not denied".into()),
        Err(why) => Skip(why),
    });
    report.check("session", || {
        let mut config = Config::default();
        config.output.dir = dir.to_string_lossy().into_owned();
        config.routing.send_on_stop = false;
        let mut engine = Engine::new(config);
        let mut send = |input| {
            engine.handle(now_ms(), input, &mut platform);
            pump(0.1);
        };
        let from = Point::new(spot.x - 40.0, spot.y - 20.0);
        let to = Point::new(spot.x + 40.0, spot.y + 20.0);
        send(Input::Command(Command::ToggleSession));
        send(Input::ButtonDown { pos: from, button: 0, mark: true });
        send(Input::PointerMove { pos: to });
        send(Input::ButtonUp { pos: to, button: 0, mark: true });
        send(Input::Remark { text: "selftest".into(), source: RemarkSource::Typed, started_unix_ms: now_ms() });
        send(Input::Tick);
        send(Input::Command(Command::StopWithoutSending));
        match engine.last_bundle() {
            Some(bundle) if bundle.join("session.json").exists() => Pass(bundle.display().to_string()),
            _ => Fail("no session was written".into()),
        }
    });
    overlay::hide();

    match report.failed {
        0 => Ok(()),
        n => Err(format!("{n} check(s) failed")),
    }
}
