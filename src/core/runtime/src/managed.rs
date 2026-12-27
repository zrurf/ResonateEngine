//! Native block dispatch for managed systems over the stable C ABI

use parking_lot::Mutex;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

type FastHashMap<K, V> = hashbrown::HashMap<
    K,
    V,
    std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>,
>;

use resonate_abi::{
    ABI_VERSION, COMMAND_ADD_COMPONENT, COMMAND_ADD_TO_GROUP, COMMAND_DESPAWN,
    COMMAND_REMOVE_COMPONENT, COMMAND_REMOVE_FROM_GROUP, COMMAND_SET_COMPONENT, COMMAND_SPAWN,
    ComponentColumnView, ManagedCommand, ManagedCommandSink, ManagedEvent, ManagedEventSink,
    ManagedSystemEntry, ManagedSystemInvocation, STATUS_INVALID_ARGUMENT, STATUS_INVALID_COMMAND,
    STATUS_INVALID_ENTITY, STATUS_INVALID_EVENT, STATUS_OK,
};
use resonate_ecs::{
    CommandBuffer, ComponentValue, EcsError, Entity, GroupId, QueryFilter, SystemId, SystemSpec,
    World,
};
use resonate_events::EventBus;

use crate::callback_gate::ManagedCallbackGate;

/// Failure reported by a managed system invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSystemError {
    pub system_id: u64,
    pub status: i32,
    pub message: String,
}

struct QueuedCommand {
    kind: u32,
    entity: Entity,
    type_id: u64,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct CommandQueue {
    commands: Vec<QueuedCommand>,
    next_placeholder: u32,
}

impl CommandQueue {
    fn allocate_placeholder(&mut self) -> Option<Entity> {
        let slot = self.next_placeholder;
        if slot >= Entity::PLACEHOLDER_BIT {
            return None;
        }
        self.next_placeholder += 1;
        Some(Entity::placeholder(slot))
    }
}

/// Per-block command sink state: maps managed provisional placeholder handles
/// to canonical queue handles that stay unique across blocks of one system run.
struct CommandPushContext<'a> {
    queue: &'a mut CommandQueue,
    placeholders: FastHashMap<Entity, Entity>,
}

struct QueuedEvent {
    event_type: u64,
    payload: Vec<u8>,
}

#[derive(Default)]
struct EventQueue {
    events: Vec<QueuedEvent>,
}

unsafe extern "C" fn push_event(context: *mut c_void, event: *const ManagedEvent) -> i32 {
    if context.is_null() || event.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: context is the queue pointer supplied by the dispatcher.
    let queue = unsafe { &mut *(context as *mut EventQueue) };
    // SAFETY: event pointer was checked non-null; ABI layout is shared.
    let event = unsafe { &*event };
    if event.event_type == 0 || (event.data_length > 0 && event.data.is_null()) {
        return STATUS_INVALID_EVENT;
    }
    let payload = if event.data_length == 0 {
        Vec::new()
    } else {
        // SAFETY: managed caller guarantees data is valid for data_length bytes
        // during the push call; copy before returning.
        unsafe { std::slice::from_raw_parts(event.data, event.data_length as usize).to_vec() }
    };
    queue.events.push(QueuedEvent {
        event_type: event.event_type,
        payload,
    });
    STATUS_OK
}

/// Push one managed command into the active per-invocation queue.
///
/// # Safety
/// `context` must point to a live `CommandPushContext` and `command` must
/// point to a valid `ManagedCommand` whose `data` pointer is valid for
/// `data_length` bytes for the duration of this call.
unsafe extern "C" fn push_command(context: *mut c_void, command: *const ManagedCommand) -> i32 {
    if context.is_null() || command.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: context is the per-block push context pointer supplied by the
    // dispatcher and stays alive for the duration of the managed callback.
    let state = unsafe { &mut *(context as *mut CommandPushContext<'_>) };
    // SAFETY: command pointer was checked non-null; ABI layout is shared.
    let command = unsafe { &*command };
    let provisional = Entity::from(command.entity);
    if command.kind == COMMAND_SPAWN {
        if command.type_id != 0 || command.data_length != 0 {
            return STATUS_INVALID_COMMAND;
        }
        if !provisional.is_placeholder() || provisional.generation() != 0 {
            return STATUS_INVALID_ENTITY;
        }
        if state.placeholders.contains_key(&provisional) {
            return STATUS_INVALID_COMMAND;
        }
        let Some(canonical) = state.queue.allocate_placeholder() else {
            return STATUS_INVALID_ENTITY;
        };
        state.placeholders.insert(provisional, canonical);
        state.queue.commands.push(QueuedCommand {
            kind: COMMAND_SPAWN,
            entity: canonical,
            type_id: 0,
            bytes: Vec::new(),
        });
        return STATUS_OK;
    }
    let entity = if provisional.is_placeholder() {
        if provisional.generation() != 0 {
            return STATUS_INVALID_ENTITY;
        }
        let Some(&canonical) = state.placeholders.get(&provisional) else {
            return STATUS_INVALID_ENTITY;
        };
        canonical
    } else {
        if !provisional.is_valid() {
            return STATUS_INVALID_ENTITY;
        }
        provisional
    };
    let needs_payload = matches!(command.kind, COMMAND_ADD_COMPONENT | COMMAND_SET_COMPONENT);
    let bytes = if needs_payload {
        if command.type_id == 0 || (command.data_length > 0 && command.data.is_null()) {
            return STATUS_INVALID_COMMAND;
        }
        if command.data_length == 0 {
            Vec::new()
        } else {
            // SAFETY: managed caller guarantees data is valid for data_length
            // bytes during the push call; copy before returning.
            unsafe {
                std::slice::from_raw_parts(command.data, command.data_length as usize).to_vec()
            }
        }
    } else {
        Vec::new()
    };
    let valid = match command.kind {
        COMMAND_DESPAWN => true,
        COMMAND_ADD_COMPONENT | COMMAND_SET_COMPONENT | COMMAND_REMOVE_COMPONENT => {
            command.type_id != 0
        }
        COMMAND_ADD_TO_GROUP | COMMAND_REMOVE_FROM_GROUP => command.type_id <= u32::MAX as u64,
        _ => return STATUS_INVALID_COMMAND,
    };
    if !valid {
        return STATUS_INVALID_COMMAND;
    }
    state.queue.commands.push(QueuedCommand {
        kind: command.kind,
        entity,
        type_id: command.type_id,
        bytes,
    });
    STATUS_OK
}

fn apply_queue(queue: CommandQueue, commands: &mut CommandBuffer) {
    let mut placeholders: FastHashMap<Entity, Entity> = FastHashMap::default();
    for command in queue.commands {
        if command.kind == COMMAND_SPAWN {
            let spawned = commands.spawn_placeholder(std::iter::empty::<ComponentValue>());
            placeholders.insert(command.entity, spawned);
            continue;
        }
        let entity = if command.entity.is_placeholder() {
            let Some(&resolved) = placeholders.get(&command.entity) else {
                continue;
            };
            resolved
        } else {
            command.entity
        };
        match command.kind {
            COMMAND_DESPAWN => commands.despawn(entity),
            COMMAND_ADD_COMPONENT => {
                commands.add_component(entity, ComponentValue::new(command.type_id, command.bytes))
            }
            COMMAND_REMOVE_COMPONENT => {
                commands.remove_component(entity, command.type_id);
            }
            COMMAND_SET_COMPONENT => {
                commands.set_component(entity, ComponentValue::new(command.type_id, command.bytes))
            }
            COMMAND_ADD_TO_GROUP => {
                commands.add_to_group(entity, command.type_id as GroupId);
            }
            COMMAND_REMOVE_FROM_GROUP => {
                commands.remove_from_group(entity, command.type_id as GroupId);
            }
            _ => {}
        }
    }
}

/// Registers managed system entries as ECS systems and dispatches matching
/// storage blocks through the stable C ABI.
#[derive(Debug, Clone)]
pub struct ManagedSystemDispatcher {
    errors: Arc<Mutex<Vec<ManagedSystemError>>>,
    event_bus: Arc<Mutex<EventBus>>,
    gate: Arc<ManagedCallbackGate>,
}

impl Default for ManagedSystemDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ManagedSystemDispatcher {
    pub fn new() -> Self {
        Self::with_event_bus(Arc::new(Mutex::new(EventBus::new())))
    }

    /// Bind the dispatcher to an existing session/event bus.
    pub fn with_event_bus(event_bus: Arc<Mutex<EventBus>>) -> Self {
        Self::with_event_bus_and_gate(event_bus, Arc::new(ManagedCallbackGate::new()))
    }

    /// Bind the dispatcher to an event bus and a shared callback gate.
    pub fn with_event_bus_and_gate(
        event_bus: Arc<Mutex<EventBus>>,
        gate: Arc<ManagedCallbackGate>,
    ) -> Self {
        Self {
            errors: Arc::new(Mutex::new(Vec::new())),
            event_bus,
            gate,
        }
    }

    pub fn event_bus(&self) -> Arc<Mutex<EventBus>> {
        Arc::clone(&self.event_bus)
    }

    /// Shared callback gate used to quiesce managed callbacks before swaps.
    pub fn gate(&self) -> Arc<ManagedCallbackGate> {
        Arc::clone(&self.gate)
    }

    /// Register a managed system entry for the matching blocks of `query`.
    ///
    /// `columns` must be a subset of `query.with`; the system spec must declare
    /// the corresponding reads/writes so the scheduler orders access safely.
    pub fn register(
        &self,
        world: &mut World,
        spec: SystemSpec,
        query: QueryFilter,
        columns: Vec<u64>,
        system_id: u64,
        entry: ManagedSystemEntry,
    ) -> Result<SystemId, EcsError> {
        let errors = Arc::clone(&self.errors);
        let event_bus = Arc::clone(&self.event_bus);
        let gate = Arc::clone(&self.gate);
        let mut emitted_events = spec.emits.clone();
        emitted_events.sort_unstable();
        emitted_events.dedup();
        world.add_system(spec, move |context| {
            let phase_code = context.phase().code();
            let frame_number = context.frame_number();
            let tick_id = context.tick_id();
            let mut managed_status = STATUS_OK;
            let mut visited_blocks: u32 = 0;
            let mut failed_block = None;
            let mut queue = CommandQueue::default();
            let mut event_queue = EventQueue::default();
            let event_sink = ManagedEventSink {
                context: (&raw mut event_queue).cast::<c_void>(),
                push: Some(push_event),
            };
            let result = context.visit_query_blocks(query.clone(), &columns, |view| {
                let block_index = visited_blocks;
                visited_blocks = visited_blocks.saturating_add(1);
                let mut push_context = CommandPushContext {
                    queue: &mut queue,
                    placeholders: FastHashMap::default(),
                };
                let sink = ManagedCommandSink {
                    context: (&raw mut push_context).cast::<c_void>(),
                    push: Some(push_command),
                };
                let abi_columns: Vec<ComponentColumnView> = view
                    .columns
                    .iter()
                    .map(|column| ComponentColumnView {
                        type_id: column.type_id,
                        data: column.data,
                        stride: column.stride,
                        element_size: column.element_size,
                    })
                    .collect();
                let invocation = ManagedSystemInvocation {
                    abi_version: ABI_VERSION,
                    phase: phase_code,
                    column_count: abi_columns.len() as u32,
                    entity_count: view.entity_count,
                    system_id,
                    frame_number,
                    tick_id,
                    entities: view.entities_as_handles(),
                    columns: if abi_columns.is_empty() {
                        ptr::null()
                    } else {
                        abi_columns.as_ptr()
                    },
                    commands: &sink,
                    events: &event_sink,
                };
                let status = {
                    let _callback_guard = gate.enter();
                    // SAFETY: the entry pointer is the fixed managed dispatcher for
                    // this system; borrowed pointers stay valid for this callback.
                    unsafe { entry(&invocation) }
                };
                if status != STATUS_OK {
                    managed_status = status;
                    failed_block = Some(block_index);
                    return Err(format!(
                        "managed system returned status {status} in block {block_index}"
                    ));
                }
                Ok(())
            });
            match result {
                Ok(_) => {
                    apply_queue(queue, context.commands());
                    if !event_queue.events.is_empty() {
                        let mut first_error = None;
                        {
                            let mut bus = event_bus.lock();
                            for event in event_queue.events {
                                let published = if emitted_events
                                    .binary_search(&event.event_type)
                                    .is_ok()
                                {
                                    bus.publish_phase(system_id, event.event_type, event.payload)
                                } else {
                                    bus.publish_delayed(system_id, event.event_type, event.payload)
                                };
                                if let Err(error) = published {
                                    first_error = Some(error.to_string());
                                    break;
                                }
                            }
                        }
                        if let Some(message) = first_error {
                            let mut guard = errors.lock();
                            guard.push(ManagedSystemError {
                                system_id,
                                status: STATUS_INVALID_EVENT,
                                message: message.clone(),
                            });
                            drop(guard);
                            context.report_failure(STATUS_INVALID_EVENT, None, message);
                        }
                    }
                }
                Err(error) => {
                    let status = if managed_status != STATUS_OK {
                        managed_status
                    } else {
                        STATUS_INVALID_ARGUMENT
                    };
                    let message = error.to_string();
                    let mut guard = errors.lock();
                    guard.push(ManagedSystemError {
                        system_id,
                        status,
                        message: message.clone(),
                    });
                    drop(guard);
                    let block = failed_block.or_else(|| {
                        (visited_blocks > 0).then_some(visited_blocks.saturating_sub(1))
                    });
                    context.report_failure(status, block, message);
                }
            }
        })
    }

    /// Remove and return all captured errors.
    pub fn drain_errors(&self) -> Vec<ManagedSystemError> {
        let mut guard = self.errors.lock();
        std::mem::take(&mut *guard)
    }

    /// Copy captured errors without clearing them.
    pub fn errors(&self) -> Vec<ManagedSystemError> {
        let guard = self.errors.lock();
        guard.clone()
    }
}
