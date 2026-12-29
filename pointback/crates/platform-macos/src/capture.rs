//! Display capture with ScreenCaptureKit, leaving out Pointback's own windows.

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGPreflightScreenCaptureAccess,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use pointback_core::model::Image;
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

/// Capture one display at its full pixel size. Blocks the calling thread; the
/// completion handlers run on ScreenCaptureKit's own queue.
pub fn display(display_id: u32, own_pid: i32) -> Result<Image, String> {
    // Asking SCK without the permission would bring up the system prompt again.
    if !CGPreflightScreenCaptureAccess() {
        return Err("Screen Recording permission is missing".into());
    }
    let (tx, rx) = channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: SCK passes either a valid object or null, for both arguments.
        match unsafe { content.as_ref() } {
            Some(content) => shoot(content, display_id, own_pid, tx.clone()),
            None => {
                let _ = tx.send(Err(describe(unsafe { error.as_ref() }, "no shareable content")));
            }
        }
    });
    // SAFETY: the block has the declared signature and is copied by SCK.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &handler,
        );
    }
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "screen capture timed out".to_string())?
}

fn describe(error: Option<&NSError>, fallback: &str) -> String {
    let detail = error.map(|e| e.localizedDescription().to_string());
    format!("screen capture: {}", detail.as_deref().unwrap_or(fallback))
}

fn shoot(content: &SCShareableContent, display_id: u32, own_pid: i32, tx: Sender<Result<Image, String>>) {
    // SAFETY: plain property reads and initializers on valid SCK objects.
    unsafe {
        let Some(display) = content.displays().iter().find(|d| d.displayID() == display_id) else {
            let _ = tx.send(Err(format!("screen capture: display {display_id} not found")));
            return;
        };
        let ours: Vec<Retained<_>> = content.applications().iter().filter(|a| a.processID() == own_pid).collect();
        let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&ours),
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
            let _ = tx.send(result);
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
