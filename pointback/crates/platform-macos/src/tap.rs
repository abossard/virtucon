//! The CGEventTap on the main run loop. The callback only translates and queues.

use crate::input::{Context, Mods, Raw, Translator};
use crate::overlay::appkit_rect;
use crate::worker::{now_ms, Msg};
use crate::{perms, ui};
use objc2::rc::autoreleasepool;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags};
use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType, CGMouseButton,
};
use pointback_core::config::Config;
use pointback_core::geom::{Point, Rect};
use pointback_core::platform::Input;
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// Written by the worker after every input.
pub static RECORDING: AtomicBool = AtomicBool::new(false);
pub static INSTALLED: AtomicBool = AtomicBool::new(false);

struct State {
    translator: RefCell<Translator>,
    tx: Sender<Msg>,
    port: OnceCell<CFRetained<CFMachPort>>,
}

thread_local! {
    static SETUP: RefCell<Option<(Config, Sender<Msg>)>> = const { RefCell::new(None) };
    /// The state of the newest tap.
    static TAP: Cell<Option<&'static State>> = const { Cell::new(None) };
}

pub fn configure(config: Config, tx: Sender<Msg>) {
    SETUP.set(Some((config, tx)));
}

/// Use the hotkeys and the mark modifier of `config`, which a session start has
/// read again. Main thread only, like `ensure`.
pub fn reconfigure(config: Config) {
    if let Some(Ok(mut translator)) = TAP.get().map(|state| state.translator.try_borrow_mut()) {
        translator.configure(&config);
    }
    SETUP.with_borrow_mut(|setup| {
        if let Some((old, _)) = setup {
            *old = config;
        }
    });
}

/// Install the tap if it is not there yet. Fails without Accessibility
/// permission, so it is retried while the app runs.
pub fn ensure() {
    if INSTALLED.load(Ordering::Relaxed) {
        return;
    }
    SETUP.with_borrow(|setup| {
        let Some((config, tx)) = setup else { return };
        let state = Box::into_raw(Box::new(State {
            translator: RefCell::new(Translator::new(config)),
            tx: tx.clone(),
            port: OnceCell::new(),
        }));
        match create(state.cast()) {
            Some(port) => {
                // SAFETY: the state is never freed once a tap holds it.
                let state: &'static State = unsafe { &*state };
                let _ = state.port.set(port);
                TAP.set(Some(state));
                INSTALLED.store(true, Ordering::Relaxed);
            }
            // SAFETY: no tap holds the pointer.
            None => drop(unsafe { Box::from_raw(state) }),
        }
    });
}

fn create(state: *mut c_void) -> Option<CFRetained<CFMachPort>> {
    use CGEventType as T;
    let mask: CGEventMask = [
        T::LeftMouseDown,
        T::LeftMouseUp,
        T::RightMouseDown,
        T::RightMouseUp,
        T::OtherMouseDown,
        T::OtherMouseUp,
        T::MouseMoved,
        T::LeftMouseDragged,
        T::RightMouseDragged,
        T::OtherMouseDragged,
        T::KeyDown,
        T::KeyUp,
        T::ScrollWheel,
    ]
    .iter()
    .fold(0, |mask, t| mask | (1 << t.0));
    // SAFETY: `callback` matches the signature and `state` stays valid.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(callback),
            state,
        )
    }?;
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)?;
    // SAFETY: reading an exported constant.
    CFRunLoop::main()?.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    CGEvent::tap_enable(&port, true);
    Some(port)
}

/// For the self test: whether an active tap can be created.
pub fn probe() -> bool {
    unsafe extern "C-unwind" fn pass(
        _: CGEventTapProxy,
        _: CGEventType,
        event: NonNull<CGEvent>,
        _: *mut c_void,
    ) -> *mut CGEvent {
        event.as_ptr()
    }
    // SAFETY: the callback needs no state, and the tap is invalidated at once.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::Default,
            1 << CGEventType::MouseMoved.0,
            Some(pass),
            std::ptr::null_mut(),
        )
    };
    port.inspect(|p| p.invalidate()).is_some()
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    state: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `state` is the pointer given to `tap_create`; the event is valid
    // for the duration of the call.
    let (state, borrowed) = unsafe { (&*state.cast::<State>(), event.as_ref()) };
    // Unwinding into CoreGraphics is not allowed; on a bug the event passes.
    let swallow =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| autoreleasepool(|_| state.handle(kind, borrowed))));
    if swallow.unwrap_or(false) {
        std::ptr::null_mut()
    } else {
        event.as_ptr()
    }
}

impl State {
    fn send(&self, input: Option<Input>) {
        if let Some(input) = input {
            let _ = self.tx.send(Msg::Input { at: now_ms(), input });
        }
    }

    fn handle(&self, kind: CGEventType, event: &CGEvent) -> bool {
        let Ok(mut translator) = self.translator.try_borrow_mut() else { return false };
        if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
            // An active tap whose permission was taken away can freeze all input,
            // so it goes; `ensure` makes a new one once it is granted again.
            let trusted = perms::trusted();
            if let Some(port) = self.port.get() {
                if trusted {
                    CGEvent::tap_enable(port, true);
                } else {
                    port.invalidate();
                    INSTALLED.store(false, Ordering::Relaxed);
                    let text = "Accessibility was taken away: marks, clicks and keys are not recorded";
                    self.send(Some(Input::Notice { text: text.into() }));
                }
            }
            // The release of a swallowed drag may have gone past meanwhile.
            let pressed = CGEventSource::button_state(CGEventSourceStateID::HIDSystemState, CGMouseButton::Left);
            self.send(translator.resync(trusted && pressed));
            return false;
        }
        let Some(mtm) = MainThreadMarker::new() else { return false };
        let location = CGEvent::location(Some(event));
        let pos = Point::new(location.x, location.y);
        let field = |f| CGEvent::integer_value_field(Some(event), f);
        let flags = CGEvent::flags(Some(event));
        let mods = Mods {
            ctrl: flags.contains(CGEventFlags::MaskControl),
            alt: flags.contains(CGEventFlags::MaskAlternate),
            shift: flags.contains(CGEventFlags::MaskShift),
            meta: flags.contains(CGEventFlags::MaskCommand),
        };
        let button = match kind {
            CGEventType::LeftMouseDown | CGEventType::LeftMouseUp => 0,
            CGEventType::RightMouseDown | CGEventType::RightMouseUp => 1,
            _ => 2,
        };
        let code = field(CGEventField::KeyboardEventKeycode) as u16;
        let raw = match kind {
            CGEventType::MouseMoved
            | CGEventType::LeftMouseDragged
            | CGEventType::RightMouseDragged
            | CGEventType::OtherMouseDragged => Raw::Move { pos },
            CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown => {
                // A new press while a drag is still open: its release was lost.
                if button == 0 && translator.is_marking() {
                    self.send(translator.resync(false));
                }
                Raw::Down { pos, button, mods }
            }
            CGEventType::LeftMouseUp | CGEventType::RightMouseUp | CGEventType::OtherMouseUp => Raw::Up { pos, button },
            // CoreGraphics counts up and left as positive; the engine gets the
            // signs the Windows backend uses: down and right.
            CGEventType::ScrollWheel => Raw::Scroll {
                pos,
                dx: -field(CGEventField::ScrollWheelEventPointDeltaAxis2) as f64,
                dy: -field(CGEventField::ScrollWheelEventPointDeltaAxis1) as f64,
            },
            CGEventType::KeyDown => {
                // The character is only looked at for key combinations.
                let ch = (mods.ctrl || mods.alt || mods.meta).then(|| layout_char(event)).flatten();
                let repeat = field(CGEventField::KeyboardEventAutorepeat) != 0;
                Raw::KeyDown { code, ch, mods, repeat }
            }
            CGEventType::KeyUp => Raw::KeyUp { code },
            _ => return false,
        };
        let app = NSApplication::sharedApplication(mtm);
        let keys = matches!(raw, Raw::KeyDown { .. });
        let verdict = translator.handle(
            raw,
            Context {
                recording: RECORDING.load(Ordering::Relaxed),
                own_ui: !keys && (ui::menu_open() || over_own_window(&app, location)),
                own_keys: keys && (app.isActive() || ui::note_has_keys()),
                now_ms: now_ms(),
            },
        );
        self.send(verdict.input);
        verdict.swallow
    }
}

/// The key's character in the current keyboard layout, without modifiers.
fn layout_char(event: &CGEvent) -> Option<char> {
    let event = NSEvent::eventWithCGEvent(event)?;
    let text = event.charactersByApplyingModifiers(NSEventModifierFlags::empty())?;
    text.to_string().chars().next()
}

/// Over one of our windows that takes clicks: status item, note box, alert.
fn over_own_window(app: &NSApplication, at: CGPoint) -> bool {
    let p = appkit_rect(Rect::new(at.x, at.y, 0.0, 0.0)).origin;
    app.windows().iter().any(|w| {
        let f = w.frame();
        w.isVisible()
            && !w.ignoresMouseEvents()
            && p.x >= f.origin.x
            && p.x <= f.origin.x + f.size.width
            && p.y >= f.origin.y
            && p.y <= f.origin.y + f.size.height
    })
}
