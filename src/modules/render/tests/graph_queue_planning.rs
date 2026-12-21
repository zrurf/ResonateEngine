use resonate_render::graph::{
    DependencyReason, GraphCompileOptions, GraphError, PassDesc, PassKind, QueueKind,
    QueuePreference, QueueSynchronization, RenderGraph, ResourceDesc, ResourceKind,
    ResourceLifetime,
};

fn resource(graph: &mut RenderGraph, name: &str) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(ResourceDesc::new(
            name,
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .unwrap()
}

#[test]
fn queue_assignments_resolve_capabilities_and_fall_back_to_graphics() {
    let mut graph = RenderGraph::new();
    let graphics = graph
        .add_pass(PassDesc::new("graphics", PassKind::Graphics).side_effect())
        .unwrap();
    let compute = graph
        .add_pass(
            PassDesc::new("compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::Compute)
                .side_effect(),
        )
        .unwrap();
    let async_compute = graph
        .add_pass(
            PassDesc::new("async", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .side_effect(),
        )
        .unwrap();
    let transfer = graph
        .add_pass(
            PassDesc::new("transfer", PassKind::Transfer)
                .with_queue_preference(QueuePreference::Transfer)
                .side_effect(),
        )
        .unwrap();

    let default_plan = graph.compile().unwrap();
    assert_eq!(default_plan.pass_queue(graphics), Some(QueueKind::Graphics));
    assert_eq!(default_plan.pass_queue(compute), Some(QueueKind::Compute));
    assert_eq!(
        default_plan.pass_queue(async_compute),
        Some(QueueKind::Graphics)
    );
    assert_eq!(default_plan.pass_queue(transfer), Some(QueueKind::Transfer));
    let async_assignment = default_plan.pass_queue_assignment(async_compute).unwrap();
    assert_eq!(async_assignment.requested, QueuePreference::AsyncCompute);
    assert!(async_assignment.fallback_applied);
    assert!(
        !default_plan
            .pass_queue_assignment(compute)
            .unwrap()
            .fallback_applied
    );
    assert!(default_plan.queue_synchronizations().is_empty());

    let async_plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(
        async_plan.pass_queue(async_compute),
        Some(QueueKind::Compute)
    );
    assert!(
        !async_plan
            .pass_queue_assignment(async_compute)
            .unwrap()
            .fallback_applied
    );

    let fallback_plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: false,
            supports_transfer_queue: false,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    for pass in [graphics, compute, async_compute, transfer] {
        assert_eq!(fallback_plan.pass_queue(pass), Some(QueueKind::Graphics));
    }
    assert!(
        fallback_plan
            .queue_assignments()
            .iter()
            .all(|assignment| assignment.fallback_applied
                == (assignment.requested != QueuePreference::Graphics))
    );
    assert!(fallback_plan.queue_synchronizations().is_empty());
}

#[test]
fn cross_queue_dependencies_emit_synchronizations_and_queue_dump() {
    let mut graph = RenderGraph::new();
    let a = resource(&mut graph, "a");
    let b = resource(&mut graph, "b");
    let out = resource(&mut graph, "out");
    let graphics_write = graph
        .add_pass(PassDesc::new("graphics-write", PassKind::Graphics).write(a))
        .unwrap();
    let async_read_write = graph
        .add_pass(
            PassDesc::new("async-compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .read(a)
                .write(b),
        )
        .unwrap();
    let graphics_read = graph
        .add_pass(
            PassDesc::new("graphics-read", PassKind::Graphics)
                .read(b)
                .write(out)
                .side_effect(),
        )
        .unwrap();

    let plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(
        plan.passes(),
        &[graphics_write, async_read_write, graphics_read]
    );
    assert_eq!(plan.pass_queue(graphics_write), Some(QueueKind::Graphics));
    assert_eq!(plan.pass_queue(async_read_write), Some(QueueKind::Compute));
    assert_eq!(plan.pass_queue(graphics_read), Some(QueueKind::Graphics));
    assert_eq!(
        plan.queue_synchronizations(),
        &[
            QueueSynchronization {
                from_pass: graphics_write,
                from_queue: QueueKind::Graphics,
                to_pass: async_read_write,
                to_queue: QueueKind::Compute,
                reason: DependencyReason::ReadAfterWrite { resource: a },
            },
            QueueSynchronization {
                from_pass: async_read_write,
                from_queue: QueueKind::Compute,
                to_pass: graphics_read,
                to_queue: QueueKind::Graphics,
                reason: DependencyReason::ReadAfterWrite { resource: b },
            },
        ]
    );
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains("queue_assignments: 3\n"));
    assert!(dump.contains("async-compute#1 queue=Compute requested=AsyncCompute fallback=false\n"));
    assert!(dump.contains("queue_synchronizations: 2\n"));
    assert!(dump.contains(
        "graphics-write#0 (Graphics) -> async-compute#1 (Compute) reason=ReadAfterWrite { resource: ResourceId(0) }\n"
    ));

    let fallback = graph.compile().unwrap();
    assert_eq!(
        fallback.pass_queue(async_read_write),
        Some(QueueKind::Graphics)
    );
    assert!(fallback.queue_synchronizations().is_empty());
}

#[test]
fn transient_aliasing_never_crosses_queue_domains() {
    let mut graph = RenderGraph::new();
    let graphics_before = resource(&mut graph, "graphics-before");
    let transfer_only = resource(&mut graph, "transfer-only");
    let graphics_after = resource(&mut graph, "graphics-after");
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write(graphics_before)
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Transfer)
                .with_queue_preference(QueuePreference::Transfer)
                .write(transfer_only)
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write(graphics_after)
                .side_effect(),
        )
        .unwrap();
    let plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(plan.passes(), &[p0, p1, p2]);
    let graphics_before_slot = plan.alias_slot_of(graphics_before).unwrap();
    let transfer_slot = plan.alias_slot_of(transfer_only).unwrap();
    let graphics_after_slot = plan.alias_slot_of(graphics_after).unwrap();
    assert_eq!(graphics_before_slot, graphics_after_slot);
    assert_ne!(graphics_before_slot, transfer_slot);
    assert_eq!(plan.alias_slots().len(), 2);
    let barrier = plan.alias_barriers_before(p2).next().unwrap();
    assert_eq!(barrier.previous, graphics_before);
    assert_eq!(barrier.next, graphics_after);
}

#[test]
fn pass_kind_and_queue_preference_mismatches_are_rejected() {
    let mut graph = RenderGraph::new();
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-graphics", PassKind::Graphics)
                .with_queue_preference(QueuePreference::Compute)
        ),
        Err(GraphError::InvalidPass(_))
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::Transfer)
        ),
        Err(GraphError::InvalidPass(_))
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-transfer", PassKind::Transfer)
                .with_queue_preference(QueuePreference::AsyncCompute)
        ),
        Err(GraphError::InvalidPass(_))
    ));
    assert!(
        graph
            .add_pass(
                PassDesc::new("ok-transfer", PassKind::Transfer)
                    .with_queue_preference(QueuePreference::Transfer)
            )
            .is_ok()
    );
    assert!(
        graph
            .add_pass(
                PassDesc::new("ok-compute-graphics", PassKind::Compute)
                    .with_queue_preference(QueuePreference::Graphics)
            )
            .is_ok()
    );
}
