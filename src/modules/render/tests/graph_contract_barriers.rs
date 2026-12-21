use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, BarrierReason, GraphError, PassDesc, PassId, PassKind,
    RenderGraph, ResourceAccess, ResourceBarrier, ResourceDesc, ResourceFlags, ResourceId,
    ResourceKind, ResourceLifetime, ResourceState, SizeExpr,
};
use resonate_rhi::TextureFormat;

#[test]
fn resource_contract_validation_rejects_inconsistent_declarations() {
    let mut graph = RenderGraph::new();

    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "texture-bytes",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedBytes(128))
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "buffer-extent",
                ResourceKind::Buffer,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "zero-bytes",
                ResourceKind::Buffer,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedBytes(0))
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "bad-viewport",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 0,
            })
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "bad-samples",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_sample_counts([1, 3])
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "duplicate-samples",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_sample_counts([1, 4, 1])
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "buffer-format",
                ResourceKind::Buffer,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "history-alias",
                ResourceKind::Texture2D,
                ResourceLifetime::History,
            )
            .with_flags(ResourceFlags::ALIASABLE)
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "readback-alias",
                ResourceKind::Buffer,
                ResourceLifetime::Transient,
            )
            .with_flags(ResourceFlags::ALIASABLE | ResourceFlags::READBACK)
        ),
        Err(GraphError::InvalidContract { .. })
    ));
    assert!(matches!(
        graph.create_resource(
            ResourceDesc::new(
                "missing-base",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::RelativeExtent {
                base: ResourceId(99),
                numerator: 1,
                denominator: 2,
            })
        ),
        Err(GraphError::InvalidContract { .. })
    ));

    let base = graph
        .create_resource(
            ResourceDesc::new("base", ResourceKind::Texture2D, ResourceLifetime::External)
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 2,
                })
                .with_formats([TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm])
                .with_sample_counts([1, 4]),
        )
        .unwrap();
    let relative = graph
        .create_resource(
            ResourceDesc::new(
                "relative",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::RelativeExtent {
                base,
                numerator: 1,
                denominator: 2,
            }),
        )
        .unwrap();
    assert_eq!(
        graph.resource(relative).unwrap().size,
        SizeExpr::RelativeExtent {
            base,
            numerator: 1,
            denominator: 2
        }
    );
}

#[test]
fn pass_access_validation_checks_intent_and_resource_kind() {
    let mut graph = RenderGraph::new();
    let texture = graph
        .create_resource(ResourceDesc::new(
            "tex",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .unwrap();
    let buffer = graph
        .create_resource(ResourceDesc::new(
            "buf",
            ResourceKind::Buffer,
            ResourceLifetime::Transient,
        ))
        .unwrap();
    let depth_only = graph
        .create_resource(
            ResourceDesc::new(
                "depth-only",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();

    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-read", PassKind::Compute)
                .read_with(texture, ResourceAccess::StorageWrite)
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-write", PassKind::Compute)
                .write_with(texture, ResourceAccess::SampledRead)
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(PassDesc::new("bad-buffer", PassKind::Graphics).write_with(
            buffer,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Load,
                store: AttachmentStoreOp::Store,
            }
        )),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("bad-texture", PassKind::Compute)
                .read_with(texture, ResourceAccess::UniformRead)
        ),
        Err(GraphError::InvalidAccess { .. })
    ));
    assert!(matches!(
        graph.add_pass(PassDesc::new("depth-color", PassKind::Graphics).write(depth_only)),
        Err(GraphError::InvalidAccess { .. })
    ));

    let graphic_write = graph
        .add_pass(PassDesc::new("graphic-write", PassKind::Graphics).write(texture))
        .unwrap();
    assert_eq!(
        graph.pass(graphic_write).unwrap().write_access(texture),
        Some(ResourceAccess::ColorAttachmentWrite {
            load: AttachmentLoadOp::Load,
            store: AttachmentStoreOp::Store,
        })
    );
    let graphic_buffer_write = graph
        .add_pass(PassDesc::new("graphic-buffer", PassKind::Graphics).write(buffer))
        .unwrap();
    assert_eq!(
        graph
            .pass(graphic_buffer_write)
            .unwrap()
            .write_access(buffer),
        Some(ResourceAccess::StorageWrite)
    );
    let compute_read = graph
        .add_pass(PassDesc::new("compute-read", PassKind::Compute).read(buffer))
        .unwrap();
    assert_eq!(
        graph.pass(compute_read).unwrap().read_access(buffer),
        Some(ResourceAccess::UniformRead)
    );
    let transfer_read = graph
        .add_pass(PassDesc::new("transfer-read", PassKind::Transfer).read(texture))
        .unwrap();
    assert_eq!(
        graph.pass(transfer_read).unwrap().read_access(texture),
        Some(ResourceAccess::CopySource)
    );
    let depth_write = graph
        .add_pass(PassDesc::new("depth-write", PassKind::Graphics).write_with(
            depth_only,
            ResourceAccess::DepthStencilAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::DontCare,
            },
        ))
        .unwrap();
    assert_eq!(
        graph.pass(depth_write).unwrap().write_access(depth_only),
        Some(ResourceAccess::DepthStencilAttachmentWrite {
            load: AttachmentLoadOp::Clear,
            store: AttachmentStoreOp::DontCare,
        })
    );
}

#[test]
fn barrier_plan_tracks_initial_read_write_and_state_transitions() {
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(ResourceDesc::new(
            "color",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .unwrap();
    let copied = graph
        .create_resource(
            ResourceDesc::new("copied", ResourceKind::Buffer, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedBytes(256)),
        )
        .unwrap();
    let out = graph
        .create_resource(ResourceDesc::new(
            "out",
            ResourceKind::Texture2D,
            ResourceLifetime::External,
        ))
        .unwrap();

    let write_color = graph
        .add_pass(PassDesc::new("write_color", PassKind::Graphics).write_with(
            color,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::Store,
            },
        ))
        .unwrap();
    let shade = graph
        .add_pass(
            PassDesc::new("shade", PassKind::Graphics)
                .read_with(color, ResourceAccess::SampledRead)
                .write(out),
        )
        .unwrap();
    let copy = graph
        .add_pass(
            PassDesc::new("copy", PassKind::Transfer)
                .read_with(color, ResourceAccess::CopySource)
                .write_with(copied, ResourceAccess::CopyTarget)
                .side_effect(),
        )
        .unwrap();
    let storage = graph
        .add_pass(
            PassDesc::new("storage", PassKind::Compute)
                .write_with(color, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    graph.mark_output(out).unwrap();

    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[write_color, shade, copy, storage]);
    assert_eq!(
        plan.barriers(),
        &[
            ResourceBarrier {
                before_pass: write_color,
                resource: color,
                before: ResourceState::Undefined,
                after: ResourceState::ColorAttachment,
                reason: BarrierReason::InitialTransition,
            },
            ResourceBarrier {
                before_pass: shade,
                resource: color,
                before: ResourceState::ColorAttachment,
                after: ResourceState::SampledRead,
                reason: BarrierReason::ReadAfterWrite,
            },
            ResourceBarrier {
                before_pass: shade,
                resource: out,
                before: ResourceState::Undefined,
                after: ResourceState::ColorAttachment,
                reason: BarrierReason::InitialTransition,
            },
            ResourceBarrier {
                before_pass: copy,
                resource: color,
                before: ResourceState::SampledRead,
                after: ResourceState::CopySource,
                reason: BarrierReason::StateTransition,
            },
            ResourceBarrier {
                before_pass: copy,
                resource: copied,
                before: ResourceState::Undefined,
                after: ResourceState::CopyTarget,
                reason: BarrierReason::InitialTransition,
            },
            ResourceBarrier {
                before_pass: storage,
                resource: color,
                before: ResourceState::CopySource,
                after: ResourceState::StorageWrite,
                reason: BarrierReason::WriteAfterRead,
            },
        ]
    );
    assert_eq!(plan.barriers_before(shade).count(), 2);

    let shade_accesses: Vec<_> = plan.accesses_for(shade).copied().collect();
    assert_eq!(
        shade_accesses,
        vec![
            resonate_render::graph::PassAccess {
                pass: shade,
                resource: color,
                access: ResourceAccess::SampledRead,
                is_write: false,
            },
            resonate_render::graph::PassAccess {
                pass: shade,
                resource: out,
                access: ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Load,
                    store: AttachmentStoreOp::Store,
                },
                is_write: true,
            },
        ]
    );
    assert_eq!(
        plan.accesses()
            .iter()
            .filter(|entry| entry.pass == copy)
            .map(|entry| (entry.resource, entry.access, entry.is_write))
            .collect::<Vec<_>>(),
        vec![
            (color, ResourceAccess::CopySource, false),
            (copied, ResourceAccess::CopyTarget, true),
        ]
    );
}

#[test]
fn barriers_skip_matching_initial_reads_and_detect_write_after_write() {
    let mut graph = RenderGraph::new();
    let sampled = graph
        .create_resource(
            ResourceDesc::new(
                "sampled",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_initial_state(ResourceState::SampledRead),
        )
        .unwrap();
    let read_a = graph
        .add_pass(
            PassDesc::new("read-a", PassKind::Graphics)
                .read_with(sampled, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let read_b = graph
        .add_pass(
            PassDesc::new("read-b", PassKind::Graphics)
                .read_with(sampled, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[read_a, read_b]);
    assert!(plan.barriers().is_empty());

    let mut waw = RenderGraph::new();
    let storage = waw
        .create_resource(ResourceDesc::new(
            "storage",
            ResourceKind::StorageBuffer,
            ResourceLifetime::Transient,
        ))
        .unwrap();
    let read_modify = waw
        .add_pass(
            PassDesc::new("rmw", PassKind::Compute)
                .write_with(storage, ResourceAccess::StorageReadWrite)
                .side_effect(),
        )
        .unwrap();
    let overwrite = waw
        .add_pass(
            PassDesc::new("overwrite", PassKind::Compute)
                .write_with(storage, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    let plan = waw.compile().unwrap();
    assert_eq!(plan.passes(), &[read_modify, overwrite]);
    assert_eq!(
        plan.barriers(),
        &[
            ResourceBarrier {
                before_pass: read_modify,
                resource: storage,
                before: ResourceState::Undefined,
                after: ResourceState::StorageReadWrite,
                reason: BarrierReason::InitialTransition,
            },
            ResourceBarrier {
                before_pass: overwrite,
                resource: storage,
                before: ResourceState::StorageReadWrite,
                after: ResourceState::StorageWrite,
                reason: BarrierReason::WriteAfterWrite,
            },
        ]
    );
    assert_eq!(plan.barriers_before(PassId(0)).collect::<Vec<_>>().len(), 1);
}

#[test]
fn attachment_access_checks_selected_texture_format() {
    let mut graph = RenderGraph::new();
    let depth_first = graph
        .create_resource(
            ResourceDesc::new(
                "depth-first",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float, TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let color_first = graph
        .create_resource(
            ResourceDesc::new(
                "color-first",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm, TextureFormat::D32Float]),
        )
        .unwrap();
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("depth-first-color", PassKind::Graphics).write_with(
                depth_first,
                ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Clear,
                    store: AttachmentStoreOp::DontCare,
                }
            )
        ),
        Err(GraphError::InvalidAccess { resource, .. }) if resource == depth_first
    ));
    graph
        .add_pass(
            PassDesc::new("depth-first-input", PassKind::Graphics)
                .read_with(depth_first, ResourceAccess::InputAttachmentRead)
                .side_effect(),
        )
        .unwrap();
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("color-first-depth", PassKind::Graphics).write_with(
                color_first,
                ResourceAccess::DepthStencilAttachmentWrite {
                    load: AttachmentLoadOp::Clear,
                    store: AttachmentStoreOp::DontCare,
                }
            )
        ),
        Err(GraphError::InvalidAccess { resource, .. }) if resource == color_first
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("color-first-depth-read", PassKind::Graphics)
                .read_with(color_first, ResourceAccess::DepthStencilRead)
        ),
        Err(GraphError::InvalidAccess { resource, .. }) if resource == color_first
    ));
    graph
        .add_pass(
            PassDesc::new("depth-first-depth", PassKind::Graphics)
                .read_with(depth_first, ResourceAccess::DepthStencilRead)
                .write_with(
                    depth_first,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .side_effect(),
        )
        .unwrap();
}
