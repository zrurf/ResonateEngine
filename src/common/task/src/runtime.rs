//! Task runtime, worker pool, scheduling, and parallel loops
//!
//! Workers use per-priority global FIFO queues and per-worker local LIFO lanes.
//! Ungrouped global tasks use a lock-free `crossbeam::deque::Injector`; grouped
//! global tasks and local lanes remain scanable mutex queues so `AssistPolicy`
//! can filter by task group. Selection walks priorities from highest to lowest
//! and compares global and local queues at the same priority before moving on,
//! so a low-priority global task cannot starve a high-priority local task or
//! continuation. `Latent` tasks are bounded by a concurrency quota.

use core::fmt;
use crossbeam::deque::{Injector, Steal};
use parking_lot::{Condvar, Mutex, MutexGuard};
use std::any::Any;
use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;
use thiserror::Error;

use crate::builder::{JobBuilder, TaskContext};
use crate::config::TaskRuntimeConfig;
use crate::counter::Counter;
use crate::group::TaskGroup;
use crate::priority::{Priority, PrioritySet};

thread_local! {
    static WORKER_INDEX: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Boxed task body.
pub(crate) type TaskClosure = Box<dyn for<'a> FnOnce(TaskContext<'a>) + Send + 'static>;

pub(crate) struct TaskNode {
    pub(crate) name: &'static str,
    pub(crate) priority: Priority,
    pub(crate) group: Option<TaskGroup>,
    pub(crate) closure: Option<TaskClosure>,
    pub(crate) accumulate: Counter,
}

impl TaskNode {
    pub(crate) fn new(
        name: &'static str,
        priority: Priority,
        group: Option<TaskGroup>,
        closure: TaskClosure,
        accumulate: Counter,
    ) -> Self {
        Self {
            name,
            priority,
            group,
            closure: Some(closure),
            accumulate,
        }
    }
}

#[repr(align(64))]
#[derive(Debug, Default)]
struct StatShard {
    spawned: AtomicU64,
    finished: AtomicU64,
    panicked: AtomicU64,
    cancelled: AtomicU64,
    steals: AtomicU64,
}

#[derive(Debug)]
struct Stats {
    shards: Box<[StatShard]>,
}

/// Snapshot of runtime statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskRuntimeStats {
    pub spawned: u64,
    pub finished: u64,
    pub panicked: u64,
    pub cancelled: u64,
    pub steals: u64,
}

impl Stats {
    fn new(worker_count: usize) -> Self {
        Self {
            shards: (0..=worker_count).map(|_| StatShard::default()).collect(),
        }
    }

    fn shard(&self, index: usize) -> &StatShard {
        &self.shards[index.min(self.shards.len() - 1)]
    }

    fn assist_shard(&self) -> usize {
        self.shards.len() - 1
    }

    fn snapshot(&self) -> TaskRuntimeStats {
        let mut snapshot = TaskRuntimeStats::default();
        for shard in &self.shards {
            snapshot.spawned += shard.spawned.load(Ordering::Relaxed);
            snapshot.finished += shard.finished.load(Ordering::Relaxed);
            snapshot.panicked += shard.panicked.load(Ordering::Relaxed);
            snapshot.cancelled += shard.cancelled.load(Ordering::Relaxed);
            snapshot.steals += shard.steals.load(Ordering::Relaxed);
        }
        snapshot
    }
}

struct WorkerQueues {
    lanes: [Mutex<VecDeque<Box<TaskNode>>>; 4],
}

impl WorkerQueues {
    fn new() -> Self {
        Self {
            lanes: std::array::from_fn(|_| Mutex::new(VecDeque::new())),
        }
    }
}

pub(crate) struct RuntimeInner {
    config: TaskRuntimeConfig,
    global_ungrouped: [Injector<Box<TaskNode>>; 4],
    global_grouped: [Mutex<VecDeque<Box<TaskNode>>>; 4],
    global_grouped_count: [AtomicUsize; 4],
    local: Vec<WorkerQueues>,
    ready_count: AtomicUsize,
    running_latent: AtomicUsize,
    shutdown: AtomicBool,
    sleep_mutex: Mutex<()>,
    worker_cv: Condvar,
    assist_cv: Condvar,
    worker_sleepers: AtomicUsize,
    assist_sleepers: AtomicUsize,
    stats: Stats,
    last_panic: Mutex<Option<String>>,
}

impl RuntimeInner {
    fn new(config: TaskRuntimeConfig) -> Self {
        let global_ungrouped = std::array::from_fn(|_| Injector::new());
        let global_grouped = std::array::from_fn(|_| Mutex::new(VecDeque::new()));
        let local = (0..config.worker_count)
            .map(|_| WorkerQueues::new())
            .collect();
        Self {
            config,
            global_ungrouped,
            global_grouped,
            global_grouped_count: std::array::from_fn(|_| AtomicUsize::new(0)),
            local,
            ready_count: AtomicUsize::new(0),
            running_latent: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
            sleep_mutex: Mutex::new(()),
            worker_cv: Condvar::new(),
            assist_cv: Condvar::new(),
            worker_sleepers: AtomicUsize::new(0),
            assist_sleepers: AtomicUsize::new(0),
            stats: Stats::new(config.worker_count),
            last_panic: Mutex::new(None),
        }
    }

    fn lock_queue(
        queue: &Mutex<VecDeque<Box<TaskNode>>>,
    ) -> MutexGuard<'_, VecDeque<Box<TaskNode>>> {
        queue.lock()
    }

    fn lock_sleep(&self) -> MutexGuard<'_, ()> {
        self.sleep_mutex.lock()
    }

    fn wake_workers(&self) {
        if self.worker_sleepers.load(Ordering::Acquire) == 0 {
            return;
        }
        let _guard = self.lock_sleep();
        self.worker_cv.notify_one();
    }

    fn wake_assist(&self) {
        if self.assist_sleepers.load(Ordering::Acquire) == 0 {
            return;
        }
        let _guard = self.lock_sleep();
        self.assist_cv.notify_all();
    }

    fn wake_all(&self) {
        let _guard = self.lock_sleep();
        self.worker_cv.notify_all();
        self.assist_cv.notify_all();
    }

    fn enqueue(&self, node: Box<TaskNode>) {
        let priority = node.priority;
        let lane = priority.slot();
        self.ready_count.fetch_add(1, Ordering::SeqCst);
        let local_index = WORKER_INDEX.with(Cell::get);
        if let Some(index) = local_index
            && index < self.local.len()
        {
            Self::lock_queue(&self.local[index].lanes[lane]).push_back(node);
        } else if node.group.is_none() {
            self.global_ungrouped[lane].push(node);
        } else {
            self.global_grouped_count[lane].fetch_add(1, Ordering::SeqCst);
            Self::lock_queue(&self.global_grouped[lane]).push_back(node);
        }
        self.wake_workers();
        self.wake_assist();
    }

    pub(crate) fn submit(inner: &Arc<Self>, wait: Option<Counter>, node: Box<TaskNode>) {
        let shard = WORKER_INDEX
            .with(Cell::get)
            .unwrap_or_else(|| inner.stats.assist_shard());
        inner
            .stats
            .shard(shard)
            .spawned
            .fetch_add(1, Ordering::Relaxed);
        match wait {
            Some(wait) if !wait.is_zero() => {
                let weak: Weak<Self> = Arc::downgrade(inner);
                wait.subscribe(move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.enqueue(node);
                    }
                });
            }
            _ => inner.enqueue(node),
        }
    }

    fn pop_global(&self, priority: Priority) -> Option<Box<TaskNode>> {
        let lane = priority.slot();
        loop {
            match self.global_ungrouped[lane].steal() {
                Steal::Success(node) => {
                    self.ready_count.fetch_sub(1, Ordering::SeqCst);
                    return Some(node);
                }
                Steal::Retry => continue,
                Steal::Empty => break,
            }
        }
        if self.global_grouped_count[lane].load(Ordering::Acquire) == 0 {
            return None;
        }
        let node = Self::lock_queue(&self.global_grouped[lane]).pop_front();
        if node.is_some() {
            self.global_grouped_count[lane].fetch_sub(1, Ordering::SeqCst);
            self.ready_count.fetch_sub(1, Ordering::SeqCst);
        }
        node
    }

    fn pop_local(&self, worker_index: usize, priority: Priority) -> Option<Box<TaskNode>> {
        let worker = self.local.get(worker_index)?;
        let node = Self::lock_queue(&worker.lanes[priority.slot()]).pop_back();
        if node.is_some() {
            self.ready_count.fetch_sub(1, Ordering::SeqCst);
        }
        node
    }

    fn steal(&self, worker_index: usize, priority: Priority) -> Option<Box<TaskNode>> {
        let count = self.local.len();
        if count <= 1 {
            return None;
        }
        for offset in 1..count {
            let index = (worker_index + offset) % count;
            let node = Self::lock_queue(&self.local[index].lanes[priority.slot()]).pop_front();
            if node.is_some() {
                self.ready_count.fetch_sub(1, Ordering::SeqCst);
                self.stats
                    .shard(worker_index)
                    .steals
                    .fetch_add(1, Ordering::Relaxed);
                return node;
            }
        }
        None
    }

    fn has_runnable(&self, worker_index: usize) -> bool {
        if self.ready_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let quota = self.config.latent_quota.max(1);
        let running_latent = self.running_latent.load(Ordering::SeqCst);
        for priority in Priority::HIGH_TO_LOW {
            if priority == Priority::Latent && running_latent >= quota {
                continue;
            }
            let lane = priority.slot();
            if !self.global_ungrouped[lane].is_empty()
                || self.global_grouped_count[lane].load(Ordering::Acquire) > 0
            {
                return true;
            }
            if !Self::lock_queue(&self.local[worker_index].lanes[lane]).is_empty() {
                return true;
            }
            if self.local.iter().enumerate().any(|(index, worker)| {
                index != worker_index && !Self::lock_queue(&worker.lanes[lane]).is_empty()
            }) {
                return true;
            }
        }
        false
    }

    fn pop_for_worker(&self, worker_index: usize) -> Option<(Box<TaskNode>, bool)> {
        if self.ready_count.load(Ordering::Acquire) == 0 {
            return None;
        }
        for priority in Priority::HIGH_TO_LOW {
            let latent = priority == Priority::Latent;
            if latent && !self.try_acquire_latent() {
                continue;
            }
            if let Some(node) = self.pop_global(priority) {
                return Some((node, latent));
            }
            if let Some(node) = self.pop_local(worker_index, priority) {
                return Some((node, latent));
            }
            if let Some(node) = self.steal(worker_index, priority) {
                return Some((node, latent));
            }
            if latent {
                self.release_latent();
            }
        }
        None
    }

    fn try_acquire_latent(&self) -> bool {
        let quota = self.config.latent_quota.max(1);
        let mut current = self.running_latent.load(Ordering::SeqCst);
        loop {
            if current >= quota {
                return false;
            }
            match self.running_latent.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release_latent(&self) {
        let previous = self.running_latent.fetch_sub(1, Ordering::SeqCst);
        debug_assert!(previous > 0, "latent quota underflow");
    }

    fn matches_group(node: &TaskNode, group: Option<&TaskGroup>) -> bool {
        match group {
            None => true,
            Some(group) => node.group.as_ref() == Some(group),
        }
    }

    fn remove_policy_matching(
        queue: &Mutex<VecDeque<Box<TaskNode>>>,
        policy: &AssistPolicy,
    ) -> Option<Box<TaskNode>> {
        let mut guard = Self::lock_queue(queue);
        let position = guard.iter().position(|node| policy.matches(node))?;
        guard.remove(position)
    }

    fn try_pop_assist(&self, policy: &AssistPolicy) -> Option<(Box<TaskNode>, bool)> {
        if self.ready_count.load(Ordering::Acquire) == 0 {
            return None;
        }
        for priority in Priority::HIGH_TO_LOW {
            if !policy.priorities.contains(priority) {
                continue;
            }
            let latent = priority == Priority::Latent;
            if latent && !self.try_acquire_latent() {
                continue;
            }
            let lane = priority.slot();
            if policy.matches_ungrouped() {
                loop {
                    match self.global_ungrouped[lane].steal() {
                        Steal::Success(node) => {
                            self.ready_count.fetch_sub(1, Ordering::SeqCst);
                            return Some((node, latent));
                        }
                        Steal::Retry => continue,
                        Steal::Empty => break,
                    }
                }
            }
            if policy.matches_grouped()
                && self.global_grouped_count[lane].load(Ordering::Acquire) > 0
                && let Some(node) = Self::remove_policy_matching(&self.global_grouped[lane], policy)
            {
                self.global_grouped_count[lane].fetch_sub(1, Ordering::SeqCst);
                self.ready_count.fetch_sub(1, Ordering::SeqCst);
                return Some((node, latent));
            }
            for worker in &self.local {
                if let Some(node) = Self::remove_policy_matching(&worker.lanes[lane], policy) {
                    self.ready_count.fetch_sub(1, Ordering::SeqCst);
                    return Some((node, latent));
                }
            }
            if latent {
                self.release_latent();
            }
        }
        None
    }

    fn execute_node(
        inner: &Arc<Self>,
        mut node: TaskNode,
        latent_acquired: bool,
        shard_index: usize,
    ) {
        let _completion = node.accumulate.completion_guard();
        let cancelled = node.group.as_ref().is_some_and(TaskGroup::is_cancelled);
        if cancelled {
            inner
                .stats
                .shard(shard_index)
                .cancelled
                .fetch_add(1, Ordering::Relaxed);
        } else if let Some(closure) = node.closure.take() {
            let context = TaskContext::new(inner, node.name, node.group.as_ref(), &node.accumulate);
            let result = catch_unwind(AssertUnwindSafe(move || closure(context)));
            let shard = inner.stats.shard(shard_index);
            shard.finished.fetch_add(1, Ordering::Relaxed);
            if let Err(payload) = result {
                shard.panicked.fetch_add(1, Ordering::Relaxed);
                let message = panic_message(payload.as_ref());
                *inner.last_panic.lock() = Some(message);
            }
        }
        if latent_acquired {
            inner.release_latent();
        }
        inner.wake_assist();
    }

    fn worker_main(self: Arc<Self>, index: usize) {
        WORKER_INDEX.with(|slot| slot.set(Some(index)));
        let spin_loops = self.config.spin_loops;
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if let Some((node, latent)) = self.pop_for_worker(index) {
                Self::execute_node(&self, *node, latent, index);
                continue;
            }
            if self.has_runnable(index) {
                std::thread::yield_now();
                continue;
            }
            let mut spun = 0;
            while spun < spin_loops {
                if self.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if self.has_runnable(index) {
                    break;
                }
                std::hint::spin_loop();
                spun += 1;
            }
            if self.has_runnable(index) {
                continue;
            }
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            let mut guard = self.lock_sleep();
            if self.shutdown.load(Ordering::SeqCst) || self.has_runnable(index) {
                drop(guard);
                continue;
            }
            self.worker_sleepers.fetch_add(1, Ordering::SeqCst);
            if self.shutdown.load(Ordering::SeqCst) || self.has_runnable(index) {
                self.worker_sleepers.fetch_sub(1, Ordering::SeqCst);
                drop(guard);
                continue;
            }
            self.worker_cv
                .wait_for(&mut guard, Duration::from_millis(100));
            self.worker_sleepers.fetch_sub(1, Ordering::SeqCst);
            drop(guard);
        }
        WORKER_INDEX.with(|slot| slot.set(None));
    }

    fn wait_with_assist(inner: &Arc<Self>, counter: &Counter, policy: &AssistPolicy) {
        loop {
            if counter.is_zero() {
                break;
            }
            if let Some((node, latent)) = inner.try_pop_assist(policy) {
                Self::execute_node(inner, *node, latent, inner.stats.assist_shard());
                continue;
            }
            let mut guard = inner.lock_sleep();
            inner.assist_sleepers.fetch_add(1, Ordering::SeqCst);
            if counter.is_zero() {
                inner.assist_sleepers.fetch_sub(1, Ordering::SeqCst);
                break;
            }
            if let Some((node, latent)) = inner.try_pop_assist(policy) {
                inner.assist_sleepers.fetch_sub(1, Ordering::SeqCst);
                drop(guard);
                Self::execute_node(inner, *node, latent, inner.stats.assist_shard());
                continue;
            }
            inner
                .assist_cv
                .wait_for(&mut guard, Duration::from_millis(100));
            inner.assist_sleepers.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Policy filtering which tasks a waiting non-worker thread may assist.
#[derive(Debug, Clone, Default)]
pub struct AssistPolicy {
    /// Priorities eligible for assisted execution.
    pub priorities: PrioritySet,
    /// Assist only tasks in this group when set.
    pub group: Option<TaskGroup>,
    exact_group: bool,
}

impl AssistPolicy {
    /// Create a policy with explicit priorities and optional group filter.
    pub fn new(priorities: PrioritySet, group: Option<TaskGroup>) -> Self {
        Self {
            priorities,
            group,
            exact_group: false,
        }
    }

    /// Create a policy that assists only tasks sharing the exact group value.
    pub fn exact(priorities: PrioritySet, group: Option<TaskGroup>) -> Self {
        Self {
            priorities,
            group,
            exact_group: true,
        }
    }

    /// Assist any priority and any group.
    pub fn all() -> Self {
        Self {
            priorities: PrioritySet::ALL,
            group: None,
            exact_group: false,
        }
    }

    fn matches(&self, node: &TaskNode) -> bool {
        if self.exact_group {
            node.group.as_ref() == self.group.as_ref()
        } else {
            RuntimeInner::matches_group(node, self.group.as_ref())
        }
    }

    fn matches_ungrouped(&self) -> bool {
        self.group.is_none()
    }

    fn matches_grouped(&self) -> bool {
        !self.exact_group || self.group.is_some()
    }
}

/// Configuration for `parallel_for` loops.
#[derive(Debug, Clone)]
pub struct ParallelForConfig {
    /// Work items per chunk; must be non-zero.
    pub chunk_size: usize,
    /// Priority of the chunk tasks.
    pub priority: Priority,
    /// Optional task group for cancellation.
    pub group: Option<TaskGroup>,
}

impl ParallelForConfig {
    /// Create a config with no task group.
    pub fn new(chunk_size: usize, priority: Priority) -> Self {
        Self {
            chunk_size,
            priority,
            group: None,
        }
    }

    /// Attach a task group.
    pub fn with_group(mut self, group: TaskGroup) -> Self {
        self.group = Some(group);
        self
    }
}

/// Errors returned by parallel loops.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParallelForError {
    /// Range end is before range start.
    #[error("parallel_for range end is before start")]
    InvalidRange,
    /// Chunk size was zero.
    #[error("parallel_for chunk size must be non-zero")]
    InvalidChunkSize,
    /// A chunk body panicked; remaining chunks were still processed.
    #[error("parallel_for body panicked")]
    Panicked,
}

#[derive(Clone, Copy)]
struct SendPtr {
    ptr: *const (),
}

impl SendPtr {
    #[inline]
    fn new<T>(ptr: *const T) -> Self {
        Self {
            ptr: ptr.cast::<()>(),
        }
    }

    /// # Safety
    ///
    /// The pointer must still refer to a valid value of type `T` that stays
    /// alive and is not mutably aliased while tasks use it.
    #[inline]
    unsafe fn as_ptr<T>(self) -> *const T {
        self.ptr.cast::<T>()
    }
}

// SAFETY: callers only construct `SendPtr` for values that outlive all tasks
// using it and are safe for concurrent shared access; type erasure avoids
// imposing `'static` on borrowed data in scoped parallel loops.
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

#[derive(Clone, Copy)]
struct SendMutPtr {
    ptr: *mut (),
}

impl SendMutPtr {
    #[inline]
    fn new<T>(ptr: *mut T) -> Self {
        Self {
            ptr: ptr.cast::<()>(),
        }
    }

    /// # Safety
    ///
    /// The pointer must still refer to a valid raw allocation region, and
    /// callers must create only disjoint sub-ranges from it.
    #[inline]
    unsafe fn as_ptr<T>(self) -> *mut T {
        self.ptr.cast::<T>()
    }
}

// SAFETY: parallel loops hand out strictly disjoint ranges of the slice, one
// per chunk, and wait for all tasks before returning; callers require `T: Send`.
unsafe impl Send for SendMutPtr {}
unsafe impl Sync for SendMutPtr {}

/// Task runtime owning worker threads, queues, and scheduling policy.
pub struct TaskRuntime {
    inner: Arc<RuntimeInner>,
    workers: Vec<JoinHandle<()>>,
}

impl fmt::Debug for TaskRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskRuntime")
            .field("worker_count", &self.inner.config.worker_count)
            .field("latent_quota", &self.inner.config.latent_quota)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl TaskRuntime {
    /// Create a runtime and spawn its worker threads.
    pub fn new(config: TaskRuntimeConfig) -> Self {
        let inner = Arc::new(RuntimeInner::new(config));
        let mut workers = Vec::with_capacity(config.worker_count);
        for index in 0..config.worker_count {
            let worker_inner = Arc::clone(&inner);
            let name = format!("{}-{index}", config.worker_name_prefix);
            let handle = std::thread::Builder::new()
                .name(name)
                .stack_size(config.stack_size)
                .spawn(move || worker_inner.worker_main(index))
                .expect("failed to spawn task worker thread");
            workers.push(handle);
        }
        Self { inner, workers }
    }

    /// Runtime configuration.
    pub fn config(&self) -> TaskRuntimeConfig {
        self.inner.config
    }

    /// Number of worker threads.
    pub fn worker_count(&self) -> usize {
        self.inner.config.worker_count
    }

    /// Spawn an independent task and return its completion counter.
    pub fn spawn<F>(
        &self,
        priority: Priority,
        group: Option<TaskGroup>,
        name: &'static str,
        f: F,
    ) -> Counter
    where
        F: for<'a> FnOnce(TaskContext<'a>) + Send + 'static,
    {
        let done = Counter::new(1);
        let node = Box::new(TaskNode::new(
            name,
            priority,
            group,
            Box::new(f),
            done.clone(),
        ));
        RuntimeInner::submit(&self.inner, None, node);
        done
    }

    /// Create a job builder with the given priority and optional group.
    pub fn builder(&self, priority: Priority, group: Option<TaskGroup>) -> JobBuilder {
        JobBuilder::new(Arc::clone(&self.inner), priority, group)
    }

    /// Snapshot of runtime statistics.
    pub fn stats(&self) -> TaskRuntimeStats {
        self.inner.stats.snapshot()
    }

    /// Last captured panic message from a task, if any.
    pub fn last_panic(&self) -> Option<String> {
        self.inner.last_panic.lock().clone()
    }

    /// Execute at most one eligible task on the calling thread.
    pub fn assist_one(&self, policy: AssistPolicy) -> bool {
        if let Some((node, latent)) = self.inner.try_pop_assist(&policy) {
            RuntimeInner::execute_node(&self.inner, *node, latent, self.inner.stats.assist_shard());
            true
        } else {
            false
        }
    }

    /// Block until `counter` reaches zero, assisting eligible tasks meanwhile.
    pub fn wait_with_assist(&self, counter: &Counter, policy: AssistPolicy) {
        RuntimeInner::wait_with_assist(&self.inner, counter, &policy);
    }

    /// Run `body` over chunks of `range` in parallel and apply `epilogue` once.
    ///
    /// Chunks are claimed dynamically. `epilogue` runs once even for an empty
    /// range. The call blocks (assisting eligible tasks) until all spawned
    /// chunk tasks complete, so borrowed data in `body` is valid for the whole
    /// call.
    pub fn parallel_for<F, E>(
        &self,
        range: Range<usize>,
        config: ParallelForConfig,
        body: F,
        epilogue: E,
    ) -> Result<(), ParallelForError>
    where
        F: Fn(usize, Range<usize>) + Send + Sync,
        E: FnOnce(),
    {
        if range.end < range.start {
            return Err(ParallelForError::InvalidRange);
        }
        if config.chunk_size == 0 {
            return Err(ParallelForError::InvalidChunkSize);
        }
        let total = range.end - range.start;
        if total == 0 {
            epilogue();
            return Ok(());
        }
        let chunk_size = config.chunk_size;
        let chunk_count = total.div_ceil(chunk_size);
        let task_count = chunk_count.min(self.worker_count().max(1));
        let body_ptr = SendPtr::new(&body as *const F);
        let next = Arc::new(AtomicUsize::new(0));
        let panicked = Arc::new(AtomicBool::new(false));
        let start = range.start;
        let end = range.end;
        let mut builder = self.builder(config.priority, config.group.clone());
        for _ in 0..task_count {
            let next = Arc::clone(&next);
            let panicked = Arc::clone(&panicked);
            builder.dispatch("parallel_for", move |_context| {
                loop {
                    let chunk_index = next.fetch_add(1, Ordering::Relaxed);
                    if chunk_index >= chunk_count {
                        break;
                    }
                    let chunk_start = start + chunk_index * chunk_size;
                    let chunk_end = (chunk_start + chunk_size).min(end);
                    // SAFETY: `body_ptr` stays valid because `parallel_for` waits
                    // for every chunk task before returning.
                    let body = unsafe { &*body_ptr.as_ptr::<F>() };
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        body(chunk_index, chunk_start..chunk_end);
                    }));
                    if result.is_err() {
                        panicked.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
        let done = builder.extract_wait_counter();
        self.wait_with_assist(
            &done,
            AssistPolicy::exact(
                PrioritySet::NONE.with(config.priority),
                config.group.clone(),
            ),
        );
        epilogue();
        if panicked.load(Ordering::Relaxed) {
            return Err(ParallelForError::Panicked);
        }
        Ok(())
    }

    /// Run `body` over disjoint mutable chunks of `data` in parallel.
    ///
    /// The call blocks (assisting eligible tasks) until all chunks complete.
    /// An empty slice returns `Ok(())` without calling `body`.
    pub fn parallel_for_mut<T, F>(
        &self,
        data: &mut [T],
        chunk_size: usize,
        priority: Priority,
        group: Option<TaskGroup>,
        body: F,
    ) -> Result<(), ParallelForError>
    where
        T: Send,
        F: Fn(&mut [T]) + Send + Sync,
    {
        if chunk_size == 0 {
            return Err(ParallelForError::InvalidChunkSize);
        }
        let total = data.len();
        if total == 0 {
            return Ok(());
        }
        let chunk_count = total.div_ceil(chunk_size);
        let task_count = chunk_count.min(self.worker_count().max(1));
        let data_ptr = SendMutPtr::new(data.as_mut_ptr());
        let body_ptr = SendPtr::new(&body as *const F);
        let next = Arc::new(AtomicUsize::new(0));
        let panicked = Arc::new(AtomicBool::new(false));
        let mut builder = self.builder(priority, group.clone());
        for _ in 0..task_count {
            let next = Arc::clone(&next);
            let panicked = Arc::clone(&panicked);
            builder.dispatch("parallel_for_mut", move |_context| {
                loop {
                    let chunk_index = next.fetch_add(1, Ordering::Relaxed);
                    if chunk_index >= chunk_count {
                        break;
                    }
                    let start = chunk_index * chunk_size;
                    let len = (total - start).min(chunk_size);
                    // SAFETY: chunk indices are claimed once atomically and ranges
                    // are disjoint; the caller's slice outlives this call because
                    // we wait for all chunk tasks before returning.
                    let chunk = unsafe {
                        std::slice::from_raw_parts_mut(data_ptr.as_ptr::<T>().add(start), len)
                    };
                    // SAFETY: `body_ptr` stays valid until all chunk tasks finish.
                    let body = unsafe { &*body_ptr.as_ptr::<F>() };
                    let result = catch_unwind(AssertUnwindSafe(|| body(chunk)));
                    if result.is_err() {
                        panicked.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
        let done = builder.extract_wait_counter();
        self.wait_with_assist(
            &done,
            AssistPolicy::exact(PrioritySet::NONE.with(priority), group.clone()),
        );
        if panicked.load(Ordering::Relaxed) {
            return Err(ParallelForError::Panicked);
        }
        Ok(())
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.inner.wake_all();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(worker_count: usize, latent_quota: usize) -> TaskRuntimeConfig {
        TaskRuntimeConfig {
            worker_count,
            stack_size: 256 * 1024,
            latent_quota,
            spin_loops: 4,
            worker_name_prefix: "resonate-test",
        }
    }

    fn dummy_node(name: &'static str, priority: Priority) -> Box<TaskNode> {
        Box::new(TaskNode::new(
            name,
            priority,
            None,
            Box::new(|_| {}),
            Counter::new(1),
        ))
    }

    #[test]
    fn local_high_priority_beats_global_low_priority() {
        let inner = RuntimeInner::new(test_config(1, 1));
        let global_latent = dummy_node("global-latent", Priority::Latent);
        inner.global_ungrouped[Priority::Latent.slot()].push(global_latent);
        inner.ready_count.fetch_add(1, Ordering::SeqCst);
        let local_render = dummy_node("local-render", Priority::RenderPath);
        RuntimeInner::lock_queue(&inner.local[0].lanes[Priority::RenderPath.slot()])
            .push_back(local_render);
        inner.ready_count.fetch_add(1, Ordering::SeqCst);

        let (node, _) = inner.pop_for_worker(0).expect("expected a task");
        assert_eq!(node.name, "local-render");
        assert_eq!(inner.ready_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn latent_quota_limits_acquires() {
        let inner = RuntimeInner::new(test_config(2, 2));
        assert!(inner.try_acquire_latent());
        assert!(inner.try_acquire_latent());
        assert!(!inner.try_acquire_latent());
        inner.release_latent();
        assert!(inner.try_acquire_latent());
        inner.release_latent();
        inner.release_latent();
        assert_eq!(inner.running_latent.load(Ordering::SeqCst), 0);
    }
}
