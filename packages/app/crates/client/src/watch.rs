//! The newest value of one subject: written by the engine's thread, read by the windows'.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};

struct Shared<T> {
    /// How many values there have been, and the newest.
    newest: Mutex<(u64, Option<Arc<T>>)>,
    watching: AtomicUsize,
}

/// The side that writes.
pub struct Watch<T>(Arc<Shared<T>>);

impl<T> Clone for Watch<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for Watch<T> {
    fn default() -> Self {
        Self(Arc::new(Shared {
            newest: Mutex::new((0, None)),
            watching: AtomicUsize::new(0),
        }))
    }
}

impl<T> Watch<T> {
    /// Whether anybody looks: for nobody, nothing is made.
    pub fn watched(&self) -> bool {
        self.0.watching.load(SeqCst) > 0
    }

    pub fn publish(&self, value: T) {
        let mut newest = self.0.newest.lock().unwrap_or_else(PoisonError::into_inner);
        *newest = (newest.0 + 1, Some(Arc::new(value)));
    }

    pub fn subscribe(&self) -> Watching<T> {
        self.0.watching.fetch_add(1, SeqCst);
        Watching {
            shared: self.0.clone(),
            seen: 0,
        }
    }
}

/// One reader. While it lives the subject counts as watched.
pub struct Watching<T> {
    shared: Arc<Shared<T>>,
    seen: u64,
}

impl<T> Watching<T> {
    /// The newest value, if it has not been taken here before.
    pub fn take(&mut self) -> Option<Arc<T>> {
        let newest = self.shared.newest.lock().unwrap_or_else(PoisonError::into_inner);
        if newest.0 == self.seen {
            return None;
        }
        self.seen = newest.0;
        newest.1.clone()
    }
}

impl<T> Drop for Watching<T> {
    fn drop(&mut self) {
        self.shared.watching.fetch_sub(1, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_gets_the_newest_once_and_counts_while_it_lives() {
        let watch = Watch::default();
        assert!(!watch.watched());
        let mut reader = watch.subscribe();
        assert!(watch.watched() && reader.take().is_none());
        watch.publish(1);
        watch.publish(2);
        assert_eq!(reader.take().as_deref(), Some(&2));
        assert!(reader.take().is_none());
        assert_eq!(watch.subscribe().take().as_deref(), Some(&2), "a later reader starts with the newest");
        drop(reader);
        assert!(!watch.watched());
    }
}
