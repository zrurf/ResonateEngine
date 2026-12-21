//! Completion counters and tokens
//!
//! A counter starts at a positive count and reaches zero after the matching
//! number of completions. Subscribers registered on a counter run once when it
//! reaches zero; tasks use this to enqueue dependents without blocking workers.

use core::fmt;
use parking_lot::{Condvar, Mutex, MutexGuard};
use std::sync::Arc;

struct CounterState {
    count: usize,
    subscribers: Vec<Box<dyn FnOnce() + Send + 'static>>,
}

struct CounterInner {
    state: Mutex<CounterState>,
    condvar: Condvar,
}

/// Reference-counted completion counter.
#[derive(Clone)]
pub struct Counter {
    inner: Arc<CounterInner>,
}

impl fmt::Debug for Counter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Counter")
            .field("count", &self.count())
            .finish()
    }
}

impl Counter {
    /// Create a counter with `count` pending completions.
    pub fn new(count: usize) -> Self {
        Self {
            inner: Arc::new(CounterInner {
                state: Mutex::new(CounterState {
                    count,
                    subscribers: Vec::new(),
                }),
                condvar: Condvar::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, CounterState> {
        self.inner.state.lock()
    }

    /// Current pending count.
    pub fn count(&self) -> usize {
        self.lock().count
    }

    /// Whether the counter has reached zero.
    pub fn is_zero(&self) -> bool {
        self.count() == 0
    }

    /// Create a token that decrements this counter once when completed or dropped.
    pub fn completion_token(&self) -> CompletionToken {
        CompletionToken {
            counter: self.clone(),
            completed: false,
        }
    }

    /// Register a callback to run once when the counter reaches zero.
    ///
    /// If the counter is already zero, `callback` runs immediately on the
    /// calling thread.
    pub(crate) fn subscribe(&self, callback: impl FnOnce() + Send + 'static) {
        let mut state = self.lock();
        if state.count == 0 {
            drop(state);
            callback();
            return;
        }
        state.subscribers.push(Box::new(callback));
    }

    /// Add `amount` to the current count.
    ///
    /// # Panics
    ///
    /// Panics on counter overflow, or in debug builds when incrementing an
    /// already completed counter (which would indicate a dependency cycle).
    pub(crate) fn increment(&self, amount: usize) {
        let mut state = self.lock();
        debug_assert!(state.count > 0, "cannot increment a completed counter");
        state.count = state
            .count
            .checked_add(amount)
            .expect("task counter overflow");
    }

    fn decrement_one(&self) {
        let subscribers = {
            let mut state = self.lock();
            debug_assert!(state.count > 0, "task counter underflow");
            if state.count == 0 {
                return;
            }
            state.count -= 1;
            if state.count == 0 {
                std::mem::take(&mut state.subscribers)
            } else {
                return;
            }
        };
        for subscriber in subscribers {
            subscriber();
        }
        self.inner.condvar.notify_all();
    }

    /// Block the current thread until the counter reaches zero.
    ///
    /// This is intended for tool or test threads; worker threads must use task
    /// dependencies and continuation counters instead of blocking.
    pub fn wait(&self) {
        let mut state = self.lock();
        while state.count > 0 {
            self.inner.condvar.wait(&mut state);
        }
    }
}

/// Token representing one pending completion on a [`Counter`].
#[derive(Debug)]
pub struct CompletionToken {
    counter: Counter,
    completed: bool,
}

impl CompletionToken {
    /// Complete the token, decrementing the counter immediately.
    pub fn complete(mut self) {
        self.completed = true;
        self.counter.decrement_one();
    }
}

impl Drop for CompletionToken {
    fn drop(&mut self) {
        if !self.completed {
            self.completed = true;
            self.counter.decrement_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn subscribers_run_once_when_zero() {
        let counter = Counter::new(2);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        counter.subscribe(move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!counter.is_zero());
        let a = counter.completion_token();
        let b = counter.completion_token();
        a.complete();
        assert_eq!(counter.count(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(b);
        assert!(counter.is_zero());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn subscribe_after_completion_runs_immediately() {
        let counter = Counter::new(0);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);
        counter.subscribe(move || {
            calls_clone.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn wait_unblocks_on_completion() {
        let counter = Counter::new(1);
        let waiter = counter.clone();
        let handle = std::thread::spawn(move || {
            waiter.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(5));
        counter.completion_token().complete();
        handle.join().unwrap();
        assert!(counter.is_zero());
    }
}
