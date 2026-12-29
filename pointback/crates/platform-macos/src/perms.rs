//! The three privacy permissions the app needs.

use objc2_application_services::{kAXTrustedCheckOptionPrompt, AXIsProcessTrusted, AXIsProcessTrustedWithOptions};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained};
use objc2_core_graphics::{
    CGPreflightListenEventAccess, CGPreflightScreenCaptureAccess, CGRequestListenEventAccess,
    CGRequestScreenCaptureAccess,
};

#[derive(Clone, Copy)]
pub struct Permissions {
    pub accessibility: bool,
    pub input_monitoring: bool,
    pub screen_recording: bool,
}

/// Whether Accessibility is granted right now.
pub fn trusted() -> bool {
    // SAFETY: no arguments, no preconditions.
    unsafe { AXIsProcessTrusted() }
}

pub fn check() -> Permissions {
    Permissions {
        accessibility: trusted(),
        input_monitoring: CGPreflightListenEventAccess(),
        screen_recording: CGPreflightScreenCaptureAccess(),
    }
}

/// Show the system's prompts for what is missing.
pub fn request(have: Permissions) {
    if !have.accessibility {
        // SAFETY: the options dictionary maps the documented key to a boolean.
        unsafe {
            let options = CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
            let options = CFRetained::cast_unchecked::<CFDictionary>(options);
            AXIsProcessTrustedWithOptions(Some(&options));
        }
    }
    if !have.input_monitoring {
        CGRequestListenEventAccess();
    }
    if !have.screen_recording {
        CGRequestScreenCaptureAccess();
    }
}

impl Permissions {
    pub fn all(self) -> bool {
        self.accessibility && self.input_monitoring && self.screen_recording
    }

    /// Names of what is not granted.
    pub fn missing(self) -> Vec<&'static str> {
        self.list().into_iter().filter(|p| !p.0).map(|p| p.1).collect()
    }

    /// (granted, name, what it is for, System Settings pane)
    pub fn list(self) -> [(bool, &'static str, &'static str, &'static str); 3] {
        [
            (
                self.accessibility,
                "Accessibility",
                "marking by dragging, hotkeys, element names and text",
                "Privacy_Accessibility",
            ),
            (
                self.input_monitoring,
                "Input Monitoring",
                "seeing clicks, scrolling and shortcuts",
                "Privacy_ListenEvent",
            ),
            (self.screen_recording, "Screen & System Audio Recording", "screenshots", "Privacy_ScreenCapture"),
        ]
    }

    pub fn explain(self) -> String {
        let mut text =
            String::from("Pointback records what you point at. Under System Settings > Privacy & Security:\n");
        for (granted, name, purpose, _) in self.list() {
            let state = if granted { "allowed" } else { "MISSING" };
            text.push_str(&format!("\n{name}: {state}\n    for {purpose}"));
        }
        if !self.all() {
            text.push_str(
                "\n\nAllow Pointback in each missing list, then quit and reopen it. \
                 After an update, remove and add it again if it still shows as missing.",
            );
        }
        text
    }
}
