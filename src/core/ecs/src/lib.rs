//! ECS+ world, layout-driven storage, queries, and deterministic scheduling

pub mod block;
pub mod change;
pub mod command;
mod context;
mod entity;
mod error;
mod ids;
mod query;
pub mod schedule;
mod storage;
mod world;

pub use block::{BlockColumn, BlockView, BlockVisitStats};
pub use change::{ChangeSet, ComponentChange, GroupMembershipChange, RemovedComponent};
pub use command::{CommandBuffer, ComponentValue};
pub use context::SystemContext;
pub use entity::Entity;
pub use error::{CommandError, EcsError, SystemError};
pub use ids::{
    GROUP_PLACEHOLDER_BIT, GroupId, SystemId, group_is_placeholder, group_placeholder,
    group_placeholder_slot,
};
pub use query::{QueryFilter, QueryIter, QueryRow};
pub use schedule::{Phase, PhaseRun, SystemExecutionInfo, SystemSpec};
pub use world::{CommitResult, RelationDesc, ResourceDesc, World};
