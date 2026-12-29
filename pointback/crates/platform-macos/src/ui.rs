//! Menu bar item, note box and alerts. Main thread only.

use crate::perms;
use crate::worker::{now_ms, Msg};
use dispatch2::DispatchQueue;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSBackingStoreType, NSFont, NSMenu, NSMenuDelegate, NSMenuItem,
    NSPanel, NSStatusBar, NSStatusItem, NSTextDelegate, NSTextView, NSTextViewDelegate, NSVariableStatusItemLength,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{ns_string, NSObject, NSObjectProtocol, NSString, NSURL};
use pointback_core::config::{Config, Hotkeys};
use pointback_core::platform::{Command, Input};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

const EXAMPLE_CONFIG: &str = include_str!("../../../config.example.toml");

struct Ivars {
    tx: Sender<Msg>,
    sessions_dir: std::path::PathBuf,
    note_opened: Cell<u64>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PointbackController"]
    #[ivars = Ivars]
    struct Controller;

    impl Controller {
        #[unsafe(method(toggleSession:))]
        fn toggle_session(&self, _sender: Option<&AnyObject>) {
            self.command(Command::ToggleSession);
        }

        #[unsafe(method(stopWithoutSending:))]
        fn stop_without_sending(&self, _sender: Option<&AnyObject>) {
            self.command(Command::StopWithoutSending);
        }

        #[unsafe(method(addNote:))]
        fn add_note(&self, _sender: Option<&AnyObject>) {
            self.command(Command::Note);
        }

        #[unsafe(method(undoMark:))]
        fn undo_mark(&self, _sender: Option<&AnyObject>) {
            self.command(Command::Undo);
        }

        #[unsafe(method(takeSnapshot:))]
        fn take_snapshot(&self, _sender: Option<&AnyObject>) {
            self.command(Command::Snapshot);
        }

        #[unsafe(method(openSessions:))]
        fn open_sessions(&self, _sender: Option<&AnyObject>) {
            let dir = &self.ivars().sessions_dir;
            let _ = std::fs::create_dir_all(dir);
            open_path(dir);
        }

        #[unsafe(method(openConfig:))]
        fn open_config(&self, _sender: Option<&AnyObject>) {
            let path = Config::default_path();
            if !path.exists() {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&path, EXAMPLE_CONFIG);
            }
            // `-t` opens the default text editor; .toml often has no handler.
            if let Err(e) = std::process::Command::new("/usr/bin/open").arg("-t").arg(&path).status() {
                eprintln!("pointback: open {}: {e}", path.display());
            }
        }

        #[unsafe(method(showPermissions:))]
        fn show_permissions(&self, _sender: Option<&AnyObject>) {
            permissions_alert(self.mtm());
        }

        #[unsafe(method(showProblem:))]
        fn show_problem(&self, message: &NSString) {
            alert(self.mtm(), "Pointback", &message.to_string(), &["OK"]);
        }

        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _sender: Option<&AnyObject>) {
            // The worker saves a running session and then ends the app.
            let sent = self.ivars().tx.send(Msg::Quit).is_ok();
            let grace = Duration::from_secs(if sent { 10 } else { 0 });
            std::thread::spawn(move || {
                std::thread::sleep(grace);
                std::process::exit(0);
            });
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            MENU_OPEN.set(true);
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            MENU_OPEN.set(false);
        }
    }

    unsafe impl NSTextDelegate for Controller {}

    unsafe impl NSTextViewDelegate for Controller {
        /// Return adds the note, Escape puts the box away and keeps the draft.
        /// Option-Return is a line break.
        #[unsafe(method(textView:doCommandBySelector:))]
        fn do_command(&self, _view: &NSTextView, selector: Sel) -> bool {
            if selector == sel!(insertNewline:) {
                if let Some((text, started)) = take_note() {
                    let _ = self.ivars().tx.send(Msg::Note { text, started });
                }
                true
            } else if selector == sel!(cancelOperation:) {
                NOTE.with_borrow(|n| n.iter().for_each(|n| n.panel.orderOut(None)));
                true
            } else {
                false
            }
        }
    }
);

impl Controller {
    fn command(&self, command: Command) {
        let _ = self.ivars().tx.send(Msg::Input { at: now_ms(), input: Input::Command(command) });
    }
}

struct Note {
    panel: Retained<NSPanel>,
    text: Retained<NSTextView>,
}

struct Menu {
    controller: Retained<Controller>,
    status: Retained<NSStatusItem>,
    toggle: Retained<NSMenuItem>,
    in_session: Vec<Retained<NSMenuItem>>,
    /// The start and stop hotkey, shown in the menu.
    hotkey: String,
}

thread_local! {
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static NOTE: RefCell<Option<Note>> = const { RefCell::new(None) };
}

/// Run on the main thread: at once if this is it, else on the main queue. The
/// closure must not run a modal loop, which would stall the queue.
pub fn on_main(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    match MainThreadMarker::new() {
        Some(mtm) => f(mtm),
        None => DispatchQueue::main().exec_async(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                autoreleasepool(|_| f(mtm));
            }
        }),
    }
}

pub fn menu_open() -> bool {
    MENU_OPEN.get()
}

pub fn note_has_keys() -> bool {
    NOTE.with_borrow(|n| n.as_ref().is_some_and(|n| n.panel.isKeyWindow()))
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    target: Option<&AnyObject>,
    key: &str,
) -> Retained<NSMenuItem> {
    // SAFETY: the selector is implemented by the target or the responder chain.
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        );
        item.setTarget(target);
        item
    }
}

pub fn install(mtm: MainThreadMarker, tx: Sender<Msg>, sessions_dir: std::path::PathBuf, hotkeys: &Hotkeys) {
    let ivars = Ivars { tx, sessions_dir, note_opened: Cell::new(0) };
    let this = Controller::alloc(mtm).set_ivars(ivars);
    // SAFETY: NSObject's designated initializer.
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    let target: &AnyObject = &controller;

    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let add = |title: &str, action: Sel| {
        let item = item(mtm, title, action, Some(target), "");
        menu.addItem(&item);
        item
    };
    let line = || menu.addItem(&NSMenuItem::separatorItem(mtm));
    let toggle = add("", sel!(toggleSession:));
    let in_session = vec![
        add("Stop without sending", sel!(stopWithoutSending:)),
        add("Add note", sel!(addNote:)),
        add("Undo last mark", sel!(undoMark:)),
        add("Snapshot", sel!(takeSnapshot:)),
    ];
    line();
    add("Open sessions folder", sel!(openSessions:));
    add("Open config file", sel!(openConfig:));
    add("Permissions help…", sel!(showPermissions:));
    line();
    add("Quit Pointback", sel!(quitApp:));
    status.setMenu(Some(&menu));
    MENU.set(Some(Menu { controller, status, toggle, in_session, hotkey: hotkeys.toggle.clone() }));
    set_recording(mtm, false);
    edit_menu(mtm);
}

/// An accessory app shows no menu bar, but the note box needs these key
/// equivalents for copy and paste.
fn edit_menu(mtm: MainThreadMarker) {
    let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
    let entries = [
        ("Undo", sel!(undo:), "z"),
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
    ];
    for (title, action, key) in entries {
        edit.addItem(&item(mtm, title, action, None, key));
    }
    let main = NSMenu::new(mtm);
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&edit));
    main.addItem(&holder);
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&main));
}

pub fn set_recording(mtm: MainThreadMarker, recording: bool) {
    MENU.with_borrow(|menu| {
        let Some(menu) = menu else { return };
        if let Some(button) = menu.status.button(mtm) {
            button.setTitle(if recording { ns_string!("● REC") } else { ns_string!("◎") });
        }
        let title = if recording { "Stop and send" } else { "Start session" };
        menu.toggle.setTitle(&NSString::from_str(&format!("{title}  ({})", menu.hotkey)));
        menu.in_session.iter().for_each(|i| i.setEnabled(recording));
    });
}

/// Call a controller method from the run loop rather than from a dispatch
/// block, so that a modal alert does not block the main queue.
fn later(selector: Sel, argument: Option<&AnyObject>) {
    MENU.with_borrow(|menu| {
        let Some(menu) = menu else { return };
        // SAFETY: the controller implements the selector and takes the argument.
        unsafe {
            let _: () =
                msg_send![&*menu.controller, performSelector: selector, withObject: argument, afterDelay: 0.3f64];
        }
    });
}

pub fn show_permissions_soon() {
    later(sel!(showPermissions:), None);
}

pub fn show_problem(message: String) {
    on_main(move |_| {
        let message = NSString::from_str(&message);
        later(sel!(showProblem:), Some(&message));
    });
}

/// Returns the index of the pressed button.
fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> isize {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    // An accessory app's alert would otherwise open behind other windows.
    #[allow(deprecated)] // `activate` alone is often refused for background apps.
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    alert.runModal() - NSAlertFirstButtonReturn
}

fn permissions_alert(mtm: MainThreadMarker) {
    let have = perms::check();
    let missing = have.list().into_iter().find(|p| !p.0);
    let Some((.., pane)) = missing else {
        alert(mtm, "Permissions", &have.explain(), &["OK"]);
        return;
    };
    if alert(mtm, "Pointback needs permission", &have.explain(), &["Open System Settings", "Later"]) == 0 {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
    }
}

fn open_path(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().openURL(&url);
}

fn make_note(mtm: MainThreadMarker) -> Option<Note> {
    let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(440.0, 120.0));
    // A non-activating panel takes the keyboard while the application under
    // review stays in front.
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::NonactivatingPanel;
    // SAFETY: NSPanel inherits NSWindow's designated initializer.
    let panel: Retained<NSPanel> = unsafe {
        msg_send![
            NSPanel::alloc(mtm),
            initWithContentRect: frame,
            styleMask: style,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };
    // SAFETY: we keep the reference, so closing must not release it.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setTitle(ns_string!("Note: Return adds it, Esc hides"));
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false);
    panel.setLevel(objc2_app_kit::NSScreenSaverWindowLevel + 1);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    let scroll = NSTextView::scrollableTextView(mtm);
    let text = scroll.documentView()?.downcast::<NSTextView>().ok()?;
    text.setRichText(false);
    text.setFont(Some(&NSFont::systemFontOfSize(14.0)));
    MENU.with_borrow(|menu| {
        if let Some(menu) = menu {
            text.setDelegate(Some(ProtocolObject::from_ref(&*menu.controller)));
        }
    });
    panel.setContentView(Some(&scroll));
    panel.center();
    Some(Note { panel, text })
}

pub fn open_note(mtm: MainThreadMarker) {
    NOTE.with_borrow_mut(|note| {
        if note.is_none() {
            *note = make_note(mtm);
        }
        let Some(note) = note else { return };
        if note.text.string().length() == 0 {
            MENU.with_borrow(|m| m.iter().for_each(|m| m.controller.ivars().note_opened.set(now_ms())));
        }
        note.panel.makeKeyAndOrderFront(None);
        note.panel.makeFirstResponder(Some(&note.text));
    });
}

/// The note box's text and when it was begun; empties and hides the box.
pub fn take_note() -> Option<(String, u64)> {
    NOTE.with_borrow(|note| {
        let note = note.as_ref()?;
        let text = note.text.string().to_string().trim().to_string();
        note.text.setString(ns_string!(""));
        note.panel.orderOut(None);
        let started = MENU.with_borrow(|m| m.as_ref().map_or(0, |m| m.controller.ivars().note_opened.get()));
        (!text.is_empty()).then(|| (text, if started == 0 { now_ms() } else { started }))
    })
}
