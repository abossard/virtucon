//! Cuts a stream of speech recognition results into utterances. One
//! recognition request holds one utterance; a short silence ends it.

/// Unchanged text for this long ends the utterance.
const SILENCE_MS: u64 = 1500;
/// Apple ends requests at about a minute; restart before that, at a pause if possible.
const SOFT_LIMIT_MS: u64 = 50_000;
const HARD_LIMIT_MS: u64 = 57_000;
/// How long an ended request may take to deliver its final text.
const FINAL_WAIT_MS: u64 = 2000;

#[derive(Debug, PartialEq)]
pub struct Utterance {
    pub text: String,
    pub started_unix_ms: u64,
}

struct Request {
    id: u64,
    opened: u64,
    text: String,
    started: u64,
    changed: u64,
}

#[derive(Default)]
pub struct Segmenter {
    current: Option<Request>,
    /// Ended requests waiting for their final text, with a deadline.
    ending: Vec<(Request, u64)>,
    next_id: u64,
}

impl Segmenter {
    /// A new request was started; results carry the returned id.
    pub fn open(&mut self, now: u64) -> u64 {
        self.next_id += 1;
        self.current = Some(Request { id: self.next_id, opened: now, text: String::new(), started: now, changed: now });
        self.next_id
    }

    /// True when the current request must be ended and a new one opened.
    pub fn wants_restart(&self, now: u64) -> bool {
        self.current.as_ref().is_some_and(|r| {
            let age = now.saturating_sub(r.opened);
            let quiet = now.saturating_sub(r.changed);
            if r.text.is_empty() {
                age >= SOFT_LIMIT_MS
            } else {
                quiet >= SILENCE_MS || age >= HARD_LIMIT_MS || (age >= SOFT_LIMIT_MS && quiet >= 400)
            }
        })
    }

    /// The current request was told that its audio is over.
    pub fn end_current(&mut self, now: u64) {
        if let Some(r) = self.current.take() {
            self.ending.push((r, now + FINAL_WAIT_MS));
        }
    }

    pub fn result(&mut self, id: u64, text: &str, is_final: bool, now: u64) -> Option<Utterance> {
        let text = text.trim();
        if let Some(i) = self.ending.iter().position(|(r, _)| r.id == id) {
            if !text.is_empty() {
                self.ending[i].0.text = text.into();
            }
            return if is_final { finish(self.ending.remove(i).0) } else { None };
        }
        let r = self.current.as_mut().filter(|r| r.id == id)?;
        // Some recognizers start over after a pause instead of extending.
        let mut lost = None;
        let restarted = !text.is_empty()
            && text.len() * 2 < r.text.len()
            && r.text.split_whitespace().next() != text.split_whitespace().next();
        if restarted {
            lost = Some(Utterance { text: std::mem::take(&mut r.text), started_unix_ms: r.started });
        }
        if !text.is_empty() && r.text != text {
            if r.text.is_empty() {
                r.started = now;
            }
            r.text = text.into();
            r.changed = now;
        }
        if is_final {
            let done = self.current.take().and_then(finish);
            return lost.or(done);
        }
        lost
    }

    /// Whether `id` is the request being fed now, not one already ended.
    pub fn is_current(&self, id: u64) -> bool {
        self.current.as_ref().is_some_and(|r| r.id == id)
    }

    /// The request failed; keep what it had heard.
    pub fn failed(&mut self, id: u64) -> Option<Utterance> {
        if let Some(i) = self.ending.iter().position(|(r, _)| r.id == id) {
            return finish(self.ending.remove(i).0);
        }
        if self.current.as_ref().is_some_and(|r| r.id == id) {
            return self.current.take().and_then(finish);
        }
        None
    }

    /// Give up waiting for final texts that are overdue.
    pub fn expire(&mut self, now: u64) -> Vec<Utterance> {
        let (late, waiting): (Vec<_>, Vec<_>) = self.ending.drain(..).partition(|(_, d)| now >= *d);
        self.ending = waiting;
        late.into_iter().filter_map(|(r, _)| finish(r)).collect()
    }

    pub fn has_current(&self) -> bool {
        self.current.is_some()
    }

    pub fn is_settled(&self) -> bool {
        self.current.is_none() && self.ending.is_empty()
    }

    /// Everything still held, oldest first.
    pub fn drain(&mut self) -> Vec<Utterance> {
        let ending = std::mem::take(&mut self.ending).into_iter().map(|(r, _)| r);
        ending.chain(self.current.take()).filter_map(finish).collect()
    }
}

fn finish(r: Request) -> Option<Utterance> {
    (!r.text.is_empty()).then_some(Utterance { text: r.text, started_unix_ms: r.started })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str, at: u64) -> Option<Utterance> {
        Some(Utterance { text: text.into(), started_unix_ms: at })
    }

    #[test]
    fn silence_ends_an_utterance_and_the_final_text_wins() {
        let mut s = Segmenter::default();
        let id = s.open(0);
        assert_eq!(s.result(id, "make it", false, 1000), None);
        assert_eq!(s.result(id, "make it bigger", false, 1500), None);
        assert!(!s.wants_restart(2000));
        assert!(s.wants_restart(3000));
        s.end_current(3000);
        let next = s.open(3000);
        assert_eq!(s.result(id, "Make it bigger.", true, 3200), said("Make it bigger.", 1000));
        assert_ne!(next, id);
        assert!(s.expire(10_000).is_empty());
    }

    #[test]
    fn a_missing_final_result_keeps_the_partial_text() {
        let mut s = Segmenter::default();
        let id = s.open(0);
        s.result(id, "too blue", false, 100);
        s.end_current(2000);
        assert!(s.expire(3000).is_empty());
        assert_eq!(s.expire(4000), vec![said("too blue", 100).unwrap()]);
    }

    #[test]
    fn a_reset_transcription_does_not_lose_words() {
        let mut s = Segmenter::default();
        let id = s.open(0);
        s.result(id, "this headline is far too small", false, 100);
        assert_eq!(s.result(id, "and", false, 900), said("this headline is far too small", 100));
        assert_eq!(s.drain(), vec![said("and", 900).unwrap()]);
    }

    #[test]
    fn idle_requests_restart_before_the_time_limit() {
        let mut s = Segmenter::default();
        let id = s.open(0);
        assert!(!s.wants_restart(49_000));
        assert!(s.wants_restart(50_000));
        s.end_current(50_000);
        let next = s.open(50_000);
        assert!(!s.is_current(id) && s.is_current(next));
        assert_eq!(s.failed(id), None);
        assert_eq!(s.failed(next), None);
        assert!(s.is_settled());
    }
}
