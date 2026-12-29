//! One borderless, click-through window per display, above ordinary windows on
//! all Spaces. Main thread only, except `present`.

use crate::helpers::Latest;
use crate::{screen, ui};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSScreenSaverWindowLevel, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_quartz_core::{CALayer, CATransaction};
use pointback_core::geom::Rect;
use pointback_core::model::Image;
use std::cell::RefCell;
use std::sync::mpsc::channel;
use std::time::Duration;

/// The picture for one display. `image.rgba` is premultiplied.
pub struct Frame {
    pub bounds: Rect,
    pub image: Image,
}

struct Cover {
    bounds: Rect,
    window: Retained<NSWindow>,
    layer: Retained<CALayer>,
}

/// The newest picture not yet on screen; no frames means hidden.
static NEXT: Latest<Vec<Frame>> = Latest::new();

thread_local! {
    static COVERS: RefCell<Vec<Cover>> = const { RefCell::new(Vec::new()) };
}

/// AppKit's frame for a rectangle in screen coordinates. AppKit has its origin
/// at the bottom left of the main display.
pub fn appkit_rect(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x, screen::main_height() - r.y - r.h), CGSize::new(r.w, r.h))
}

fn cover(mtm: MainThreadMarker, bounds: Rect) -> Option<Cover> {
    // SAFETY: standard window creation; it must not release itself on close
    // because we hold the reference.
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            appkit_rect(bounds),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setIgnoresMouseEvents(true);
    window.setHasShadow(false);
    window.setLevel(NSScreenSaverWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    let view = window.contentView()?;
    // A layer-hosting view (layer first, then wantsLayer), so that AppKit
    // leaves the contents to us.
    let layer = CALayer::new();
    view.setLayer(Some(&layer));
    view.setWantsLayer(true);
    Some(Cover { bounds, window, layer })
}

fn cg_image(image: &Image) -> Option<CFRetained<CGImage>> {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || image.rgba.len() != w * h * 4 {
        return None;
    }
    let data = CFData::from_bytes(&image.rgba);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: the provider holds exactly w * h * 4 bytes; no decode array.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        CGImage::new(
            w,
            h,
            8,
            32,
            w * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// Put a picture on screen, from any thread. A busy main thread gets only the
/// newest one: a queue of full screen pictures would delay the event tap, which
/// shares that thread.
pub fn present(frames: Vec<Frame>) {
    if NEXT.put(frames) {
        ui::on_main(|mtm| match NEXT.take() {
            Some(frames) if frames.is_empty() => hide(),
            Some(frames) => show(mtm, &frames),
            None => {}
        });
    }
}

fn show(mtm: MainThreadMarker, frames: &[Frame]) {
    COVERS.with_borrow_mut(|covers| {
        // Displays were added, removed or rearranged.
        if covers.len() != frames.len() || covers.iter().zip(frames).any(|(c, f)| c.bounds != f.bounds) {
            covers.iter().for_each(|c| c.window.close());
            *covers = frames.iter().filter_map(|f| cover(mtm, f.bounds)).collect();
        }
        for (cover, frame) in covers.iter().zip(frames) {
            let Some(image) = cg_image(&frame.image) else { continue };
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            // SAFETY: a CGImage is a documented type for layer contents.
            unsafe { cover.layer.setContents(Some((**image).as_ref())) };
            CATransaction::commit();
            cover.window.orderFrontRegardless();
        }
    });
}

pub fn hide() {
    COVERS.with_borrow(|covers| covers.iter().for_each(|c| c.window.orderOut(None)));
}

/// Run `take` with the overlay off the screen, for a way of taking pictures
/// that cannot leave it out. The caller presents it again.
pub fn without<T>(take: impl FnOnce() -> T) -> T {
    let (gone, wait) = channel();
    ui::on_main(move |_| {
        hide();
        CATransaction::flush();
        let _ = gone.send(());
    });
    // A busy main thread must not stop the picture.
    let _ = wait.recv_timeout(Duration::from_millis(500));
    // The window server takes a moment.
    std::thread::sleep(Duration::from_millis(100));
    take()
}

pub fn window_numbers() -> Vec<isize> {
    COVERS
        .with_borrow(|covers| covers.iter().filter(|c| c.window.isVisible()).map(|c| c.window.windowNumber()).collect())
}
