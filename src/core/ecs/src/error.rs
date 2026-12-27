//! ECS error types

use thiserror::Error;

use crate::entity::Entity;
use crate::ids::GroupId;

/// Errors from world, query, access, or schedule operations.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum EcsError {
    #[error("unknown component type 0x{0:016x}")]
    UnknownComponent(u64),
    #[error("entity is missing component 0x{0:016x}")]
    MissingComponent(u64),
    #[error("read of undeclared component 0x{0:016x}")]
    UndeclaredRead(u64),
    #[error("write of undeclared component 0x{0:016x}")]
    UndeclaredWrite(u64),
    #[error("unknown resource 0x{0:016x}")]
    MissingResource(u64),
    #[error("read of undeclared resource 0x{0:016x}")]
    UndeclaredResourceRead(u64),
    #[error("write of undeclared resource 0x{0:016x}")]
    UndeclaredResourceWrite(u64),
    #[error("resource 0x{0:016x} is already registered")]
    ResourceAlreadyRegistered(u64),
    #[error("resource 0x{0:016x} is not registered")]
    ResourceNotRegistered(u64),
    #[error("stale entity handle ({}:{})", .0.index(), .0.generation())]
    StaleEntity(Entity),
    #[error("component 0x{type_id:016x} expects {expected} bytes but got {actual}")]
    InvalidComponentSize {
        type_id: u64,
        expected: u32,
        actual: usize,
    },
    #[error("unknown group {0}")]
    UnknownGroup(GroupId),
    #[error("duplicate system name '{0}'")]
    DuplicateSystem(String),
    #[error("unknown system '{0}'")]
    UnknownSystem(String),
    #[error("system schedule cycle: {0:?}")]
    ScheduleCycle(Vec<String>),
    #[error("invalid layout: {0}")]
    InvalidLayout(String),
    #[error("invalid relation layout for component 0x{0:016x}")]
    InvalidRelationLayout(u64),
    #[error("relation component 0x{0:016x} must be modified through commands")]
    RelationRequiresCommand(u64),
    #[error("archetype has {0} components, exceeding the supported 64 columns")]
    TooManyComponents(usize),
    #[error("storage allocation failed: {0}")]
    StorageAllocation(String),
    #[error("block visitor failed: {0}")]
    BlockVisitorFailed(String),
}

/// Error from applying one buffered command at a commit point.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
#[error("command error in buffer {buffer} command {command}: {message}")]
pub struct CommandError {
    pub buffer: usize,
    pub command: usize,
    pub message: String,
}

/// Error recorded when a system panics or reports a managed failure.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
#[error("system '{system}' failed: {message}")]
pub struct SystemError {
    pub system: String,
    pub message: String,
    /// Frame number supplied to the failed system invocation.
    pub frame_number: u64,
    /// Managed status code, when the failure came through the managed ABI.
    pub status: Option<i32>,
    /// Zero-based visited block index, when the failure came from a block callback.
    pub block: Option<u32>,
}
