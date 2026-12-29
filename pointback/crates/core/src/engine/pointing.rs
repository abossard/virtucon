//! Where the person was pointing. A remark needs no mark, and speech arrives
//! after it was said, when the pointer and the screen may have moved on. So a
//! short history is kept, and a remark looks its own start up in it.

use crate::geom::Point;
use crate::model::{Element, Millis, Screenshot, WindowInfo};
use std::collections::VecDeque;
use std::sync::Arc;

const KEEP_MS: Millis = 120_000;
/// The pointer and the screen are read once nothing happened for this long.
const REST_MS: Millis = 400;
/// Never more often than this.
const GAP_MS: Millis = 1000;
/// A pointer that was still moving when the words began may take this long to
/// arrive at what is meant.
const ARRIVES_MS: Millis = 5000;
/// A typed note belongs to the moment its box was asked for.
const NOTE_MS: Millis = 2000;
/// Screen units within which the pointer counts as being at the same place.
const NEAR: f64 = 16.0;
const MAX_MOMENTS: usize = 64;
/// Full screens are large: older ones are let go.
const MAX_PICTURES: usize = 6;

/// A screenshot with its content hash.
pub(super) type Picture = (u64, Arc<Screenshot>);

/// What was pointed at, at one point in time.
#[derive(Clone)]
pub(super) struct Moment {
    pub at: Millis,
    pub pos: Option<Point>,
    pub element: Option<Element>,
    /// The window in front.
    pub window: Option<WindowInfo>,
    pub picture: Option<Picture>,
}

/// What a remark gets to know about its start.
#[derive(Default)]
pub(super) struct Pointed {
    pub pos: Option<Point>,
    pub element: Option<Element>,
    /// When it was taken, for which window, and the picture.
    pub picture: Option<(Millis, Option<WindowInfo>, Picture)>,
}

#[derive(Default)]
pub(super) struct Pointing {
    path: VecDeque<(Millis, Point)>,
    moments: VecDeque<Moment>,
    /// Kept apart, since typing a note can take long.
    noted: Option<Moment>,
    /// Something happened since the newest moment.
    stale: bool,
    active_at: Millis,
}

impl Pointing {
    pub fn moved(&mut self, t: Millis, pos: Point) {
        if self.path.back().is_some_and(|s| s.1.distance(pos) < 2.0) {
            return;
        }
        self.path.push_back((t, pos));
        // The newest sample before the cut still says where the pointer was then.
        while self.path.get(1).is_some_and(|s| s.0 + KEEP_MS < t) {
            self.path.pop_front();
        }
        let rested_at = self.moments.back().and_then(|m| m.pos);
        // A hand that only trembles on the same spot stays at rest.
        if rested_at.is_none_or(|p| p.distance(pos) > NEAR / 2.0) {
            self.acted(t);
        }
    }

    /// A click, key or scroll, or another window: wait until it settles.
    pub fn acted(&mut self, t: Millis) {
        self.stale = true;
        self.active_at = t;
    }

    /// The screen changed a little by itself, such as a title.
    pub fn changed(&mut self) {
        self.stale = true;
    }

    /// Whether it is time for a new moment.
    pub fn rested(&self, t: Millis) -> bool {
        self.stale && t >= self.active_at + REST_MS && self.moments.back().is_none_or(|m| t >= m.at + GAP_MS)
    }

    pub fn push(&mut self, mut moment: Moment) {
        self.stale = false;
        // Equal screens are held in memory once, also when others came between,
        // as with a blinking text caret.
        if let Some(new) = &mut moment.picture {
            if let Some(old) = self.moments.iter().filter_map(|m| m.picture.as_ref()).find(|p| p.0 == new.0) {
                *new = old.clone();
            }
        }
        let t = moment.at;
        self.moments.push_back(moment);
        while self.moments.len() > MAX_MOMENTS || self.moments.get(1).is_some_and(|m| m.at + KEEP_MS < t) {
            self.moments.pop_front();
        }
        let mut kept: Vec<u64> = Vec::new();
        for m in self.moments.iter_mut().rev() {
            let Some(&(key, _)) = m.picture.as_ref() else { continue };
            if !kept.contains(&key) {
                if kept.len() == MAX_PICTURES {
                    m.picture = None;
                    continue;
                }
                kept.push(key);
            }
        }
    }

    pub fn note(&mut self, moment: Moment) {
        self.noted = Some(moment);
    }

    /// Drop the history, which no later words may reach back into. A note
    /// already being typed keeps what it was opened with.
    pub fn forget(&mut self) {
        self.path.clear();
        self.moments.clear();
    }

    /// What was pointed at when words from `at` to `end` began. Only moments
    /// that `about` accepts by their front window count: what was read from a
    /// window that was left must not pass for part of another one.
    pub fn find(
        &self,
        at: Millis,
        end: Millis,
        typed: bool,
        about: impl Fn(Option<&WindowInfo>) -> bool,
    ) -> Pointed {
        let noted = self.noted.as_ref().filter(|n| typed && n.at.abs_diff(at) <= NOTE_MS);
        if let Some(noted) = noted.filter(|n| about(n.window.as_ref())) {
            return Pointed {
                pos: noted.pos,
                element: noted.element.clone(),
                picture: noted.picture.clone().map(|p| (noted.at, noted.window.clone(), p)),
            };
        }
        let then = self.path.iter().rev().find(|s| s.0 <= at).map(|s| s.1);
        let moments = || self.moments.iter().filter(|m| about(m.window.as_ref()));
        let before = moments().rev().find(|m| m.at <= at);
        let resting = before.filter(|m| match (m.pos, then) {
            (Some(a), Some(b)) => a.distance(b) <= NEAR,
            (a, b) => a == b,
        });
        // Else the first place the pointer came to rest while speaking.
        let arrived = || {
            let until = end.min(at + ARRIVES_MS);
            moments().find(|m| m.at > at && m.at <= until && m.pos.is_some())
        };
        let chosen = resting.or_else(arrived);
        let picture = chosen.into_iter().chain(before).find_map(|m| {
            let picture = m.picture.clone()?;
            Some((m.at, m.window.clone(), picture))
        });
        Pointed {
            pos: if resting.is_some() { then } else { chosen.and_then(|m| m.pos).or(then) },
            element: chosen.and_then(|m| m.element.clone()),
            picture,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn a_blinking_screen_is_not_held_in_memory_again_and_again() {
        let mut pointing = Pointing::default();
        // A text caret: the screen goes back and forth between two states.
        for i in 0..40 {
            let picture = Some((i % 2, Arc::new(Screenshot::default())));
            pointing.push(Moment { at: i * GAP_MS, pos: None, element: None, window: None, picture });
        }
        let held: HashSet<_> =
            pointing.moments.iter().filter_map(|m| m.picture.as_ref()).map(|p| Arc::as_ptr(&p.1)).collect();
        assert_eq!(held.len(), 2);
    }
}
