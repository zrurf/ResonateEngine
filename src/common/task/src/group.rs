//! Task groups and cooperative cancellation

use core::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug)]
struct TaskGroupInner {
    name: &'static str,
    cancelled: AtomicBool,
}

/// Named task group with a cooperative cancellation flag.
///
/// Clones share the same cancellation state; comparing groups uses identity.
#[derive(Clone)]
pub struct TaskGroup {
    inner: Arc<TaskGroupInner>,
}

impl fmt::Debug for TaskGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskGroup")
            .field("name", &self.inner.name)
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl PartialEq for TaskGroup {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for TaskGroup {}

impl TaskGroup {
    /// Create a new, uncancelled task group.
    pub fn new(name: &'static str) -> Self {
        Self {
            inner: Arc::new(TaskGroupInner {
                name,
                cancelled: AtomicBool::new(false),
            }),
        }
    }

    /// Diagnostic group name.
    pub fn name(&self) -> &'static str {
        self.inner.name
    }

    /// Request cooperative cancellation; queued tasks are skipped and running
    /// tasks observe `true` through `TaskContext::is_cancelled`.
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }
}
