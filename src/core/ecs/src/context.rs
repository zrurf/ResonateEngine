//! System execution context with declaration-checked access

use core::fmt;
use std::any::Any;
use std::sync::Arc;

use crate::block::{BlockView, BlockVisitStats};
use crate::command::CommandBuffer;
use crate::entity::Entity;
use crate::error::EcsError;
use crate::ids::SystemId;
use crate::query::{QueryAccess, QueryFilter, QueryIter};
use crate::schedule::{Phase, SystemExecutionInfo, SystemSpec};
use crate::world::World;

/// Raw world pointer handed to systems executing on worker threads.
#[derive(Clone, Copy)]
pub(crate) struct WorldPtr(pub *mut World);

// SAFETY: the schedule guarantees structurally frozen world access and
// conflicts are serialized by the dependency DAG; only disjoint component and
// resource columns are mutated concurrently.
unsafe impl Send for WorldPtr {}
unsafe impl Sync for WorldPtr {}

/// Normalized declaration of the data a system may access.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccessSpec {
    pub reads: Vec<u64>,
    pub writes: Vec<u64>,
    pub reads_resources: Vec<u64>,
    pub writes_resources: Vec<u64>,
    pub emits: Vec<u64>,
    pub consumes: Vec<u64>,
}

impl AccessSpec {
    pub(crate) fn from_spec(spec: &SystemSpec) -> Self {
        Self {
            reads: spec.reads.clone(),
            writes: spec.writes.clone(),
            reads_resources: spec.reads_resources.clone(),
            writes_resources: spec.writes_resources.clone(),
            emits: spec.emits.clone(),
            consumes: spec.consumes.clone(),
        }
    }

    pub(crate) fn can_read_component(&self, type_id: u64) -> bool {
        self.reads.binary_search(&type_id).is_ok() || self.writes.binary_search(&type_id).is_ok()
    }

    pub(crate) fn can_write_component(&self, type_id: u64) -> bool {
        self.writes.binary_search(&type_id).is_ok()
    }

    pub(crate) fn can_read_resource(&self, type_id: u64) -> bool {
        self.reads_resources.binary_search(&type_id).is_ok()
            || self.writes_resources.binary_search(&type_id).is_ok()
    }

    pub(crate) fn can_write_resource(&self, type_id: u64) -> bool {
        self.writes_resources.binary_search(&type_id).is_ok()
    }

    pub(crate) fn can_emit_event(&self, event_type: u64) -> bool {
        self.emits.binary_search(&event_type).is_ok()
    }

    pub(crate) fn can_consume_event(&self, event_type: u64) -> bool {
        self.consumes.binary_search(&event_type).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReportedSystemError {
    pub status: Option<i32>,
    pub block: Option<u32>,
    pub message: String,
}

/// Per-system execution context.
pub struct SystemContext {
    world: WorldPtr,
    access: Arc<AccessSpec>,
    commands: CommandBuffer,
    system_id: SystemId,
    phase: Phase,
    info: SystemExecutionInfo,
    extensions: Vec<Arc<dyn Any + Send + Sync>>,
    reported_errors: Vec<ReportedSystemError>,
}

impl fmt::Debug for SystemContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemContext")
            .field("access", &self.access)
            .field("commands", &self.commands.len())
            .finish_non_exhaustive()
    }
}

impl SystemContext {
    pub(crate) fn new(
        world: WorldPtr,
        access: Arc<AccessSpec>,
        system_id: SystemId,
        phase: Phase,
        info: SystemExecutionInfo,
        extensions: Vec<Arc<dyn Any + Send + Sync>>,
    ) -> Self {
        Self {
            world,
            access,
            commands: CommandBuffer::new(),
            system_id,
            phase,
            info,
            extensions,
            reported_errors: Vec::new(),
        }
    }

    pub(crate) fn into_commands(self) -> CommandBuffer {
        self.commands
    }

    pub(crate) fn take_reported_errors(&mut self) -> Vec<ReportedSystemError> {
        std::mem::take(&mut self.reported_errors)
    }

    /// Report a system failure without panicking.
    ///
    /// Any commands queued by the failing system are discarded by the
    /// scheduler. In-place component writes performed before the failure may
    /// already be visible and are not rolled back.
    pub fn report_failure(&mut self, status: i32, block: Option<u32>, message: impl Into<String>) {
        self.reported_errors.push(ReportedSystemError {
            status: Some(status),
            block,
            message: message.into(),
        });
    }

    /// Stable identifier of the executing system.
    pub fn system_id(&self) -> SystemId {
        self.system_id
    }

    /// Opaque runtime extension supplied to the current phase run.
    pub fn extension<T: Any + Send + Sync + 'static>(&self) -> Option<&T> {
        self.extensions
            .iter()
            .find_map(|ext| ext.as_ref().downcast_ref::<T>())
    }

    /// Whether this system declared publishing `event_type` to the phase channel.
    pub fn can_emit_event(&self, event_type: u64) -> bool {
        self.access.can_emit_event(event_type)
    }

    /// Whether this system declared consuming `event_type` from the phase channel.
    pub fn can_consume_event(&self, event_type: u64) -> bool {
        self.access.can_consume_event(event_type)
    }

    /// Phase currently executing.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Frame number provided by the runtime for this phase run.
    pub fn frame_number(&self) -> u64 {
        self.info.frame_number
    }

    /// Tick id provided by the runtime for this phase run.
    pub fn tick_id(&self) -> u64 {
        self.info.tick_id
    }

    /// Queue structural commands for the next commit point.
    pub fn commands(&mut self) -> &mut CommandBuffer {
        &mut self.commands
    }

    /// Whether the entity handle is currently alive.
    pub fn is_alive(&self, entity: Entity) -> bool {
        // SAFETY: world pointer valid for the system execution window.
        unsafe { (&*self.world.0).is_alive(entity) }
    }

    /// Current entity count.
    pub fn entity_count(&self) -> usize {
        // SAFETY: world pointer valid for the system execution window.
        unsafe { (&*self.world.0).entity_count() }
    }

    /// Start a checked query with the system's declared access.
    ///
    /// The mutable borrow prevents a second iterator from being created while
    /// the first is alive, so query rows cannot alias each other:
    ///
    /// ```compile_fail
    /// fn overlapping_queries(ctx: &mut resonate_ecs::SystemContext) {
    ///     let first = ctx.query(resonate_ecs::QueryFilter::new()).unwrap();
    ///     let second = ctx.query(resonate_ecs::QueryFilter::new()).unwrap();
    ///     drop(first);
    ///     drop(second);
    /// }
    /// ```
    pub fn query(&mut self, filter: QueryFilter) -> Result<QueryIter<'_>, EcsError> {
        // SAFETY: world pointer valid for the system execution window.
        let world = unsafe { &*self.world.0 };
        for type_id in filter.with.iter().chain(filter.without.iter()) {
            if world.registry.component(*type_id).is_none() {
                return Err(EcsError::UnknownComponent(*type_id));
            }
        }
        let relation_types = world.relations.keys().copied().collect();
        let access = Arc::new(QueryAccess {
            reads: self.access.reads.clone(),
            writes: self.access.writes.clone(),
            relation_types,
            read_any: false,
        });
        // SAFETY: the context borrow keeps the world structurally stable for
        // the iterator lifetime and the access snapshot enforces declarations.
        Ok(unsafe { QueryIter::from_raw(self.world.0, filter, access) })
    }

    /// Collect matching entities in deterministic block order.
    pub fn query_entities(&mut self, filter: QueryFilter) -> Result<Vec<Entity>, EcsError> {
        Ok(self.query(filter)?.map(|row| row.entity()).collect())
    }

    /// Visit matching storage blocks with borrowed raw component column pointers.
    ///
    /// Requested columns must be declared readable/writable by the system and
    /// must be present in the query filter. Writable columns are marked
    /// modified for every visited row so the next commit reports changes.
    pub fn visit_query_blocks<F>(
        &self,
        filter: QueryFilter,
        column_types: &[u64],
        mut visitor: F,
    ) -> Result<BlockVisitStats, EcsError>
    where
        F: FnMut(BlockView<'_>) -> Result<(), String>,
    {
        let filter = filter.normalized();
        // SAFETY: world pointer valid for the system execution window.
        let world = unsafe { &*self.world.0 };
        for type_id in filter.with.iter().chain(filter.without.iter()) {
            if world.schema_registry().component(*type_id).is_none() {
                return Err(EcsError::UnknownComponent(*type_id));
            }
        }
        let mut write_mask = Vec::with_capacity(column_types.len());
        for type_id in column_types {
            if world.schema_registry().component(*type_id).is_none() {
                return Err(EcsError::UnknownComponent(*type_id));
            }
            if !self.access.can_read_component(*type_id) {
                return Err(EcsError::UndeclaredRead(*type_id));
            }
            let writable = self.access.can_write_component(*type_id);
            if writable && world.relations.contains_key(type_id) {
                return Err(EcsError::RelationRequiresCommand(*type_id));
            }
            write_mask.push(writable);
        }
        world.visit_blocks_with_columns(&filter, column_types, &write_mask, &mut visitor)
    }

    /// Read component bytes; requires a matching read or write declaration.
    pub fn read_component<'a>(
        &'a self,
        entity: Entity,
        type_id: u64,
    ) -> Result<&'a [u8], EcsError> {
        if !self.access.can_read_component(type_id) {
            return Err(EcsError::UndeclaredRead(type_id));
        }
        // SAFETY: world pointer valid for the system execution window.
        let world: &'a World = unsafe { &*self.world.0 };
        if world.schema_registry().component(type_id).is_none() {
            return Err(EcsError::UnknownComponent(type_id));
        }
        if !world.is_alive(entity) {
            return Err(EcsError::StaleEntity(entity));
        }
        world
            .component_bytes(entity, type_id)
            .ok_or(EcsError::MissingComponent(type_id))
    }

    /// Write component bytes; requires a write declaration.
    pub fn write_component(
        &mut self,
        entity: Entity,
        type_id: u64,
        bytes: &[u8],
    ) -> Result<(), EcsError> {
        if !self.access.can_write_component(type_id) {
            return Err(EcsError::UndeclaredWrite(type_id));
        }
        // SAFETY: world pointer valid for the system execution window.
        let world = unsafe { &*self.world.0 };
        world.write_component_shared(entity, type_id, bytes)
    }

    /// Read resource bytes; requires a matching read or write declaration.
    pub fn resource<'a>(&'a self, type_id: u64) -> Result<&'a [u8], EcsError> {
        if !self.access.can_read_resource(type_id) {
            return Err(EcsError::UndeclaredResourceRead(type_id));
        }
        // SAFETY: world pointer valid for the system execution window.
        let world: &'a World = unsafe { &*self.world.0 };
        world
            .resource_bytes(type_id)
            .ok_or(EcsError::MissingResource(type_id))
    }

    /// Write resource bytes; requires a write declaration.
    pub fn write_resource(&mut self, type_id: u64, bytes: &[u8]) -> Result<(), EcsError> {
        if !self.access.can_write_resource(type_id) {
            return Err(EcsError::UndeclaredResourceWrite(type_id));
        }
        // SAFETY: world pointer valid for the system execution window.
        let world = unsafe { &*self.world.0 };
        world.write_resource_shared(type_id, bytes)
    }
}
