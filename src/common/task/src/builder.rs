//! Task context and job builder
//!
//! A `JobBuilder` collects tasks into stages. Tasks dispatched in the same
//! stage share the current prerequisite and may run in parallel; `fence`
//! separates the next stage behind all previous work; `wait` joins an external
//! completion counter into the prerequisite.

use core::fmt;
use std::sync::Arc;

use crate::counter::{CompletionToken, Counter};
use crate::group::TaskGroup;
use crate::priority::Priority;
use crate::runtime::{RuntimeInner, TaskNode};

/// Execution context passed to a task closure.
pub struct TaskContext<'a> {
    inner: &'a Arc<RuntimeInner>,
    name: &'static str,
    group: Option<&'a TaskGroup>,
    accumulate: &'a Counter,
}

impl<'a> TaskContext<'a> {
    pub(crate) fn new(
        inner: &'a Arc<RuntimeInner>,
        name: &'static str,
        group: Option<&'a TaskGroup>,
        accumulate: &'a Counter,
    ) -> Self {
        Self {
            inner,
            name,
            group,
            accumulate,
        }
    }

    /// Debug name of the running task.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Group owning the task, if any.
    pub fn group(&self) -> Option<TaskGroup> {
        self.group.cloned()
    }

    /// Whether the task's group has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.group.is_some_and(|group| group.is_cancelled())
    }

    /// Create a child builder whose tasks share this task's completion counter.
    pub fn builder(&self, priority: Priority) -> JobBuilder {
        JobBuilder::with_accumulate(
            Arc::clone(self.inner),
            priority,
            self.group.cloned(),
            self.accumulate.clone(),
        )
    }
}

impl fmt::Debug for TaskContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskContext")
            .field("name", &self.name)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

/// Builder that dispatches tasks with shared prerequisites and completion
/// counters.
pub struct JobBuilder {
    inner: Arc<RuntimeInner>,
    priority: Priority,
    group: Option<TaskGroup>,
    wait: Option<Counter>,
    accumulate: Counter,
    open_token: Option<CompletionToken>,
}

impl fmt::Debug for JobBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobBuilder")
            .field("priority", &self.priority)
            .field("group", &self.group)
            .field("has_wait", &self.wait.is_some())
            .field("accumulate", &self.accumulate)
            .finish_non_exhaustive()
    }
}

impl JobBuilder {
    pub(crate) fn new(
        inner: Arc<RuntimeInner>,
        priority: Priority,
        group: Option<TaskGroup>,
    ) -> Self {
        let accumulate = Counter::new(1);
        let open_token = Some(accumulate.completion_token());
        Self {
            inner,
            priority,
            group,
            wait: None,
            accumulate,
            open_token,
        }
    }

    pub(crate) fn with_accumulate(
        inner: Arc<RuntimeInner>,
        priority: Priority,
        group: Option<TaskGroup>,
        accumulate: Counter,
    ) -> Self {
        accumulate.increment(1);
        let open_token = Some(accumulate.completion_token());
        Self {
            inner,
            priority,
            group,
            wait: None,
            accumulate,
            open_token,
        }
    }

    /// Dispatch a task into the current stage.
    pub fn dispatch<F>(&mut self, name: &'static str, f: F)
    where
        F: for<'a> FnOnce(TaskContext<'a>) + Send + 'static,
    {
        self.accumulate.increment(1);
        let node = Box::new(TaskNode::new(
            name,
            self.priority,
            self.group.clone(),
            Box::new(f),
            self.accumulate.clone(),
        ));
        RuntimeInner::submit(&self.inner, self.wait.clone(), node);
    }

    /// Add an external completion counter as a prerequisite for subsequent tasks.
    pub fn wait(&mut self, counter: &Counter) {
        let previous = self.wait.take();
        self.wait = Some(join_counters(previous, counter.clone()));
    }

    /// Close the current stage so subsequent tasks wait for all prior work.
    pub fn fence(&mut self) {
        if let Some(token) = self.open_token.take() {
            token.complete();
        }
        let previous_wait = self.wait.take();
        let finished_stage = self.accumulate.clone();
        self.wait = Some(join_counters(previous_wait, finished_stage));
        self.accumulate = Counter::new(1);
        self.open_token = Some(self.accumulate.completion_token());
    }

    /// Finish the builder and return a counter that reaches zero when all
    /// dispatched tasks (and any joined prerequisites) have completed.
    pub fn extract_wait_counter(mut self) -> Counter {
        self.fence();
        self.wait.take().unwrap_or_else(|| Counter::new(0))
    }
}

impl Drop for JobBuilder {
    fn drop(&mut self) {
        if let Some(token) = self.open_token.take() {
            token.complete();
        }
    }
}

fn join_counters(previous: Option<Counter>, next: Counter) -> Counter {
    match previous {
        None => next,
        Some(previous) => {
            let join = Counter::new(2);
            let first = join.completion_token();
            previous.subscribe(move || first.complete());
            let second = join.completion_token();
            next.subscribe(move || second.complete());
            join
        }
    }
}
