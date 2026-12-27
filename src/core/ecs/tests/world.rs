use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use resonate_ecs::{
    CommandBuffer, ComponentValue, EcsError, Entity, Phase, QueryFilter, SystemSpec, World,
};
use resonate_schemas::{
    BuiltinType, CompiledField, ComponentType, FieldConstraints, FieldLayout, FieldType,
    TypeLayout, stable_type_id,
};
use resonate_task::{TaskRuntime, TaskRuntimeConfig};

fn make_field(name: &str, ty: BuiltinType, offset: u32) -> CompiledField {
    let (size, align) = ty.size_align();
    CompiledField {
        name: name.to_string(),
        ty: FieldType::Builtin(ty.clone()),
        type_name: ty.canonical(),
        constraints: FieldConstraints::default(),
        layout: FieldLayout {
            name: name.to_string(),
            type_name: ty.canonical(),
            offset,
            size,
            align,
            presence_offset: None,
            value_offset: None,
        },
    }
}

fn make_component(name: &str, size: u32, align: u32, fields: Vec<CompiledField>) -> ComponentType {
    let qualified = format!("test.{name}");
    ComponentType {
        type_id: stable_type_id(&qualified),
        qualified_name: qualified,
        module: "test".to_string(),
        name: name.to_string(),
        version: 1,
        derived: false,
        fields,
        layout: TypeLayout { size, align },
        layout_hash: format!("hash-{name}"),
        migrations: Vec::new(),
    }
}

fn position_component() -> ComponentType {
    make_component(
        "Position",
        8,
        4,
        vec![
            make_field("x", BuiltinType::I32, 0),
            make_field("y", BuiltinType::I32, 4),
        ],
    )
}

fn velocity_component() -> ComponentType {
    make_component(
        "Velocity",
        8,
        4,
        vec![
            make_field("dx", BuiltinType::I32, 0),
            make_field("dy", BuiltinType::I32, 4),
        ],
    )
}

fn health_component() -> ComponentType {
    make_component("Health", 4, 4, vec![make_field("hp", BuiltinType::I32, 0)])
}

fn tag_component() -> ComponentType {
    make_component("Tag", 0, 1, Vec::new())
}

fn parent_component() -> ComponentType {
    make_component(
        "Parent",
        8,
        4,
        vec![make_field("target", BuiltinType::Entity, 0)],
    )
}

fn ints(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn read_i32s(bytes: &[u8]) -> Vec<i32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| i32::from_ne_bytes(*chunk))
        .collect()
}

fn entity_bytes(entity: Entity) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8);
    bytes.extend_from_slice(&entity.index().to_ne_bytes());
    bytes.extend_from_slice(&entity.generation().to_ne_bytes());
    bytes
}

struct TestTypes {
    position: u64,
    velocity: u64,
    health: u64,
    tag: u64,
    parent: u64,
}

fn setup_world() -> (World, TestTypes) {
    let mut world = World::new();
    let position = position_component();
    let velocity = velocity_component();
    let health = health_component();
    let tag = tag_component();
    let parent = parent_component();
    let types = TestTypes {
        position: position.type_id,
        velocity: velocity.type_id,
        health: health.type_id,
        tag: tag.type_id,
        parent: parent.type_id,
    };
    world.register_component(position).unwrap();
    world.register_component(velocity).unwrap();
    world.register_component(health).unwrap();
    world.register_component(tag).unwrap();
    world.register_component(parent).unwrap();
    world.register_relation(types.parent, 0).unwrap();
    (world, types)
}

fn commit(world: &mut World, buffer: &mut CommandBuffer) -> resonate_ecs::CommitResult {
    let result = world.commit_one(buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    result
}

#[test]
fn command_buffer_placeholders_resolve_at_commit() {
    let (mut world, types) = setup_world();
    let group = world.create_group("spawned");
    let mut buffer = CommandBuffer::new();
    let first = buffer.spawn_placeholder([ComponentValue::new(types.health, ints(&[10]))]);
    let second = buffer.spawn_placeholder([ComponentValue::new(types.health, ints(&[20]))]);
    assert!(first.is_placeholder());
    assert!(second.is_placeholder());
    assert_ne!(first, second);
    buffer.add_component(first, ComponentValue::new(types.position, ints(&[7, 8])));
    buffer.set_component(second, ComponentValue::new(types.health, ints(&[25])));
    buffer.add_to_group(second, group);

    let result = commit(&mut world, &mut buffer);
    assert_eq!(result.spawned.len(), 2);
    let first_entity = result.spawned[0];
    let second_entity = result.spawned[1];
    assert!(!first_entity.is_placeholder());
    assert!(!second_entity.is_placeholder());
    assert_eq!(
        read_i32s(world.component_bytes(first_entity, types.health).unwrap()),
        vec![10]
    );
    assert_eq!(
        read_i32s(world.component_bytes(first_entity, types.position).unwrap()),
        vec![7, 8]
    );
    assert_eq!(
        read_i32s(world.component_bytes(second_entity, types.health).unwrap()),
        vec![25]
    );
    assert_eq!(world.entity_groups(second_entity), Some(vec![group]));

    let mut unresolved = CommandBuffer::new();
    unresolved.set_component(
        Entity::placeholder(99),
        ComponentValue::new(types.health, ints(&[1])),
    );
    let failed = world.commit_one(&mut unresolved);
    assert_eq!(failed.errors.len(), 1);
    assert!(failed.errors[0].message.contains("unresolved placeholder"));
}

#[test]
fn spawn_query_and_changeset() {
    let (mut world, types) = setup_world();
    let group = world.create_group("active");
    let mut buffer = CommandBuffer::new();
    buffer.spawn([
        ComponentValue::new(types.position, ints(&[1, 2])),
        ComponentValue::new(types.velocity, ints(&[3, 4])),
    ]);
    buffer.spawn([ComponentValue::new(types.position, ints(&[5, 6]))]);
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    let result = commit(&mut world, &mut buffer);
    assert_eq!(result.spawned.len(), 3);
    assert_eq!(world.entity_count(), 3);
    assert_eq!(result.changes.added_entities.len(), 3);
    assert_eq!(result.changes.added_components.len(), 4);

    let first = result.spawned[0];
    let second = result.spawned[1];
    assert!(world.is_alive(first));
    assert_eq!(
        world.component_types(first).unwrap(),
        vec![
            types.position.min(types.velocity),
            types.position.max(types.velocity)
        ]
    );
    assert_eq!(
        read_i32s(world.component_bytes(first, types.position).unwrap()),
        vec![1, 2]
    );
    assert_eq!(
        read_i32s(world.component_bytes(first, types.velocity).unwrap()),
        vec![3, 4]
    );

    let with_position = QueryFilter::new().with(types.position);
    assert_eq!(world.query_entities(&with_position), vec![first, second]);
    let without_velocity = QueryFilter::new()
        .with(types.position)
        .without(types.velocity);
    assert_eq!(world.query_entities(&without_velocity), vec![second]);
    let tagged = QueryFilter::new().with(types.tag);
    let tagged_entities = world.query_entities(&tagged);
    assert_eq!(tagged_entities, vec![result.spawned[2]]);

    let mut buffer = CommandBuffer::new();
    buffer.add_to_group(first, group);
    buffer.add_to_group(second, group);
    commit(&mut world, &mut buffer);
    let grouped = QueryFilter::new().in_group(group);
    assert_eq!(world.query_entities(&grouped), vec![first, second]);
    assert_eq!(world.entity_groups(first), Some(vec![group]));
}

#[test]
fn despawn_invalidates_handles_and_reuses_slots() {
    let (mut world, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.position, ints(&[1, 2]))]);
    let first = commit(&mut world, &mut buffer).spawned[0];

    let mut buffer = CommandBuffer::new();
    buffer.despawn(first);
    buffer.despawn(Entity::INVALID);
    let result = world.commit_one(&mut buffer);
    assert_eq!(result.errors.len(), 1);
    assert!(!world.is_alive(first));
    assert_eq!(world.entity_count(), 0);
    assert_eq!(world.component_bytes(first, types.position), None);
    assert_eq!(result.changes.removed_entities, vec![first]);
    assert_eq!(result.changes.removed_components.len(), 1);
    assert_eq!(
        read_i32s(&result.changes.removed_components[0].value),
        vec![1, 2]
    );

    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.position, ints(&[9, 9]))]);
    let second = commit(&mut world, &mut buffer).spawned[0];
    assert_eq!(second.index(), first.index());
    assert_ne!(second.generation(), first.generation());
    assert!(!world.is_alive(first));
    assert!(world.is_alive(second));
    assert_eq!(world.entity_count(), 1);
}

#[test]
fn component_add_remove_set_and_migration() {
    let (mut world, types) = setup_world();
    let group = world.create_group("group");
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.position, ints(&[10, 20]))]);
    let entity = commit(&mut world, &mut buffer).spawned[0];
    let mut buffer = CommandBuffer::new();
    buffer.add_to_group(entity, group);
    commit(&mut world, &mut buffer);

    let mut buffer = CommandBuffer::new();
    buffer.add_component(entity, ComponentValue::new(types.velocity, ints(&[1, 2])));
    buffer.add_component(entity, ComponentValue::new(types.velocity, ints(&[1, 2])));
    let result = world.commit_one(&mut buffer);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.changes.added_components.len(), 1);
    assert_eq!(
        read_i32s(world.component_bytes(entity, types.position).unwrap()),
        vec![10, 20]
    );
    assert_eq!(
        read_i32s(world.component_bytes(entity, types.velocity).unwrap()),
        vec![1, 2]
    );
    assert_eq!(world.entity_groups(entity), Some(vec![group]));

    let mut buffer = CommandBuffer::new();
    buffer.set_component(entity, ComponentValue::new(types.velocity, ints(&[7, 8])));
    let result = commit(&mut world, &mut buffer);
    assert_eq!(result.changes.modified_components.len(), 1);
    assert_eq!(
        result.changes.modified_components[0].type_id,
        types.velocity
    );
    assert_eq!(
        read_i32s(world.component_bytes(entity, types.velocity).unwrap()),
        vec![7, 8]
    );

    let mut buffer = CommandBuffer::new();
    buffer.remove_component(entity, types.position);
    let result = commit(&mut world, &mut buffer);
    assert_eq!(result.changes.removed_components.len(), 1);
    assert_eq!(result.changes.removed_components[0].type_id, types.position);
    assert_eq!(
        read_i32s(&result.changes.removed_components[0].value),
        vec![10, 20]
    );
    assert_eq!(world.component_types(entity), Some(vec![types.velocity]));
    assert_eq!(world.entity_groups(entity), Some(vec![group]));
    let grouped = QueryFilter::new().with(types.velocity).in_group(group);
    assert_eq!(world.query_entities(&grouped), vec![entity]);
}

#[test]
fn relations_maintain_reverse_index() {
    let (mut world, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    let spawned = commit(&mut world, &mut buffer).spawned;
    let target = spawned[0];
    let child = spawned[1];

    let mut buffer = CommandBuffer::new();
    buffer.add_component(
        child,
        ComponentValue::new(types.parent, entity_bytes(target)),
    );
    commit(&mut world, &mut buffer);
    assert_eq!(world.relation_target(child, types.parent), Some(target));
    assert_eq!(world.relations_of(types.parent, target), vec![child]);

    let mut buffer = CommandBuffer::new();
    buffer.set_component(
        child,
        ComponentValue::new(types.parent, entity_bytes(child)),
    );
    commit(&mut world, &mut buffer);
    assert!(world.relations_of(types.parent, target).is_empty());
    assert_eq!(world.relations_of(types.parent, child), vec![child]);

    // Invalid target rejected.
    let dead = Entity::from_parts(999, 7);
    let mut buffer = CommandBuffer::new();
    buffer.set_component(child, ComponentValue::new(types.parent, entity_bytes(dead)));
    let result = world.commit_one(&mut buffer);
    assert_eq!(result.errors.len(), 1);

    // Despawning source removes reverse entry.
    let mut buffer = CommandBuffer::new();
    buffer.despawn(child);
    commit(&mut world, &mut buffer);
    assert!(world.relations_of(types.parent, child).is_empty());
    assert!(world.relation_target(child, types.parent).is_none());
}

#[test]
fn despawn_target_detaches_relations_and_repares_reverse_index() {
    let (mut world, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    for _ in 0..4 {
        buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    }
    let spawned = commit(&mut world, &mut buffer).spawned;
    let (parent_a, parent_b, child_a, child_b) = (spawned[0], spawned[1], spawned[2], spawned[3]);
    let mut buffer = CommandBuffer::new();
    buffer.add_component(
        child_a,
        ComponentValue::new(types.parent, entity_bytes(parent_a)),
    );
    buffer.add_component(
        child_b,
        ComponentValue::new(types.parent, entity_bytes(parent_a)),
    );
    commit(&mut world, &mut buffer);
    assert_eq!(
        world.relations_of(types.parent, parent_a),
        vec![child_a, child_b]
    );

    // Reparenting moves the reverse entry from the old target to the new one.
    let mut buffer = CommandBuffer::new();
    buffer.set_component(
        child_a,
        ComponentValue::new(types.parent, entity_bytes(parent_b)),
    );
    commit(&mut world, &mut buffer);
    assert_eq!(world.relation_target(child_a, types.parent), Some(parent_b));
    assert_eq!(world.relations_of(types.parent, parent_a), vec![child_b]);
    assert_eq!(world.relations_of(types.parent, parent_b), vec![child_a]);

    // Despawning a target detaches live children instead of leaving stale handles.
    let mut buffer = CommandBuffer::new();
    buffer.despawn(parent_a);
    commit(&mut world, &mut buffer);
    assert!(!world.is_alive(parent_a));
    assert_eq!(world.relation_target(child_b, types.parent), None);
    assert!(world.component_bytes(child_b, types.parent).is_none());
    assert!(world.relations_of(types.parent, parent_a).is_empty());

    // Reusing the freed slot must not make the old target reachable again.
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    let reused = commit(&mut world, &mut buffer).spawned[0];
    assert_eq!(reused.index(), parent_a.index());
    assert_ne!(reused, parent_a);
    assert_eq!(world.relation_target(child_b, types.parent), None);
    assert!(world.relations_of(types.parent, reused).is_empty());
}

#[test]
fn relation_direct_writes_are_rejected_through_all_system_paths() {
    let (mut world, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    buffer.spawn([ComponentValue::new(types.tag, Vec::new())]);
    let spawned = commit(&mut world, &mut buffer).spawned;
    let (target, replacement, child) = (spawned[0], spawned[1], spawned[2]);
    let mut buffer = CommandBuffer::new();
    buffer.add_component(
        child,
        ComponentValue::new(types.parent, entity_bytes(target)),
    );
    commit(&mut world, &mut buffer);

    let errors = Arc::new(Mutex::new(Vec::<EcsError>::new()));
    let captured = Arc::clone(&errors);
    let parent = types.parent;
    world
        .add_system(
            SystemSpec::new("reject-relation-write", Phase::Update)
                .reads(parent)
                .writes(parent),
            move |ctx| {
                if let Err(error) = ctx.write_component(child, parent, &entity_bytes(replacement)) {
                    captured.lock().unwrap().push(error);
                }
                match ctx.query(QueryFilter::new().with(parent)) {
                    Ok(iter) => {
                        for mut row in iter {
                            if let Err(error) = row.write(parent, &entity_bytes(replacement)) {
                                captured.lock().unwrap().push(error);
                            }
                        }
                    }
                    Err(error) => captured.lock().unwrap().push(error),
                }
                let visit =
                    ctx.visit_query_blocks(QueryFilter::new().with(parent), &[parent], |_| {
                        panic!("writable relation columns must be rejected before visiting blocks")
                    });
                if let Err(error) = visit {
                    captured.lock().unwrap().push(error);
                }
            },
        )
        .unwrap();
    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    let captured = errors.lock().unwrap();
    assert_eq!(captured.len(), 3, "{captured:?}");
    assert!(
        captured
            .iter()
            .all(|error| *error == EcsError::RelationRequiresCommand(parent))
    );
    assert_eq!(world.relation_target(child, parent), Some(target));
    assert_eq!(world.relations_of(parent, target), vec![child]);
    assert!(world.relations_of(parent, replacement).is_empty());
}

#[test]
fn resources_are_tracked_by_commit() {
    let (mut world, _) = setup_world();
    let resource_id = stable_type_id("test.Counter");
    world
        .register_resource(resonate_ecs::ResourceDesc {
            type_id: resource_id,
            qualified_name: "test.Counter".to_string(),
            version: 1,
            layout: TypeLayout { size: 4, align: 4 },
        })
        .unwrap();
    world
        .set_resource_bytes(resource_id, &42i32.to_ne_bytes())
        .unwrap();
    assert_eq!(
        i32::from_ne_bytes(
            world
                .resource_bytes(resource_id)
                .unwrap()
                .try_into()
                .unwrap()
        ),
        42
    );
    let mut buffer = CommandBuffer::new();
    let result = commit(&mut world, &mut buffer);
    assert_eq!(result.changes.modified_resources, vec![resource_id]);
    let result = commit(&mut world, &mut buffer);
    assert!(result.changes.modified_resources.is_empty());
}

#[test]
fn parallel_systems_match_sequential_results() {
    let (mut world_seq, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    for index in 0..200 {
        buffer.spawn([
            ComponentValue::new(types.position, ints(&[index, 0])),
            ComponentValue::new(types.velocity, ints(&[1, 2])),
        ]);
    }
    commit(&mut world_seq, &mut buffer);
    let mut world_par = world_seq;
    let _ = &mut world_par;

    let setup = |world: &mut World| {
        let pos = types.position;
        let vel = types.velocity;
        world
            .add_system(
                SystemSpec::new("integrate", Phase::Update)
                    .reads(pos)
                    .writes(pos),
                move |ctx| {
                    let entities = ctx
                        .query(QueryFilter::new().with(pos).with(vel))
                        .unwrap()
                        .map(|row| row.entity())
                        .collect::<Vec<_>>();
                    for entity in entities {
                        let bytes = ctx.read_component(entity, pos).unwrap().to_vec();
                        let x = i32::from_ne_bytes(bytes[0..4].try_into().unwrap());
                        let y = i32::from_ne_bytes(bytes[4..8].try_into().unwrap());
                        ctx.write_component(entity, pos, &ints(&[x + 1, y + 2]))
                            .unwrap();
                    }
                },
            )
            .unwrap();
        world
            .add_system(
                SystemSpec::new("integrate-again", Phase::Update)
                    .reads(pos)
                    .writes(pos)
                    .after("integrate"),
                move |ctx| {
                    let entities = ctx
                        .query(QueryFilter::new().with(pos))
                        .unwrap()
                        .map(|row| row.entity())
                        .collect::<Vec<_>>();
                    for entity in entities {
                        let bytes = ctx.read_component(entity, pos).unwrap().to_vec();
                        let x = i32::from_ne_bytes(bytes[0..4].try_into().unwrap());
                        let y = i32::from_ne_bytes(bytes[4..8].try_into().unwrap());
                        ctx.write_component(entity, pos, &ints(&[x * 2, y * 2]))
                            .unwrap();
                    }
                },
            )
            .unwrap();
    };

    // world_seq was moved into world_par; create a fresh identical world for sequential.
    let mut seq = World::new();
    seq.register_component(position_component()).unwrap();
    seq.register_component(velocity_component()).unwrap();
    seq.register_component(health_component()).unwrap();
    seq.register_component(tag_component()).unwrap();
    seq.register_component(parent_component()).unwrap();
    seq.register_relation(types.parent, 0).unwrap();
    let mut buffer = CommandBuffer::new();
    for index in 0..200 {
        buffer.spawn([
            ComponentValue::new(types.position, ints(&[index, 0])),
            ComponentValue::new(types.velocity, ints(&[1, 2])),
        ]);
    }
    commit(&mut seq, &mut buffer);
    setup(&mut seq);
    setup(&mut world_par);

    let seq_run = seq.run_phase(Phase::Update, None).unwrap();
    let mut seq_buffers = seq_run.buffers;
    let seq_commit = seq.commit(&mut seq_buffers);
    assert!(seq_commit.errors.is_empty());

    let runtime = TaskRuntime::new(TaskRuntimeConfig::for_available_parallelism(4));
    let par_run = world_par.run_phase(Phase::Update, Some(&runtime)).unwrap();
    let mut par_buffers = par_run.buffers;
    let par_commit = world_par.commit(&mut par_buffers);
    assert!(par_commit.errors.is_empty());

    assert_eq!(seq_commit.changes, par_commit.changes);
    let seq_entities = seq.query_entities(&QueryFilter::new().with(types.position));
    let par_entities = world_par.query_entities(&QueryFilter::new().with(types.position));
    assert_eq!(seq_entities, par_entities);
    for (a, b) in seq_entities.iter().zip(par_entities.iter()) {
        assert_eq!(
            seq.component_bytes(*a, types.position),
            world_par.component_bytes(*b, types.position)
        );
    }
}

#[test]
fn independent_systems_can_run_in_parallel() {
    let (mut world, types) = setup_world();
    let runtime = TaskRuntime::new(TaskRuntimeConfig::for_available_parallelism(4));
    let counter = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let spec_and_component = [("park-a", types.position), ("park-b", types.velocity)];
    for (name, component) in spec_and_component {
        let counter = Arc::clone(&counter);
        let failed = Arc::clone(&failed);
        world
            .add_system(
                SystemSpec::new(name, Phase::Update).writes(component),
                move |_ctx| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let start = Instant::now();
                    while counter.load(Ordering::SeqCst) < 2 {
                        if start.elapsed() > Duration::from_secs(2) {
                            failed.store(true, Ordering::SeqCst);
                            break;
                        }
                        std::thread::yield_now();
                    }
                },
            )
            .unwrap();
    }
    let run = world.run_phase(Phase::Update, Some(&runtime)).unwrap();
    assert!(run.errors.is_empty());
    assert!(!failed.load(Ordering::SeqCst));
}

#[test]
fn schedule_detects_cycles_and_runs_main_thread_systems_on_caller() {
    let (mut world, types) = setup_world();
    let runtime = TaskRuntime::new(TaskRuntimeConfig::for_available_parallelism(4));
    let caller = std::thread::current().id();
    let seen = Arc::new(Mutex::new(None));
    let seen_clone = Arc::clone(&seen);
    world
        .add_system(
            SystemSpec::new("main", Phase::Update).main_thread(true),
            move |_ctx| {
                *seen_clone.lock().unwrap() = Some(std::thread::current().id());
            },
        )
        .unwrap();
    let run = world.run_phase(Phase::Update, Some(&runtime)).unwrap();
    assert!(run.errors.is_empty());
    assert_eq!(*seen.lock().unwrap(), Some(caller));

    world
        .add_system(
            SystemSpec::new("cycle-a", Phase::FixedUpdate).after("cycle-b"),
            |_ctx| {},
        )
        .unwrap();
    world
        .add_system(
            SystemSpec::new("cycle-b", Phase::FixedUpdate).after("cycle-a"),
            |_ctx| {},
        )
        .unwrap();
    let error = world.run_phase(Phase::FixedUpdate, None).unwrap_err();
    assert!(matches!(error, EcsError::ScheduleCycle(_)));
    let _ = types;
}

#[test]
fn system_access_checks_and_commands() {
    let (mut world, types) = setup_world();
    let errors = Arc::new(Mutex::new(Vec::<EcsError>::new()));
    let errors_clone = Arc::clone(&errors);
    let pos = types.position;
    let vel = types.velocity;
    let health = types.health;
    world
        .add_system(
            SystemSpec::new("checked", Phase::Update)
                .reads(pos)
                .writes(vel),
            move |ctx| {
                let filter = QueryFilter::new().with(pos);
                if let Ok(iter) = ctx.query(filter) {
                    for mut row in iter {
                        if let Err(error) = row.read(health) {
                            errors_clone.lock().unwrap().push(error);
                        }
                        if let Err(error) = row.write(pos, &[0u8; 8]) {
                            errors_clone.lock().unwrap().push(error);
                        }
                    }
                }
                ctx.commands()
                    .spawn([ComponentValue::new(vel, vec![9u8, 0, 0, 0, 9, 0, 0, 0])]);
            },
        )
        .unwrap();
    let mut buffer = CommandBuffer::new();
    buffer.spawn([ComponentValue::new(pos, ints(&[1, 2]))]);
    let entity = commit(&mut world, &mut buffer).spawned[0];

    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty());
    let captured = errors.lock().unwrap();
    assert!(captured.contains(&EcsError::UndeclaredRead(health)));
    assert!(captured.contains(&EcsError::UndeclaredWrite(pos)));
    let mut buffers = run.buffers;
    let result = world.commit(&mut buffers);
    assert!(result.errors.is_empty());
    assert_eq!(world.entity_count(), 2);
    assert_eq!(
        read_i32s(world.component_bytes(entity, pos).unwrap()),
        vec![1, 2]
    );
}

#[test]
fn schedule_plan_cache_is_invalidated_when_systems_change() {
    let mut world = World::new();
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let first_order = Arc::clone(&order);
    world
        .add_system(
            SystemSpec::new("cache.a", Phase::Update).main_thread(true),
            move |_| first_order.lock().unwrap().push("a"),
        )
        .unwrap();
    let _ = world.run_phase(Phase::Update, None).unwrap();
    let _ = world.run_phase(Phase::Update, None).unwrap();
    let second_order = Arc::clone(&order);
    world
        .add_system(
            SystemSpec::new("cache.b", Phase::Update)
                .after("cache.a")
                .main_thread(true),
            move |_| second_order.lock().unwrap().push("b"),
        )
        .unwrap();
    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty(), "{:?}", run.errors);
    assert_eq!(*order.lock().unwrap(), vec!["a", "a", "a", "b"]);

    // A newly introduced cycle must still be reported instead of using the cache.
    world
        .add_system(
            SystemSpec::new("cache.c", Phase::Update)
                .after("cache.b")
                .before("cache.a")
                .main_thread(true),
            |_| {},
        )
        .unwrap();
    assert!(matches!(
        world.run_phase(Phase::Update, None),
        Err(EcsError::ScheduleCycle(_))
    ));
}

#[test]
fn event_dependencies_order_systems_and_detect_cycles() {
    let (mut world, _types) = setup_world();
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let event_x = 0x1001u64;
    let event_y = 0x1002u64;
    let mut add = |name: &'static str, spec: SystemSpec| {
        let order = Arc::clone(&order);
        world
            .add_system(spec, move |_ctx| {
                order.lock().unwrap().push(name);
            })
            .unwrap();
    };
    add(
        "consumer-x",
        SystemSpec::new("consumer-x", Phase::Update).consumes(event_x),
    );
    add(
        "producer-x",
        SystemSpec::new("producer-x", Phase::Update).emits(event_x),
    );
    add(
        "relay-y",
        SystemSpec::new("relay-y", Phase::Update)
            .consumes(event_x)
            .emits(event_y),
    );
    add(
        "consumer-y",
        SystemSpec::new("consumer-y", Phase::Update).consumes(event_y),
    );
    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty());
    let order = order.lock().unwrap();
    let position = |name: &str| order.iter().position(|entry| *entry == name).unwrap();
    assert!(position("producer-x") < position("consumer-x"));
    assert!(position("producer-x") < position("relay-y"));
    assert!(position("relay-y") < position("consumer-y"));

    let mut cyclic = World::new();
    cyclic
        .add_system(
            SystemSpec::new("cycle-emit-a", Phase::Update)
                .emits(event_x)
                .consumes(event_y),
            |_ctx| {},
        )
        .unwrap();
    cyclic
        .add_system(
            SystemSpec::new("cycle-emit-b", Phase::Update)
                .emits(event_y)
                .consumes(event_x),
            |_ctx| {},
        )
        .unwrap();
    let error = cyclic.run_phase(Phase::Update, None).unwrap_err();
    assert!(matches!(error, EcsError::ScheduleCycle(_)));
}

#[test]
fn group_filtered_block_dispatch_gathers_and_writes_back() {
    let (mut world, types) = setup_world();
    let mut buffer = CommandBuffer::new();
    for value in [10i32, 20, 30, 40] {
        buffer.spawn([ComponentValue::new(types.health, ints(&[value]))]);
    }
    let entities = commit(&mut world, &mut buffer).spawned;
    let active = world.create_group("active");
    let bonus = world.create_group("bonus");
    let mut groups = CommandBuffer::new();
    groups.add_to_group(entities[1], active);
    groups.add_to_group(entities[3], active);
    groups.add_to_group(entities[3], bonus);
    commit(&mut world, &mut groups);

    let observed = Arc::new(Mutex::new(Vec::<(u32, Vec<Entity>, Vec<i32>)>::new()));
    let observed_clone = Arc::clone(&observed);
    world
        .add_system(
            SystemSpec::new("group-block-probe", Phase::Update).writes(types.health),
            move |ctx| {
                for (tag, filter) in [
                    (1u32, QueryFilter::new().with(types.health).in_group(active)),
                    (
                        2u32,
                        QueryFilter::new()
                            .with(types.health)
                            .in_group(active)
                            .in_group(bonus),
                    ),
                ] {
                    ctx.visit_query_blocks(filter, &[types.health], |view| {
                        let entities = unsafe {
                            std::slice::from_raw_parts(view.entities, view.entity_count as usize)
                        }
                        .to_vec();
                        let column = &view.columns[0];
                        let mut values = Vec::with_capacity(view.entity_count as usize);
                        for row in 0..view.entity_count as usize {
                            // SAFETY: the view column remains valid during the callback.
                            let value = unsafe {
                                *(column.data.add(row * column.stride as usize) as *const i32)
                            };
                            values.push(value);
                            unsafe {
                                *(column.data.add(row * column.stride as usize) as *mut i32) =
                                    value + 1;
                            }
                        }
                        observed_clone.lock().unwrap().push((tag, entities, values));
                        Ok(())
                    })
                    .unwrap();
                }
            },
        )
        .unwrap();
    let run = world.run_phase(Phase::Update, None).unwrap();
    assert!(run.errors.is_empty());
    let observed = observed.lock().unwrap();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0].0, 1);
    assert_eq!(observed[0].1, vec![entities[1], entities[3]]);
    assert_eq!(observed[0].2, vec![20, 40]);
    assert_eq!(observed[1].0, 2);
    assert_eq!(observed[1].1, vec![entities[3]]);
    assert_eq!(observed[1].2, vec![41]);

    let mut buffers = run.buffers;
    let result = world.commit(&mut buffers);
    assert!(result.errors.is_empty());
    assert_eq!(
        read_i32s(world.component_bytes(entities[0], types.health).unwrap()),
        vec![10]
    );
    assert_eq!(
        read_i32s(world.component_bytes(entities[1], types.health).unwrap()),
        vec![21]
    );
    assert_eq!(
        read_i32s(world.component_bytes(entities[2], types.health).unwrap()),
        vec![30]
    );
    assert_eq!(
        read_i32s(world.component_bytes(entities[3], types.health).unwrap()),
        vec![42]
    );
    let mut modified: Vec<Entity> = result
        .changes
        .modified_components
        .iter()
        .map(|change| change.entity)
        .collect();
    modified.sort();
    assert_eq!(modified, vec![entities[1], entities[3]]);
}
