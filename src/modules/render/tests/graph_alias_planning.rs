use resonate_render::graph::{
    AliasBarrier, AliasSlot, AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph,
    ResourceAccess, ResourceDesc, ResourceFlags, ResourceId, ResourceKind, ResourceLifetime,
    SizeExpr,
};
use resonate_rhi::TextureFormat;

fn output_texture(graph: &mut RenderGraph, name: &str, format: TextureFormat) -> ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 64,
                    height: 64,
                    depth: 1,
                })
                .with_formats([format]),
        )
        .unwrap()
}

fn color_write_pass(
    graph: &mut RenderGraph,
    name: &str,
    target: ResourceId,
) -> resonate_render::graph::PassId {
    graph
        .add_pass(
            PassDesc::new(name, PassKind::Graphics)
                .write_with(
                    target,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap()
}

#[test]
fn alias_planner_reuses_slots_for_disjoint_compatible_transients() {
    let mut graph = RenderGraph::new();
    let a = output_texture(&mut graph, "a", TextureFormat::Rgba8Unorm);
    let b = output_texture(&mut graph, "b", TextureFormat::Rgba8Unorm);
    let c = output_texture(&mut graph, "c", TextureFormat::Rgba8Unorm);
    let d = output_texture(&mut graph, "d", TextureFormat::Rgba8Unorm);
    let buffer = graph
        .create_resource(
            ResourceDesc::new("buffer", ResourceKind::Buffer, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedBytes(4096)),
        )
        .unwrap();
    let storage = output_texture(&mut graph, "storage", TextureFormat::Rgba8Unorm);
    let unflagged = graph
        .create_resource(
            ResourceDesc::new(
                "unflagged",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_flags(ResourceFlags::DISCARDABLE),
        )
        .unwrap();
    let memoryless = graph
        .create_resource(
            ResourceDesc::new(
                "memoryless",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_flags(ResourceFlags::ALIASABLE | ResourceFlags::MEMORYLESS),
        )
        .unwrap();

    let p0 = color_write_pass(&mut graph, "p0", a);
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    b,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    c,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = color_write_pass(&mut graph, "p2", d);
    let p3 = graph
        .add_pass(
            PassDesc::new("p3", PassKind::Transfer)
                .write_with(buffer, ResourceAccess::CopyTarget)
                .side_effect(),
        )
        .unwrap();
    let p4 = graph
        .add_pass(
            PassDesc::new("p4", PassKind::Compute)
                .write_with(storage, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    let p5 = color_write_pass(&mut graph, "p5", unflagged);
    let p6 = graph
        .add_pass(
            PassDesc::new("p6", PassKind::Graphics)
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

    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p0, p1, p2, p3, p4, p5, p6]);

    let life_a = plan.lifetime(a).unwrap();
    assert_eq!((life_a.first_index, life_a.last_index), (0, 0));
    assert_eq!((life_a.first_pass, life_a.last_pass), (p0, p0));
    let life_b = plan.lifetime(b).unwrap();
    let life_c = plan.lifetime(c).unwrap();
    assert_eq!((life_b.first_index, life_b.last_index), (1, 1));
    assert!(!life_a.overlaps(life_b));
    assert!(life_b.overlaps(life_c));

    assert_eq!(
        plan.alias_slots(),
        &[
            AliasSlot {
                index: 0,
                resources: vec![a, b, d],
            },
            AliasSlot {
                index: 1,
                resources: vec![c],
            },
            AliasSlot {
                index: 2,
                resources: vec![buffer],
            },
        ]
    );
    assert_eq!(plan.alias_slot_of(a), Some(0));
    assert_eq!(plan.alias_slot_of(b), Some(0));
    assert_eq!(plan.alias_slot_of(c), Some(1));
    assert_eq!(plan.alias_slot_of(d), Some(0));
    assert_eq!(plan.alias_slot_of(buffer), Some(2));
    assert_eq!(plan.alias_slot_of(storage), None);
    assert_eq!(plan.alias_slot_of(unflagged), None);
    assert_eq!(plan.alias_slot_of(memoryless), None);
    assert_eq!(
        plan.alias_barriers(),
        &[
            AliasBarrier {
                before_pass: p1,
                slot: 0,
                previous: a,
                next: b,
            },
            AliasBarrier {
                before_pass: p2,
                slot: 0,
                previous: b,
                next: d,
            },
        ]
    );
    assert_eq!(plan.alias_barriers_before(p2).count(), 1);
}

#[test]
fn alias_planner_intersects_format_and_sample_contracts() {
    let mut graph = RenderGraph::new();
    let a = graph
        .create_resource(
            ResourceDesc::new("a", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 128,
                    height: 128,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm])
                .with_sample_counts([1, 4]),
        )
        .unwrap();
    let b = graph
        .create_resource(
            ResourceDesc::new("b", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 128,
                    height: 128,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm, TextureFormat::Bgra8Unorm])
                .with_sample_counts([4]),
        )
        .unwrap();
    let c = graph
        .create_resource(
            ResourceDesc::new("c", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 128,
                    height: 128,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm])
                .with_sample_counts([2]),
        )
        .unwrap();
    let d = graph
        .create_resource(
            ResourceDesc::new("d", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 128,
                    height: 128,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm])
                .with_sample_counts([2]),
        )
        .unwrap();
    let e = graph
        .create_resource(
            ResourceDesc::new("e", ResourceKind::Texture2D, ResourceLifetime::Transient).with_size(
                SizeExpr::FixedExtent {
                    width: 128,
                    height: 128,
                    depth: 1,
                },
            ),
        )
        .unwrap();

    let p0 = color_write_pass(&mut graph, "p0", a);
    let p1 = color_write_pass(&mut graph, "p1", b);
    let p2 = color_write_pass(&mut graph, "p2", c);
    let p3 = color_write_pass(&mut graph, "p3", d);
    let p4 = color_write_pass(&mut graph, "p4", e);
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p0, p1, p2, p3, p4]);
    assert_eq!(
        plan.alias_slots(),
        &[
            AliasSlot {
                index: 0,
                resources: vec![a, b],
            },
            AliasSlot {
                index: 1,
                resources: vec![c, d],
            },
            AliasSlot {
                index: 2,
                resources: vec![e],
            },
        ]
    );
    assert_eq!(
        plan.alias_barriers(),
        &[
            AliasBarrier {
                before_pass: p1,
                slot: 0,
                previous: a,
                next: b,
            },
            AliasBarrier {
                before_pass: p3,
                slot: 1,
                previous: c,
                next: d,
            },
        ]
    );
}
