//! Display capture with ScreenCaptureKit, leaving out Pointback's own windows
//! and those of excluded apps.

use crate::screen;
use crate::shot::{await_picture, Answer, Trouble, LIMIT};
use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::{AnyThread, MainThreadMarker};
use objc2_core_foundation::{kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopRunResult, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGPreflightScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use pointback_core::config::excludes;
use pointback_core::model::Image;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

type Answers = Sender<Answer<Image>>;

/// Whether the Screen Recording permission is granted. Asking SCK without it
/// would bring up the system prompt again.
pub fn allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// What must not show in the picture.
#[derive(Clone)]
struct LeftOut {
    own_pid: i32,
    exclude: Vec<String>,
    /// Processes with windows that the engine takes as private.
    private: Vec<i32>,
}

/// Capture one display at its full pixel size. Blocks the calling thread; the
/// completion handlers run on ScreenCaptureKit's own queue.
pub fn display(display_id: u32, own_pid: i32, exclude: &[String]) -> Result<Image, Trouble> {
    // By the names of the window list too, which are what the engine goes by.
    let private = screen::windows().into_iter().filter(|w| excludes(exclude, &w.owner)).map(|w| w.pid).collect();
    let left_out = LeftOut { own_pid, exclude: exclude.to_vec(), private };
    let (tx, rx) = channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: SCK passes either a valid object or null, for both arguments.
        match unsafe { content.as_ref() } {
            Some(content) => {
                let _ = tx.send(Answer::Content);
                shoot(content, display_id, &left_out, tx.clone());
            }
            None => {
                let why = describe(unsafe { error.as_ref() }, "no shareable content");
                let _ = tx.send(Answer::Picture(Err(why)));
            }
        }
    });
    // SAFETY: the block has the declared signature and is copied by SCK.
    unsafe {
        // Apps without a window on screen too: one of their windows may appear
        // before the picture is taken.
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, false, &handler,
        );
    }
    let main = MainThreadMarker::new().is_some();
    await_picture(LIMIT, |wait| if main { run_until(&rx, wait) } else { rx.recv_timeout(wait).ok() })
}

/// Wait on the main thread. What is sent to the main queue only happens while
/// the run loop runs, so a main thread that just blocks can wait for itself.
fn run_until<T>(rx: &Receiver<T>, wait: Duration) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Ok(answer) = rx.try_recv() {
            return Some(answer);
        }
        if started.elapsed() >= wait {
            return None;
        }
        // SAFETY: reading an exported constant.
        let mode = unsafe { kCFRunLoopDefaultMode };
        if CFRunLoop::run_in_mode(mode, 0.01, true) == CFRunLoopRunResult::Finished {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn describe(error: Option<&NSError>, fallback: &str) -> String {
    let detail = error.map(|e| e.localizedDescription().to_string());
    format!("ScreenCaptureKit: {}", detail.as_deref().unwrap_or(fallback))
}

fn shoot(content: &SCShareableContent, display_id: u32, left_out: &LeftOut, tx: Answers) {
    // SAFETY: plain property reads and initializers on valid SCK objects.
    unsafe {
        let Some(display) = content.displays().iter().find(|d| d.displayID() == display_id) else {
            let why = format!("ScreenCaptureKit: display {display_id} not found");
            let _ = tx.send(Answer::Picture(Err(why)));
            return;
        };
        let apps: Vec<Retained<_>> = content
            .applications()
            .iter()
            .filter(|a| {
                let pid = a.processID();
                pid == left_out.own_pid
                    || left_out.private.contains(&pid)
                    || excludes(&left_out.exclude, &a.applicationName().to_string())
            })
            .collect();
        let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&apps),
            &NSArray::new(),
        );
        let scale = f64::from(filter.pointPixelScale()).max(1.0);
        let config = SCStreamConfiguration::new();
        config.setWidth((display.width() as f64 * scale).round() as usize);
        config.setHeight((display.height() as f64 * scale).round() as usize);
        config.setShowsCursor(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
            // SAFETY: valid or null; the image is only borrowed during this call.
            let result = autoreleasepool(|_| match image.as_ref() {
                Some(image) => pixels(image),
                None => Err(describe(error.as_ref(), "no image")),
            });
            let _ = tx.send(Answer::Picture(result));
        });
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &config, Some(&done));
    }
}

/// Redraw into sRGB RGBA rows, whatever format and color space the image has.
fn pixels(image: &CGImage) -> Result<Image, String> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    let mut rgba = vec![0u8; width * height * 4];
    // SAFETY: the context draws into `rgba`, which has the stated size and
    // outlives the context.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).ok_or("no sRGB color space")?;
        let context = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
        .ok_or("could not create a bitmap context")?;
        let all = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width as f64, height as f64));
        CGContext::draw_image(Some(&context), all, Some(image));
    }
    Ok(Image { width: width as u32, height: height as u32, rgba })
}
