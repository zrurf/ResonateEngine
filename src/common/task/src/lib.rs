//! Native task runtime
//!
//! Standalone, ECS/render-agnostic task runtime with four priority levels,
//! work-stealing workers, completion counters, job builders, cancellation, and
//! parallel loops. Frame tasks wait through counters and continuations; worker
//! threads never block on task dependencies.

mod builder;
mod config;
mod counter;
mod group;
mod priority;
mod runtime;

pub use builder::{JobBuilder, TaskContext};
pub use config::TaskRuntimeConfig;
pub use counter::{CompletionToken, Counter};
pub use group::TaskGroup;
pub use priority::{Priority, PrioritySet};
pub use runtime::{
    AssistPolicy, ParallelForConfig, ParallelForError, TaskRuntime, TaskRuntimeStats,
};
