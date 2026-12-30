use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use resonate_abi::{
    COMMAND_ADD_COMPONENT, COMMAND_DESPAWN, COMMAND_SPAWN, EntityHandle, ManagedCommand,
    ManagedEvent, ManagedSystemInvocation, STATUS_INVALID_ARGUMENT, STATUS_INVALID_ENTITY,
    STATUS_OK,
};
use resonate_ecs::{CommandBuffer, ComponentValue, Phase, QueryFilter, SystemSpec, World};
use resonate_events::EventType;
use resonate_runtime::{ManagedSystemDispatcher, PhaseEvents, Session};
use resonate_schemas::{ComponentType, TypeLayout, stable_type_id};

static CALLS: AtomicUsize = AtomicUsize::new(0);
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static LAST_TICK: AtomicU64 = AtomicU64::new(0);
static LAST_SYSTEM: AtomicU64 = AtomicU64::new(0);
static LAST_PHASE: AtomicU32 = AtomicU32::new(0);

fn health_component() -> ComponentType {
    let qualified = "test.Health";
    ComponentType {
        type_id: stable_type_id(qualified),
        qualified_name: qualified.to_string(),
        module: "test".to_string(),
        name: "Health".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 4, align: 4 },
        layout_hash: "hash-Health".to_string(),
        migrations: Vec::new(),
    }
}

extern "C" fn increment_health(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    CALLS.fetch_add(1, Ordering::SeqCst);
    LAST_FRAME.store(invocation.frame_number, Ordering::SeqCst);
    LAST_TICK.store(invocation.tick_id, Ordering::SeqCst);
    LAST_SYSTEM.store(invocation.system_id, Ordering::SeqCst);
    LAST_PHASE.store(invocation.phase, Ordering::SeqCst);
    if invocation.column_count != 1 || invocation.columns.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let column = unsafe { &*invocation.columns };
    if column.element_size != std::mem::size_of::<i32>() as u32
        || column.stride < column.element_size
    {
        return STATUS_INVALID_ARGUMENT;
    }
    for index in 0..invocation.entity_count as usize {
        let pointer = unsafe {
            column
                .data
                .add(index * column.stride as usize)
                .cast::<i32>()
        };
        unsafe {
            *pointer = (*pointer).wrapping_add(1);
        }
    }
    STATUS_OK
}

extern "C" fn failing_system(_invocation: *const ManagedSystemInvocation) -> i32 {
    -3
}

#[test]
fn managed_dispatcher_dispatches_blocks_with_metadata_and_marks_modified() {
    let health = health_component();
    let health_id = health.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in [10i32, 20, 30] {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    let entities = committed.spawned;

    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.health", Phase::FixedUpdate).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            42,
            increment_health,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session
        .run_frame(Duration::from_millis(25), None, None)
        .unwrap();
    assert_eq!(report.ticks.len(), 2);
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(LAST_FRAME.load(Ordering::SeqCst), 1);
    assert_eq!(LAST_TICK.load(Ordering::SeqCst), 1);
    assert_eq!(LAST_SYSTEM.load(Ordering::SeqCst), 42);
    assert_eq!(LAST_PHASE.load(Ordering::SeqCst), Phase::FixedUpdate.code());
    assert!(dispatcher.errors().is_empty());

    for (entity, expected) in entities.iter().zip([12i32, 22, 32]) {
        let bytes = session.world().component_bytes(*entity, health_id).unwrap();
        assert_eq!(i32::from_ne_bytes(bytes.try_into().unwrap()), expected);
    }
    assert_eq!(report.changes.modified_components.len(), 3);

    let update = SystemSpec::new("managed.failing", Phase::Update).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            update,
            QueryFilter::new().with(health_id),
            vec![health_id],
            99,
            failing_system,
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.frame_aborted);
    assert_eq!(report.system_errors.len(), 1);
    assert_eq!(report.system_errors[0].system, "managed.failing");
    assert_eq!(report.system_errors[0].frame_number, 2);
    assert_eq!(report.system_errors[0].status, Some(-3));
    assert_eq!(report.system_errors[0].block, Some(0));
    assert!(report.system_errors[0].message.contains("-3"));
    let errors = dispatcher.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].system_id, 99);
    assert_eq!(errors[0].status, -3);
    assert!(errors[0].message.contains("-3"));

    // Undeclared column access is rejected by ECS before any block is visited.
    let unauthorized = SystemSpec::new("managed.unauthorized", Phase::LateUpdate);
    dispatcher
        .register(
            session.world_mut(),
            unauthorized,
            QueryFilter::new().with(health_id),
            vec![health_id],
            100,
            increment_health,
        )
        .unwrap();
    let _ = session.run_frame(Duration::ZERO, None, None).unwrap();
    let errors: Vec<_> = dispatcher
        .drain_errors()
        .into_iter()
        .filter(|error| error.system_id == 100)
        .collect();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].status, STATUS_INVALID_ARGUMENT);
    assert!(errors[0].message.contains("undeclared"));
}

extern "C" fn despawn_all_command_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.commands.is_null() || invocation.entity_count > 0 && invocation.entities.is_null()
    {
        return STATUS_INVALID_ARGUMENT;
    }
    let sink = unsafe { &*invocation.commands };
    let Some(push) = sink.push else {
        return STATUS_INVALID_ARGUMENT;
    };
    for index in 0..invocation.entity_count as usize {
        let entity = unsafe { *invocation.entities.add(index) };
        let command = ManagedCommand {
            kind: COMMAND_DESPAWN,
            reserved: 0,
            entity,
            type_id: 0,
            data: std::ptr::null(),
            data_length: 0,
            reserved2: 0,
        };
        let status = unsafe { push(sink.context, &command) };
        if status != STATUS_OK {
            return status;
        }
    }
    STATUS_OK
}

extern "C" fn fail_after_command_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    let status = despawn_all_command_entry(invocation);
    if status != STATUS_OK {
        return status;
    }
    -3
}

fn health_world(values: &[i32]) -> (World, u64) {
    let health = health_component();
    let health_id = health.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();
    let mut spawn = CommandBuffer::new();
    for value in values {
        spawn.spawn([ComponentValue::new(health_id, value.to_le_bytes().to_vec())]);
    }
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty());
    (world, health_id)
}

#[test]
fn managed_dispatcher_applies_queued_commands_only_on_success() {
    let (world, health_id) = health_world(&[10, 20, 30]);
    let dispatcher = ManagedSystemDispatcher::new();
    let mut world = world;
    let spec = SystemSpec::new("managed.despawn", Phase::Update).reads(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            7,
            despawn_all_command_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.command_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(session.world().entity_count(), 0);
    assert_eq!(report.changes.removed_entities.len(), 3);

    let (world, health_id) = health_world(&[1, 2]);
    let dispatcher = ManagedSystemDispatcher::new();
    let mut world = world;
    let spec = SystemSpec::new("managed.fail_commands", Phase::Update).reads(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            8,
            fail_after_command_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let _ = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert_eq!(session.world().entity_count(), 2);
    let errors = dispatcher.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].system_id, 8);
    assert_eq!(errors[0].status, -3);
}

const PING_EVENT_ID: u64 = 0xA11CE;

extern "C" fn publish_events_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.events.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let sink = unsafe { &*invocation.events };
    let Some(push) = sink.push else {
        return STATUS_INVALID_ARGUMENT;
    };
    for index in 0..invocation.entity_count {
        let payload = index as i32;
        let event = ManagedEvent {
            event_type: PING_EVENT_ID,
            data: (&payload as *const i32).cast(),
            data_length: std::mem::size_of::<i32>() as u32,
            reserved: 0,
        };
        let status = unsafe { push(sink.context, &event) };
        if status != STATUS_OK {
            return status;
        }
    }
    STATUS_OK
}

extern "C" fn fail_after_event_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    let status = publish_events_entry(invocation);
    if status != STATUS_OK {
        return status;
    }
    -3
}

#[test]
fn managed_dispatcher_publishes_events_at_commit_and_discards_on_failure() {
    let (world, health_id) = health_world(&[1, 2]);
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.ManagedPing".to_string(),
            layout_hash: "hash-ManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.publish", Phase::FixedUpdate).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            5,
            publish_events_entry,
        )
        .unwrap();
    let _ = session
        .run_frame(Duration::from_millis(10), None, None)
        .unwrap();
    assert!(dispatcher.errors().is_empty());
    let events: Vec<_> = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PING_EVENT_ID)
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].producer, 5);
    assert_eq!(events[1].producer, 5);
    assert_eq!(
        i32::from_ne_bytes(events[0].payload.as_ref().try_into().unwrap()),
        0
    );
    assert_eq!(
        i32::from_ne_bytes(events[1].payload.as_ref().try_into().unwrap()),
        1
    );

    let (world, health_id) = health_world(&[1, 2]);
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.ManagedPing".to_string(),
            layout_hash: "hash-ManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.fail_event", Phase::Update).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            6,
            fail_after_event_entry,
        )
        .unwrap();
    let _ = session.run_frame(Duration::ZERO, None, None).unwrap();
    let ping_count = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PING_EVENT_ID)
        .count();
    assert_eq!(ping_count, 0);
    let errors = dispatcher.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].system_id, 6);
    assert_eq!(errors[0].status, -3);
}

extern "C" fn spawn_placeholder_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.column_count != 1 || invocation.columns.is_null() || invocation.commands.is_null()
    {
        return STATUS_INVALID_ARGUMENT;
    }
    let column = unsafe { &*invocation.columns };
    let sink = unsafe { &*invocation.commands };
    let Some(push) = sink.push else {
        return STATUS_INVALID_ARGUMENT;
    };
    for index in 0..invocation.entity_count {
        let placeholder = EntityHandle::new(0x8000_0001 + index, 0);
        let spawn = ManagedCommand {
            kind: COMMAND_SPAWN,
            reserved: 0,
            entity: placeholder,
            type_id: 0,
            data: std::ptr::null(),
            data_length: 0,
            reserved2: 0,
        };
        let status = unsafe { push(sink.context, &spawn) };
        if status != STATUS_OK {
            return status;
        }
        let mut value = 100i32 + index as i32;
        let add = ManagedCommand {
            kind: COMMAND_ADD_COMPONENT,
            reserved: 0,
            entity: placeholder,
            type_id: column.type_id,
            data: (&raw mut value).cast(),
            data_length: std::mem::size_of::<i32>() as u32,
            reserved2: 0,
        };
        let status = unsafe { push(sink.context, &add) };
        if status != STATUS_OK {
            return status;
        }
    }
    STATUS_OK
}

extern "C" fn invalid_spawn_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.commands.is_null() || invocation.entities.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let sink = unsafe { &*invocation.commands };
    let Some(push) = sink.push else {
        return STATUS_INVALID_ARGUMENT;
    };
    let command = ManagedCommand {
        kind: COMMAND_SPAWN,
        reserved: 0,
        entity: unsafe { *invocation.entities },
        type_id: 0,
        data: std::ptr::null(),
        data_length: 0,
        reserved2: 0,
    };
    unsafe { push(sink.context, &command) }
}

#[test]
fn managed_dispatcher_resolves_spawn_placeholders_at_commit() {
    let (mut world, health_id) = health_world(&[5, 6]);
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.spawn", Phase::Update).reads(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            9,
            spawn_placeholder_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.command_errors.is_empty());
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(session.world().entity_count(), 4);
    assert_eq!(report.changes.added_entities.len(), 2);
    let values: Vec<i32> = report
        .changes
        .added_entities
        .iter()
        .map(|entity| {
            let bytes = session.world().component_bytes(*entity, health_id).unwrap();
            i32::from_ne_bytes(bytes.try_into().unwrap())
        })
        .collect();
    assert_eq!(values, vec![100, 101]);
}

#[test]
fn managed_dispatcher_rejects_spawn_without_placeholder_handle() {
    let (mut world, health_id) = health_world(&[5, 6]);
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.invalid_spawn", Phase::Update).reads(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            10,
            invalid_spawn_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert_eq!(session.world().entity_count(), 2);
    assert!(report.changes.added_entities.is_empty());
    let errors = dispatcher.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].system_id, 10);
    assert_eq!(errors[0].status, STATUS_INVALID_ENTITY);
}

#[test]
fn managed_dispatcher_routes_declared_emits_to_same_phase_channel() {
    let (world, health_id) = health_world(&[1, 2]);
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.PhaseManagedPing".to_string(),
            layout_hash: "hash-PhaseManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let observed = Arc::new(Mutex::new(Vec::<i32>::new()));
    let consumer_observed = Arc::clone(&observed);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("native.same_phase.consumer", Phase::Update).consumes(PING_EVENT_ID),
            move |ctx| {
                let events = ctx.extension::<PhaseEvents>().unwrap();
                let records = events.consume(ctx, PING_EVENT_ID).unwrap();
                let mut guard = consumer_observed.lock();
                for record in records {
                    guard.push(i32::from_ne_bytes(
                        record.payload.as_ref().try_into().unwrap(),
                    ));
                }
            },
        )
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.same_phase.publisher", Phase::Update)
        .emits(PING_EVENT_ID)
        .reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            Vec::new(),
            5,
            publish_events_entry,
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert!(report.command_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    assert_eq!(observed.lock().as_slice(), &[0, 1]);
    let drained: Vec<_> = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PING_EVENT_ID)
        .collect();
    assert!(drained.is_empty());
}

extern "C" fn increment_health_quiet(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.column_count != 1 || invocation.columns.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let column = unsafe { &*invocation.columns };
    if column.element_size != std::mem::size_of::<i32>() as u32
        || column.stride < column.element_size
    {
        return STATUS_INVALID_ARGUMENT;
    }
    for index in 0..invocation.entity_count as usize {
        let pointer = unsafe {
            column
                .data
                .add(index * column.stride as usize)
                .cast::<i32>()
        };
        unsafe {
            *pointer = (*pointer).wrapping_add(1);
        }
    }
    STATUS_OK
}

#[test]
fn managed_dispatcher_visits_group_filtered_blocks() {
    let (mut world, health_id) = health_world(&[10, 20, 30, 40]);
    let group = world.create_group("selected");
    let entities = world.query_entities(&QueryFilter::new().with(health_id));
    let mut groups = CommandBuffer::new();
    groups.add_to_group(entities[1], group);
    groups.add_to_group(entities[2], group);
    let committed = world.commit_one(&mut groups);
    assert!(committed.errors.is_empty());

    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.group_health", Phase::Update).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id).in_group(group),
            vec![health_id],
            11,
            increment_health_quiet,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.command_errors.is_empty());
    assert!(report.system_errors.is_empty());
    assert!(dispatcher.errors().is_empty());
    for (entity, expected) in entities.iter().zip([10i32, 21, 31, 40]) {
        let bytes = session.world().component_bytes(*entity, health_id).unwrap();
        assert_eq!(i32::from_ne_bytes(bytes.try_into().unwrap()), expected);
    }
    let modified: Vec<_> = report
        .changes
        .modified_components
        .iter()
        .map(|change| change.entity)
        .collect();
    assert_eq!(modified, vec![entities[1], entities[2]]);
}

static M1_BLOCK_CALLS: AtomicUsize = AtomicUsize::new(0);
static M1_FIRST_BLOCK_ENTITIES: AtomicUsize = AtomicUsize::new(0);
static M1_SECOND_BLOCK_ENTITIES: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fail_on_second_block_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.column_count != 1
        || invocation.columns.is_null()
        || invocation.commands.is_null()
        || invocation.events.is_null()
    {
        return STATUS_INVALID_ARGUMENT;
    }
    let block = M1_BLOCK_CALLS.fetch_add(1, Ordering::SeqCst);
    if block == 0 {
        M1_FIRST_BLOCK_ENTITIES.store(invocation.entity_count as usize, Ordering::SeqCst);
    } else {
        M1_SECOND_BLOCK_ENTITIES.store(invocation.entity_count as usize, Ordering::SeqCst);
    }
    let column = unsafe { &*invocation.columns };
    let value = if block == 0 { 11i32 } else { 12i32 };
    for index in 0..invocation.entity_count as usize {
        let pointer = unsafe {
            column
                .data
                .add(index * column.stride as usize)
                .cast::<i32>()
        };
        unsafe {
            *pointer = value;
        }
    }
    if block == 0 {
        let sink = unsafe { &*invocation.commands };
        let Some(push) = sink.push else {
            return STATUS_INVALID_ARGUMENT;
        };
        let spawn = ManagedCommand {
            kind: COMMAND_SPAWN,
            reserved: 0,
            entity: EntityHandle::new(0x8000_0010, 0),
            type_id: 0,
            data: std::ptr::null(),
            data_length: 0,
            reserved2: 0,
        };
        let status = unsafe { push(sink.context, &spawn) };
        if status != STATUS_OK {
            return status;
        }
        let event_sink = unsafe { &*invocation.events };
        let Some(push_event) = event_sink.push else {
            return STATUS_INVALID_ARGUMENT;
        };
        let payload = 42i32;
        let event = ManagedEvent {
            event_type: PING_EVENT_ID,
            data: (&payload as *const i32).cast(),
            data_length: std::mem::size_of::<i32>() as u32,
            reserved: 0,
        };
        let status = unsafe { push_event(event_sink.context, &event) };
        if status != STATUS_OK {
            return status;
        }
        return STATUS_OK;
    }
    -7
}

#[test]
fn managed_failure_in_second_block_discards_queue_and_reports_structured_error() {
    M1_BLOCK_CALLS.store(0, Ordering::SeqCst);
    M1_FIRST_BLOCK_ENTITIES.store(0, Ordering::SeqCst);
    M1_SECOND_BLOCK_ENTITIES.store(0, Ordering::SeqCst);
    let values = vec![10i32; 820];
    let (world, health_id) = health_world(&values);
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    session
        .events()
        .register_event_type(EventType {
            type_id: PING_EVENT_ID,
            name: "test.ManagedPing".to_string(),
            layout_hash: "hash-ManagedPing".to_string(),
            size: Some(4),
        })
        .unwrap();
    let dispatcher = ManagedSystemDispatcher::with_event_bus(session.event_bus());
    let spec = SystemSpec::new("managed.second-block-failure", Phase::Update)
        .writes(health_id)
        .emits(PING_EVENT_ID);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            77,
            fail_on_second_block_entry,
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    // Layout guard: 819 rows in the first 16 KiB block, the 820th in a second block.
    assert_eq!(M1_BLOCK_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(M1_FIRST_BLOCK_ENTITIES.load(Ordering::SeqCst), 819);
    assert_eq!(M1_SECOND_BLOCK_ENTITIES.load(Ordering::SeqCst), 1);

    assert!(report.frame_aborted);
    assert_eq!(report.system_errors.len(), 1);
    let error = &report.system_errors[0];
    assert_eq!(error.system, "managed.second-block-failure");
    assert_eq!(error.frame_number, 1);
    assert_eq!(error.status, Some(-7));
    assert_eq!(error.block, Some(1));
    assert!(error.message.contains("block 1"));
    let dispatcher_errors = dispatcher.drain_errors();
    assert_eq!(dispatcher_errors.len(), 1);
    assert_eq!(dispatcher_errors[0].system_id, 77);
    assert_eq!(dispatcher_errors[0].status, -7);

    // Queued spawn and event are discarded with the failed invocation.
    assert_eq!(session.world().entity_count(), 820);
    assert!(
        session
            .drain_events()
            .iter()
            .all(|event| event.event_type != PING_EVENT_ID)
    );

    // First-block writes persist and are marked modified; failed-block writes
    // may have landed in place but the block is not marked modified.
    let entities = session
        .world()
        .query_entities(&QueryFilter::new().with(health_id));
    assert_eq!(entities.len(), 820);
    for (index, entity) in entities.iter().enumerate() {
        let value = i32::from_ne_bytes(
            session
                .world()
                .component_bytes(*entity, health_id)
                .unwrap()
                .try_into()
                .unwrap(),
        );
        assert_eq!(value, if index < 819 { 11 } else { 12 });
    }
    let modified: Vec<_> = report
        .changes
        .modified_components
        .iter()
        .map(|change| change.entity)
        .collect();
    assert_eq!(modified.len(), 819);
    assert!(modified.contains(&entities[0]));
    assert!(modified.contains(&entities[818]));
    assert!(!modified.contains(&entities[819]));
}

fn parent_component() -> ComponentType {
    let qualified = "test.Parent";
    ComponentType {
        type_id: stable_type_id(qualified),
        qualified_name: qualified.to_string(),
        module: "test".to_string(),
        name: "Parent".to_string(),
        version: 1,
        derived: false,
        fields: Vec::new(),
        layout: TypeLayout { size: 8, align: 4 },
        layout_hash: "hash-Parent".to_string(),
        migrations: Vec::new(),
    }
}

extern "C" fn mutate_readonly_column_entry(invocation: *const ManagedSystemInvocation) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.column_count != 1 || invocation.columns.is_null() || invocation.entity_count == 0
    {
        return STATUS_INVALID_ARGUMENT;
    }
    let column = unsafe { &*invocation.columns };
    // Stand in for a managed/C# read-only view that writes through its raw
    // column pointer instead of routing the change through commands.
    unsafe {
        *column.data = 0xAB;
    }
    STATUS_OK
}

#[test]
fn managed_readonly_relation_and_health_writes_are_rejected_without_mutation() {
    let health = health_component();
    let parent = parent_component();
    let health_id = health.type_id;
    let parent_id = parent.type_id;
    let mut world = World::new();
    world.register_component(health).unwrap();
    world.register_component(parent).unwrap();
    world.register_relation(parent_id, 0).unwrap();
    let mut spawn = CommandBuffer::new();
    spawn.spawn([ComponentValue::new(health_id, 10i32.to_ne_bytes().to_vec())]);
    spawn.spawn([ComponentValue::new(health_id, 20i32.to_ne_bytes().to_vec())]);
    let committed = world.commit_one(&mut spawn);
    assert!(committed.errors.is_empty(), "{:?}", committed.errors);
    let (plain_entity, child_entity) = (committed.spawned[0], committed.spawned[1]);
    // Point child's Parent component at the plain entity (valid relation target).
    let mut relation = CommandBuffer::new();
    let mut parent_bytes = Vec::with_capacity(8);
    parent_bytes.extend_from_slice(&plain_entity.index().to_ne_bytes());
    parent_bytes.extend_from_slice(&plain_entity.generation().to_ne_bytes());
    relation.add_component(
        child_entity,
        ComponentValue::new(parent_id, parent_bytes.clone()),
    );
    let committed = world.commit_one(&mut relation);
    assert!(committed.errors.is_empty(), "{:?}", committed.errors);
    assert_eq!(
        world.relation_target(child_entity, parent_id),
        Some(plain_entity)
    );

    // Declaring the relation read-only still exposes a raw column pointer; the
    // block guard must reject the mutation and restore the original bytes.
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.readonly-parent", Phase::Update).reads(parent_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(parent_id),
            vec![parent_id],
            21,
            mutate_readonly_column_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.frame_aborted);
    assert_eq!(report.system_errors.len(), 1);
    assert_eq!(report.system_errors[0].system, "managed.readonly-parent");
    assert_eq!(report.system_errors[0].block, Some(0));
    assert!(
        report.system_errors[0]
            .message
            .contains("must be modified through commands"),
        "unexpected message: {}",
        report.system_errors[0].message
    );
    assert_eq!(
        report.system_errors[0].status,
        Some(STATUS_INVALID_ARGUMENT)
    );
    assert_eq!(
        session.world().relation_target(child_entity, parent_id),
        Some(plain_entity)
    );
    assert!(
        session
            .world()
            .relations_of(parent_id, plain_entity)
            .contains(&child_entity)
    );
    assert_eq!(dispatcher.drain_errors().len(), 1);

    // In debug builds the block guard also catches a read-only ordinary column;
    // release builds intentionally guard only relation columns, so the raw write
    // through the read-only health column persists there.
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.readonly-health", Phase::Update).reads(health_id);
    dispatcher
        .register(
            session.world_mut(),
            spec,
            QueryFilter::new().with(health_id),
            vec![health_id],
            22,
            mutate_readonly_column_entry,
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    let health_value = i32::from_ne_bytes(
        session
            .world()
            .component_bytes(plain_entity, health_id)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    let child_health_value = i32::from_ne_bytes(
        session
            .world()
            .component_bytes(child_entity, health_id)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    let health_error = report
        .system_errors
        .iter()
        .find(|error| error.system == "managed.readonly-health");
    assert!(report.frame_aborted);
    if cfg!(debug_assertions) {
        let error = health_error.expect("read-only health mutation must be reported");
        assert!(error.message.contains("read-only column"));
        assert_eq!(error.block, Some(0));
        assert_eq!(health_value, 10);
        assert_eq!(child_health_value, 20);
    } else {
        assert!(health_error.is_none());
        // The visitor runs once per archetype block, so both rows keep the raw
        // byte the callback wrote.
        assert_eq!(health_value, 0xAB);
        assert_eq!(child_health_value, 0xAB);
    }
}

static M1_GROUP_BLOCK_CALLS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fail_on_second_gathered_block_entry(
    invocation: *const ManagedSystemInvocation,
) -> i32 {
    if invocation.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let invocation = unsafe { &*invocation };
    if let Err(code) = invocation.validate() {
        return code;
    }
    if invocation.column_count != 1 || invocation.columns.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let block = M1_GROUP_BLOCK_CALLS.fetch_add(1, Ordering::SeqCst);
    let column = unsafe { &*invocation.columns };
    for index in 0..invocation.entity_count as usize {
        let pointer = unsafe {
            column
                .data
                .add(index * column.stride as usize)
                .cast::<i32>()
        };
        unsafe {
            *pointer += 1;
        }
    }
    if block >= 1 { -7 } else { STATUS_OK }
}

#[test]
fn managed_failure_in_second_gathered_block_discards_staged_writes() {
    M1_GROUP_BLOCK_CALLS.store(0, Ordering::SeqCst);
    let values = vec![10i32; 821];
    let (mut world, health_id) = health_world(&values);
    let group = world.create_group("selected");
    let entities = world.query_entities(&QueryFilter::new().with(health_id));
    // Block 0 holds rows 0..=818, block 1 holds rows 819..=820. Selecting a
    // strict subset in each block forces the gathered (staged) visit path in
    // both blocks.
    let mut groups = CommandBuffer::new();
    for index in [0usize, 1, 818, 819] {
        groups.add_to_group(entities[index], group);
    }
    let committed = world.commit_one(&mut groups);
    assert!(committed.errors.is_empty(), "{:?}", committed.errors);
    let dispatcher = ManagedSystemDispatcher::new();
    let spec = SystemSpec::new("managed.gathered-block-failure", Phase::Update).writes(health_id);
    dispatcher
        .register(
            &mut world,
            spec,
            QueryFilter::new().with(health_id).in_group(group),
            vec![health_id],
            78,
            fail_on_second_gathered_block_entry,
        )
        .unwrap();
    let mut session = Session::new(world, Duration::from_millis(10)).unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert_eq!(M1_GROUP_BLOCK_CALLS.load(Ordering::SeqCst), 2);
    assert!(report.frame_aborted);
    assert_eq!(report.system_errors.len(), 1);
    assert_eq!(
        report.system_errors[0].system,
        "managed.gathered-block-failure"
    );
    assert_eq!(report.system_errors[0].status, Some(-7));
    assert_eq!(report.system_errors[0].block, Some(1));
    for (index, entity) in entities.iter().enumerate() {
        let value = i32::from_ne_bytes(
            session
                .world()
                .component_bytes(*entity, health_id)
                .unwrap()
                .try_into()
                .unwrap(),
        );
        let expected = if matches!(index, 0 | 1 | 818) { 11 } else { 10 };
        assert_eq!(value, expected, "entity {index}");
    }
    let modified: Vec<_> = report
        .changes
        .modified_components
        .iter()
        .map(|change| change.entity)
        .collect();
    assert_eq!(modified.len(), 3);
    assert!(modified.contains(&entities[0]));
    assert!(modified.contains(&entities[1]));
    assert!(modified.contains(&entities[818]));
    assert!(!modified.contains(&entities[819]));
}
