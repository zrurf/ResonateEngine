use resonate_ecs::{
    ChangeSet, CommandBuffer, ComponentValue, EcsError, GroupMembershipChange, ResourceDesc, World,
    group_is_placeholder, group_placeholder, group_placeholder_slot,
};
use resonate_schemas::TypeLayout;

#[test]
fn resource_storage_honors_schema_alignment_and_zero_size() {
    let mut world = World::new();
    let aligned_id = 0x1234_5678_90ab_cdef;
    world
        .register_resource(ResourceDesc {
            type_id: aligned_id,
            qualified_name: "test.AlignedResource".to_string(),
            version: 1,
            layout: TypeLayout {
                size: 24,
                align: 64,
            },
        })
        .unwrap();
    let bytes = world.resource_bytes(aligned_id).unwrap();
    assert_eq!(bytes.len(), 24);
    assert_eq!(bytes.as_ptr() as usize % 64, 0);
    assert!(bytes.iter().all(|byte| *byte == 0));

    let payload = [7u8; 24];
    world.set_resource_bytes(aligned_id, &payload).unwrap();
    assert_eq!(world.resource_bytes(aligned_id).unwrap(), payload);
    assert!(matches!(
        world.set_resource_bytes(aligned_id, &[0u8; 4]),
        Err(EcsError::InvalidComponentSize { .. })
    ));

    let zero_id = 0x1234_5678_90ab_cdf0;
    world
        .register_resource(ResourceDesc {
            type_id: zero_id,
            qualified_name: "test.ZeroSizedResource".to_string(),
            version: 1,
            layout: TypeLayout { size: 0, align: 64 },
        })
        .unwrap();
    let empty = world.resource_bytes(zero_id).unwrap();
    assert!(empty.is_empty());
    assert_eq!(empty.as_ptr() as usize % 64, 0);
    world.set_resource_bytes(zero_id, &[]).unwrap();

    assert!(matches!(
        world.register_resource(ResourceDesc {
            type_id: 0x99,
            qualified_name: "test.BadAlignment".to_string(),
            version: 1,
            layout: TypeLayout { size: 4, align: 3 },
        }),
        Err(EcsError::InvalidLayout(_))
    ));
    assert_eq!(world.resource_bytes(aligned_id).unwrap(), payload);
}

#[test]
fn group_membership_and_destroy_changes_are_recorded() {
    let mut world = World::new();
    let mut spawn = CommandBuffer::new();
    spawn.spawn(Vec::new());
    spawn.spawn(Vec::new());
    let spawned = world.commit_one(&mut spawn);
    assert!(spawned.errors.is_empty());
    let first = spawned.spawned[0];
    let second = spawned.spawned[1];

    let active = world.create_group("active");
    let bonus = world.create_group("bonus");
    let mut commands = CommandBuffer::new();
    commands.add_to_group(first, active);
    commands.add_to_group(first, active);
    commands.add_to_group(second, active);
    commands.add_to_group(first, bonus);
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(
        result.changes.added_group_members,
        vec![
            GroupMembershipChange {
                group: active,
                entity: first,
            },
            GroupMembershipChange {
                group: active,
                entity: second,
            },
            GroupMembershipChange {
                group: bonus,
                entity: first,
            },
        ]
    );
    assert_eq!(world.entity_groups(first), Some(vec![active, bonus]));
    assert_eq!(world.entity_groups(second), Some(vec![active]));

    let mut commands = CommandBuffer::new();
    commands.add_to_group(first, active);
    commands.remove_from_group(second, bonus);
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty());
    assert_eq!(result.changes, ChangeSet::default());

    let mut commands = CommandBuffer::new();
    commands.remove_from_group(first, active);
    let result = world.commit_one(&mut commands);
    assert_eq!(
        result.changes.removed_group_members,
        vec![GroupMembershipChange {
            group: active,
            entity: first,
        }]
    );
    assert_eq!(world.entity_groups(first), Some(vec![bonus]));

    let mut commands = CommandBuffer::new();
    commands.destroy_group(bonus);
    commands.destroy_group(999);
    let result = world.commit_one(&mut commands);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.changes.destroyed_groups, vec![bonus]);
    assert_eq!(
        result.changes.removed_group_members,
        vec![GroupMembershipChange {
            group: bonus,
            entity: first,
        }]
    );
    assert!(world.group_by_name("bonus").is_none());
    assert_eq!(world.entity_groups(first), Some(Vec::new()));

    let mut commands = CommandBuffer::new();
    commands.add_to_group(first, bonus);
    let result = world.commit_one(&mut commands);
    assert_eq!(result.errors.len(), 1);

    let mut commands = CommandBuffer::new();
    commands.despawn(second);
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty());
    assert_eq!(
        result.changes.removed_group_members,
        vec![GroupMembershipChange {
            group: active,
            entity: second,
        }]
    );
    assert_eq!(world.entity_groups(second), None);

    let extra = world.create_group("extra");
    let mut commands = CommandBuffer::new();
    commands.add_to_group(first, extra);
    let result = world.commit_one(&mut commands);
    assert!(result.errors.is_empty());
    world.destroy_group(extra).unwrap();
    assert!(world.group_by_name("extra").is_none());
    assert_eq!(world.entity_groups(first), Some(Vec::new()));
    assert_eq!(
        world.destroy_group(extra),
        Err(EcsError::UnknownGroup(extra))
    );
}

#[test]
fn deferred_group_creation_resolves_placeholders_and_records_changes() {
    let mut world = World::new();
    let mut buffer = CommandBuffer::new();
    let entity_placeholder = buffer.spawn_placeholder(Vec::<ComponentValue>::new());
    let alpha = buffer.create_group("alpha");
    let beta = buffer.create_group("beta");
    assert!(group_is_placeholder(alpha));
    assert!(group_is_placeholder(beta));
    assert_eq!(group_placeholder_slot(alpha), 1);
    assert_eq!(group_placeholder_slot(beta), 2);
    buffer.add_to_group(entity_placeholder, alpha);
    buffer.add_to_group(entity_placeholder, beta);
    buffer.remove_from_group(entity_placeholder, beta);
    buffer.add_to_group(entity_placeholder, beta);
    buffer.destroy_group(beta);

    let result = world.commit_one(&mut buffer);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.spawned.len(), 1);
    let entity = result.spawned[0];
    let alpha_id = result.resolve_group(alpha).unwrap();
    let beta_id = result.resolve_group(beta).unwrap();
    assert!(!group_is_placeholder(alpha_id));
    assert!(!group_is_placeholder(beta_id));
    assert_eq!(result.resolve_group_in_buffer(1, alpha), None);
    assert_eq!(world.group_by_name("alpha"), Some(alpha_id));
    assert_eq!(world.group_name(alpha_id), Some("alpha"));
    assert_eq!(world.group_by_name("beta"), None);
    assert_eq!(world.group_name(beta_id), None);
    assert_eq!(world.entity_groups(entity), Some(vec![alpha_id]));
    assert_eq!(result.changes.created_groups, vec![alpha_id, beta_id]);
    assert_eq!(result.changes.destroyed_groups, vec![beta_id]);
    assert_eq!(
        result.changes.added_group_members,
        vec![
            GroupMembershipChange {
                group: alpha_id,
                entity,
            },
            GroupMembershipChange {
                group: beta_id,
                entity,
            },
        ]
    );
    assert_eq!(
        result.changes.removed_group_members,
        vec![GroupMembershipChange {
            group: beta_id,
            entity,
        }]
    );

    let mut unresolved = CommandBuffer::new();
    let missing = group_placeholder(7);
    unresolved.add_to_group(entity, missing);
    unresolved.destroy_group(missing);
    let failed = world.commit_one(&mut unresolved);
    assert_eq!(failed.errors.len(), 2);
    assert!(
        failed.errors[0]
            .message
            .contains("unresolved group placeholder")
    );
    assert!(
        failed.errors[1]
            .message
            .contains("unresolved group placeholder")
    );
    assert_eq!(failed.resolve_group(missing), None);
    assert_eq!(failed.resolve_group(alpha_id), Some(alpha_id));

    let mut second_world = World::new();
    let mut first_buffer = CommandBuffer::new();
    let mut second_buffer = CommandBuffer::new();
    let first_group = first_buffer.create_group("first");
    let first_entity = first_buffer.spawn_placeholder(Vec::<ComponentValue>::new());
    first_buffer.add_to_group(first_entity, first_group);
    let second_group = second_buffer.create_group("second");
    let second_entity = second_buffer.spawn_placeholder(Vec::<ComponentValue>::new());
    second_buffer.add_to_group(second_entity, second_group);
    let combined = second_world.commit(&mut [first_buffer, second_buffer]);
    assert!(combined.errors.is_empty(), "{:?}", combined.errors);
    let first_id = combined.resolve_group(first_group).unwrap();
    let second_id = combined.resolve_group_in_buffer(1, second_group).unwrap();
    assert_ne!(first_id, second_id);
    assert_eq!(combined.resolve_group(first_group), Some(first_id));
    assert_eq!(
        second_world.entity_groups(combined.spawned[0]),
        Some(vec![first_id])
    );
    assert_eq!(
        second_world.entity_groups(combined.spawned[1]),
        Some(vec![second_id])
    );
    assert_eq!(combined.changes.created_groups.len(), 2);
}
