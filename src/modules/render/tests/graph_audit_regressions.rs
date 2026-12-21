use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, BarrierReason, DependencyReason, GraphError, PassDesc,
    PassKind, RenderGraph, ResourceAccess, ResourceDesc, ResourceFlags, ResourceId, ResourceKind,
    ResourceLifetime, SizeExpr,
};
use resonate_rhi::TextureFormat;

fn buffer(
    graph: &mut RenderGraph,
    name: &str,
    kind: ResourceKind,
    lifetime: ResourceLifetime,
) -> ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, kind, lifetime).with_size(SizeExpr::FixedBytes(256)),
        )
        .unwrap()
}

fn texture(
    graph: &mut RenderGraph,
    name: &str,
    lifetime: ResourceLifetime,
    flags: ResourceFlags,
) -> ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, lifetime)
                .with_size(SizeExpr::FixedExtent {
                    width: 64,
                    height: 64,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm])
                .with_flags(flags),
        )
        .unwrap()
}

#[test]
fn storage_read_write_and_self_rmw_drive_dependencies_and_barriers() {
    let mut graph = RenderGraph::new();
    let data = buffer(
        &mut graph,
        "data",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Transient,
    );
    let producer = graph
        .add_pass(
            PassDesc::new("producer", PassKind::Compute)
                .write_with(data, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    let rmw = graph
        .add_pass(
            PassDesc::new("rmw", PassKind::Compute)
                .read_with(data, ResourceAccess::StorageReadWrite)
                .side_effect(),
        )
        .unwrap();
    let consumer = graph
        .add_pass(
            PassDesc::new("consumer", PassKind::Compute)
                .read_with(data, ResourceAccess::StorageRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[producer, rmw, consumer]);
    assert!(plan.dependencies().iter().any(|edge| {
        edge.from == producer
            && edge.to == rmw
            && edge.reason == DependencyReason::ReadAfterWrite { resource: data }
    }));
    assert!(plan.dependencies().iter().any(|edge| {
        edge.from == rmw
            && edge.to == consumer
            && edge.reason == DependencyReason::ReadAfterWrite { resource: data }
    }));
    let rmw_access = plan
        .accesses_for(rmw)
        .find(|access| access.resource == data)
        .unwrap();
    assert!(rmw_access.is_write);
    assert_eq!(rmw_access.access, ResourceAccess::StorageReadWrite);
    let barrier = plan
        .barriers_before(rmw)
        .find(|barrier| barrier.resource == data)
        .unwrap();
    assert_eq!(
        barrier.after,
        resonate_render::graph::ResourceState::StorageReadWrite
    );
    assert_eq!(barrier.reason, BarrierReason::WriteAfterWrite);

    let mut transient_rmw = RenderGraph::new();
    let transient = buffer(
        &mut transient_rmw,
        "transient",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Transient,
    );
    let first = transient_rmw
        .add_pass(
            PassDesc::new("first-rmw", PassKind::Compute)
                .read_with(transient, ResourceAccess::StorageReadWrite)
                .side_effect(),
        )
        .unwrap();
    assert_eq!(
        transient_rmw.compile(),
        Err(GraphError::MissingProducer {
            pass: first,
            resource: transient
        })
    );

    let mut persistent_rmw = RenderGraph::new();
    let persistent = buffer(
        &mut persistent_rmw,
        "persistent",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Persistent,
    );
    let first = persistent_rmw
        .add_pass(
            PassDesc::new("persistent-rmw", PassKind::Compute)
                .read_with(persistent, ResourceAccess::StorageReadWrite)
                .side_effect(),
        )
        .unwrap();
    let plan = persistent_rmw.compile().unwrap();
    assert_eq!(plan.passes(), &[first]);
}

#[test]
fn persistent_history_reads_and_writes_survive_culling() {
    let mut graph = RenderGraph::new();
    let persistent = buffer(
        &mut graph,
        "persistent",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Persistent,
    );
    let history = buffer(
        &mut graph,
        "history",
        ResourceKind::StorageBuffer,
        ResourceLifetime::History,
    );
    let read_persistent = graph
        .add_pass(
            PassDesc::new("read-persistent", PassKind::Compute)
                .read_with(persistent, ResourceAccess::StorageRead)
                .side_effect(),
        )
        .unwrap();
    let read_history = graph
        .add_pass(
            PassDesc::new("read-history", PassKind::Compute)
                .read_with(history, ResourceAccess::StorageRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert!(plan.passes().contains(&read_persistent));
    assert!(plan.passes().contains(&read_history));

    let mut graph = RenderGraph::new();
    let persistent = buffer(
        &mut graph,
        "persistent",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Persistent,
    );
    let output = texture(
        &mut graph,
        "output",
        ResourceLifetime::Transient,
        ResourceFlags::ALIASABLE,
    );
    graph.mark_output(output).unwrap();
    let persistent_update = graph
        .add_pass(
            PassDesc::new("persistent-update", PassKind::Compute)
                .write_with(persistent, ResourceAccess::StorageWrite),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("unrelated", PassKind::Graphics)
                .write_with(
                    output,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert!(plan.passes().contains(&persistent_update));
}

#[test]
fn culled_dead_passes_do_not_report_missing_producers() {
    let mut graph = RenderGraph::new();
    let dead_resource = buffer(
        &mut graph,
        "dead-resource",
        ResourceKind::StorageBuffer,
        ResourceLifetime::Transient,
    );
    let dead = graph
        .add_pass(PassDesc::new("dead", PassKind::Compute).read(dead_resource))
        .unwrap();
    let live = graph
        .add_pass(PassDesc::new("live", PassKind::Graphics).side_effect())
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[live]);
    assert!(!plan.passes().contains(&dead));
    assert!(!plan.resources().contains(&dead_resource));
}

#[test]
fn pass_kind_and_memoryless_access_restrictions_are_enforced() {
    let mut graph = RenderGraph::new();
    let color = texture(
        &mut graph,
        "color",
        ResourceLifetime::Transient,
        ResourceFlags::ALIASABLE,
    );
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("transfer-color", PassKind::Transfer).write_with(
                color,
                ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Clear,
                    store: AttachmentStoreOp::DontCare,
                },
            )
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("graphics-copy", PassKind::Graphics)
                .write_with(color, ResourceAccess::CopyTarget)
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("compute-attachment", PassKind::Compute).write_with(
                color,
                ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Clear,
                    store: AttachmentStoreOp::DontCare,
                },
            )
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    graph
        .add_pass(
            PassDesc::new("compute-sample", PassKind::Compute)
                .read_with(color, ResourceAccess::SampledRead),
        )
        .unwrap();

    let memoryless = texture(
        &mut graph,
        "memoryless",
        ResourceLifetime::Transient,
        ResourceFlags::MEMORYLESS,
    );
    for access in [
        ResourceAccess::ColorAttachmentWrite {
            load: AttachmentLoadOp::Load,
            store: AttachmentStoreOp::DontCare,
        },
        ResourceAccess::ColorAttachmentWrite {
            load: AttachmentLoadOp::Clear,
            store: AttachmentStoreOp::Store,
        },
    ] {
        assert!(matches!(
            graph.add_pass(
                PassDesc::new("memoryless-bad-attachment", PassKind::Graphics)
                    .write_with(memoryless, access)
            ),
            Err(GraphError::InvalidAccess { .. })
        ));
    }
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("memoryless-read", PassKind::Graphics)
                .read_with(memoryless, ResourceAccess::SampledRead)
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    graph
        .add_pass(
            PassDesc::new("memoryless-ok", PassKind::Graphics)
                .write_with(
                    memoryless,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .side_effect(),
        )
        .unwrap();
}
