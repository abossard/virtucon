//! The queue into the worker thread and the loop that drives the engine.

use crate::platform::WinPlatform;
use crate::win;
use pointback_core::config::Config;
use pointback_core::engine::Engine;
use pointback_core::platform::{Command, Input, Platform};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Messages to the host window of the UI thread.
pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_FRAME: u32 = WM_APP + 2;
pub const WM_APP_NOTE: u32 = WM_APP + 3;
/// wparam 1 hides the overlay, 0 shows it again.
pub const WM_APP_HIDE: u32 = WM_APP + 4;
pub const WM_APP_STATE: u32 = WM_APP + 5;
pub const WM_APP_QUIT: u32 = WM_APP + 6;
/// A command that ends the session while the note box is open; wparam 1 means
/// without sending.
pub const WM_APP_STOP: u32 = WM_APP + 7;

pub enum Msg {
    Input(Input),
    Quit,
}

/// Inputs with the time they happened. Pushing never blocks for long, so the
/// input hooks can use it.
#[derive(Default)]
pub struct Queue {
    items: Mutex<VecDeque<(u64, Msg)>>,
    ready: Condvar,
}

/// At most this often is a pointer position kept while the worker is busy.
const MOVE_MS: u64 = 16;
const MAX_QUEUED: usize = 300;

fn is_move(msg: &Msg) -> bool {
    matches!(msg, Msg::Input(Input::PointerMove { .. }))
}

/// Append, merging pointer moves that arrive faster than the worker reads, so a
/// slow accessibility call cannot build a backlog.
fn enqueue(items: &mut VecDeque<(u64, Msg)>, at: u64, msg: Msg) {
    if is_move(&msg) {
        if let Some((tail_at, tail)) = items.back_mut() {
            if is_move(tail) && at.saturating_sub(*tail_at) < MOVE_MS {
                *tail = msg;
                return;
            }
        }
        if items.len() >= MAX_QUEUED {
            // A very long stall: halve the density of the queued path.
            let mut odd = false;
            items.retain(|(_, m)| {
                if !is_move(m) {
                    return true;
                }
                odd = !odd;
                odd
            });
        }
    }
    items.push_back((at, msg));
}

impl Queue {
    pub fn push(&self, input: Input) {
        self.send(Msg::Input(input));
    }

    pub fn send(&self, msg: Msg) {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        enqueue(&mut items, win::unix_ms(), msg);
        drop(items);
        self.ready.notify_one();
    }

    fn pop(&self, wait: Duration) -> Option<(u64, Msg)> {
        let items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let (mut items, _) =
            self.ready.wait_timeout_while(items, wait, |i| i.is_empty()).unwrap_or_else(|e| e.into_inner());
        items.pop_front()
    }

    fn front_time(&self) -> Option<u64> {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).front().map(|(at, _)| *at)
    }
}

/// Overlay pixels for one display; `bgra` is premultiplied, `None` hides it.
pub struct Frame {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub bgra: Option<Vec<u8>>,
}

/// What the worker and the UI thread share.
#[derive(Default)]
pub struct Link {
    host: AtomicUsize,
    /// Newest overlay frames; older unshown ones are dropped.
    pub frames: Mutex<Option<Vec<Frame>>>,
    pub recording: AtomicBool,
    /// The application window the person worked in last.
    pub last_target: AtomicUsize,
    /// The OS cannot exclude the overlay from captures; hide it instead.
    pub hide_to_capture: AtomicBool,
}

impl Link {
    pub fn set_host(&self, hwnd: HWND) {
        self.host.store(hwnd.0 as usize, Ordering::SeqCst);
    }

    pub fn host(&self) -> Option<HWND> {
        let raw = self.host.load(Ordering::SeqCst);
        (raw != 0).then_some(HWND(raw as *mut _))
    }

    pub fn post(&self, message: u32, wparam: usize) {
        if let Some(host) = self.host() {
            unsafe {
                let _ = PostMessageW(Some(host), message, WPARAM(wparam), LPARAM(0));
            }
        }
    }

    pub fn target(&self) -> Option<HWND> {
        let raw = self.last_target.load(Ordering::SeqCst);
        (raw != 0).then_some(HWND(raw as *mut _))
    }
}

/// Run the engine until `Msg::Quit`.
pub fn run(config: Config, queue: Arc<Queue>, link: Arc<Link>) {
    // Tell the UI thread to leave however this thread ends.
    struct Leave(Arc<Link>);
    impl Drop for Leave {
        fn drop(&mut self) {
            self.0.recording.store(false, Ordering::SeqCst);
            self.0.post(WM_APP_QUIT, 0);
        }
    }
    let _leave = Leave(link.clone());

    let mut platform = WinPlatform::new(&config, queue.clone(), link.clone());
    let mut engine = Engine::new(config);
    const TICK: Duration = Duration::from_millis(100);
    let mut ticked = Instant::now();
    loop {
        if ticked.elapsed() >= TICK {
            ticked = Instant::now();
            // Never later than what is still queued, so time only runs forward.
            let now = queue.front_time().map_or_else(win::unix_ms, |at| at.min(win::unix_ms()));
            engine.handle(now, Input::Tick, &mut platform);
        }
        match queue.pop(TICK.saturating_sub(ticked.elapsed())) {
            Some((at, Msg::Input(input))) => engine.handle(at, input, &mut platform),
            Some((at, Msg::Quit)) => {
                if engine.is_recording() {
                    engine.handle(at, Input::Command(Command::StopWithoutSending), &mut platform);
                }
                let _ = platform.set_listening(false, "");
                // Keep what was said last, then end the engine's wait for it
                // so that the session is written out completely.
                while let Some((at, msg)) = queue.pop(Duration::ZERO) {
                    if let Msg::Input(remark @ Input::Remark { .. }) = msg {
                        engine.handle(at, remark, &mut platform);
                    }
                }
                if engine.session().is_some() {
                    engine.handle(win::unix_ms() + 60_000, Input::Tick, &mut platform);
                }
                return;
            }
            None => {}
        }
        let recording = engine.is_recording();
        if link.recording.swap(recording, Ordering::SeqCst) != recording {
            link.post(WM_APP_STATE, 0);
        }
        platform.flush(queue.front_time().is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pointback_core::geom::Point;

    #[test]
    fn merges_fast_moves_but_keeps_the_path_and_the_clicks() {
        let mut q = VecDeque::new();
        let mv = |x| Msg::Input(Input::PointerMove { pos: Point::new(x, 0.0) });
        for i in 0..100u64 {
            enqueue(&mut q, i * 4, mv(i as f64));
        }
        assert_eq!(q.len(), 25, "one per 16 ms");
        enqueue(&mut q, 400, Msg::Input(Input::Typed));
        for i in 0..2000u64 {
            enqueue(&mut q, 500 + i * 20, mv(i as f64));
        }
        assert!(q.len() <= MAX_QUEUED);
        assert_eq!(q.iter().filter(|(_, m)| !is_move(m)).count(), 1);
    }
}
