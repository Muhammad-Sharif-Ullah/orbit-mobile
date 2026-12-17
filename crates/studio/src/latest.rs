//! One job at a time, and only the newest of what came meanwhile: pictures that arrive faster
//! than they can be decoded are skipped, and the one being decoded is always finished.

#[derive(Debug)]
pub struct Latest<T> {
    busy: Option<u64>,
    waiting: Option<(u64, T)>,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self { busy: None, waiting: None }
    }
}

impl<T> Latest<T> {
    /// Returns the item when it should be worked on now. `key` says whether two items are the same.
    pub fn offer(&mut self, key: u64, item: T) -> Option<T> {
        match self.busy {
            None => {
                self.busy = Some(key);
                Some(item)
            }
            Some(k) => {
                self.waiting = (k != key).then_some((key, item));
                None
            }
        }
    }

    /// The job ended: what to work on next.
    pub fn done(&mut self) -> Option<(u64, T)> {
        let next = self.waiting.take();
        self.busy = next.as_ref().map(|(k, _)| *k);
        next
    }

    /// Forget everything; the job under way no longer counts (do not call `done` for it).
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_job_is_finished_and_then_only_the_newest_is_taken() {
        let mut l = Latest::default();
        assert_eq!(l.offer(1, "a"), Some("a"));
        assert_eq!(l.offer(1, "a"), None);
        assert_eq!(l.offer(2, "b"), None);
        assert_eq!(l.offer(3, "c"), None);
        assert_eq!(l.done(), Some((3, "c")));
        assert_eq!(l.done(), None);
        assert_eq!(l.offer(4, "d"), Some("d"));
    }

    #[test]
    fn going_back_to_the_picture_under_way_drops_the_one_waiting() {
        let mut l = Latest::default();
        l.offer(1, "a");
        l.offer(2, "b");
        assert_eq!(l.offer(1, "a"), None);
        assert_eq!(l.done(), None);
    }

    #[test]
    fn after_clear_the_next_one_starts_at_once() {
        let mut l = Latest::default();
        l.offer(1, "a");
        l.offer(2, "b");
        l.clear();
        assert_eq!(l.offer(2, "b"), Some("b"));
    }
}
