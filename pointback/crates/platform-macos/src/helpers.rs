//! Small pieces of the backend without OS calls, tested on every platform.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Multiply each colour by its alpha, as CoreAnimation expects.
pub fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        // Most of an overlay is empty, and empty needs no arithmetic.
        if u32::from_ne_bytes(*pixel) == 0 {
            continue;
        }
        let alpha = u16::from(pixel[3]);
        if alpha != 255 {
            pixel[..3].iter_mut().for_each(|c| *c = ((u16::from(*c) * alpha + 127) / 255) as u8);
        }
    }
}

/// A place for one value, where a newer one replaces one not yet taken.
pub struct Latest<T>(Mutex<Option<T>>);

impl<T> Latest<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// True when the place was empty, so the reader has to be told.
    pub fn put(&self, value: T) -> bool {
        self.lock().replace(value).is_none()
    }

    pub fn take(&self) -> Option<T> {
        self.lock().take()
    }

    fn lock(&self) -> MutexGuard<'_, Option<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the last search of a window found, such as its web area.
pub struct Searched<T> {
    at: Option<Instant>,
    title: String,
    found: Option<T>,
}

impl<T> Default for Searched<T> {
    fn default() -> Self {
        Self { at: None, title: String::new(), found: None }
    }
}

impl<T> Searched<T> {
    /// Search again when the window's title changed, as it does with another
    /// tab, and otherwise every `again`: what was found before can go on
    /// answering after it has left the screen.
    pub fn get(
        &mut self,
        title: &str,
        now: Instant,
        again: Duration,
        search: impl FnOnce() -> Option<T>,
    ) -> Option<&T> {
        let same = self.title == title;
        if !same || self.at.is_none_or(|at| now.duration_since(at) >= again) {
            let found = search();
            // A search that ran out of time says nothing about the same page.
            if found.is_some() || !same {
                self.found = found;
            }
            self.at = Some(now);
            self.title = title.into();
        }
        self.found.as_ref()
    }
}

/// Paces new tries while something, such as the microphone, is gone.
#[derive(Default)]
pub struct Outage {
    since: Option<u64>,
    next: u64,
}

impl Outage {
    const RETRY_MS: u64 = 500;
    const GIVE_UP_MS: u64 = 10_000;

    /// Note that it is gone. True the first time.
    pub fn begin(&mut self, now: u64) -> bool {
        let first = self.since.is_none();
        if first {
            (self.since, self.next) = (Some(now), now);
        }
        first
    }

    /// Whether to try again now.
    pub fn due(&mut self, now: u64) -> bool {
        let due = now >= self.next;
        if due {
            self.next = now + Self::RETRY_MS;
        }
        due
    }

    pub fn too_long(&self, now: u64) -> bool {
        self.since.is_some_and(|since| now.saturating_sub(since) >= Self::GIVE_UP_MS)
    }

    pub fn end(&mut self) {
        self.since = None;
    }
}

/// The folder of the newest session in `root`. Folder names are start times.
pub fn newest_session(root: &Path) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("session.json").exists())
        .max_by(|a, b| a.file_name().cmp(&b.file_name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_by_alpha() {
        let mut rgba = [0, 0, 0, 0, 200, 100, 0, 128, 9, 9, 9, 255, 200, 200, 200, 0];
        premultiply(&mut rgba);
        assert_eq!(rgba, [0, 0, 0, 0, 100, 50, 0, 128, 9, 9, 9, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn only_the_newest_value_waits() {
        let place = Latest::new();
        assert!(place.put(1));
        assert!(!place.put(2), "the reader was already told");
        assert_eq!(place.take(), Some(2));
        assert_eq!(place.take(), None);
        assert!(place.put(3));
    }

    #[test]
    fn another_tab_is_searched_for_at_once() {
        let again = Duration::from_secs(3);
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let mut web = Searched::default();
        assert_eq!(web.get("Inbox", start, again, || Some(1)), Some(&1));
        assert_eq!(web.get("Inbox", later(1), again, || panic!("too soon")), Some(&1));
        assert_eq!(web.get("Docs", later(1), again, || Some(2)), Some(&2));
        // Two tabs with the same title.
        assert_eq!(web.get("Docs", later(5), again, || Some(3)), Some(&3));
        assert_eq!(web.get("Docs", later(9), again, || None), Some(&3));
        assert_eq!(web.get("Empty", later(9), again, || None), None);
    }

    #[test]
    fn a_missing_device_is_retried_for_a_while() {
        let mut outage = Outage::default();
        assert!(outage.begin(1000) && outage.due(1000));
        assert!(!outage.begin(1100) && !outage.due(1100));
        assert!(outage.due(1500));
        assert!(!outage.too_long(10_999));
        assert!(outage.too_long(11_000));
        outage.end();
        assert!(!outage.too_long(20_000));
        assert!(outage.begin(20_000) && outage.due(20_000));
    }

    #[test]
    fn the_newest_session_is_the_last_by_name() {
        let root = std::env::temp_dir().join(format!("pointback-newest-{}", std::process::id()));
        for (name, saved) in [("2026-01-02", true), ("2026-01-01", true), ("2026-01-03", false)] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            if saved {
                std::fs::write(root.join(name).join("session.json"), "{}").unwrap();
            }
        }
        assert_eq!(newest_session(&root), Some(root.join("2026-01-02")));
        assert_eq!(newest_session(&root.join("none")), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
