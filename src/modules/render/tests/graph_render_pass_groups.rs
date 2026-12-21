use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, GraphCompileOptions, PassDesc, PassKind, PassMergePolicy,
    RenderGraph, ResourceAccess, ResourceDesc, ResourceKind, ResourceLifetime,
};
use resonate_rhi::TextureFormat;

fn texture(
    graph: &mut RenderGraph,
    name: &str,
    format: TextureFormat,
    samples: &[u8],
) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_formats([format])
                .with_sample_counts(samples.iter().copied()),
        )
        .unwrap()
}

fn external_texture(
    graph: &mut RenderGraph,
    name: &str,
    format: TextureFormat,
) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::External)
                .with_formats([format]),
        )
        .unwrap()
}

fn color_attachment(load: AttachmentLoadOp, store: AttachmentStoreOp) -> ResourceAccess {
    ResourceAccess::ColorAttachmentWrite { load, store }
}

fn depth_attachment(load: AttachmentLoadOp, store: AttachmentStoreOp) -> ResourceAccess {
    ResourceAccess::DepthStencilAttachmentWrite { load, store }
}

#[test]
fn adjacent_compatible_graphics_passes_merge_into_one_render_pass_group() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color", TextureFormat::Rgba8Unorm, &[1]);
    let depth = texture(&mut graph, "depth", TextureFormat::D32Float, &[1]);
    let sampled = external_texture(&mut graph, "sampled", TextureFormat::Rgba8Unorm);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth,
                    depth_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth,
                    depth_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth,
                    depth_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .read_with(sampled, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();

    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 2);
    let first = plan.render_pass_group(0).unwrap();
    assert_eq!(first.passes, vec![p0, p1]);
    assert_eq!(first.attachments, vec![color, depth]);
    assert_eq!(plan.render_pass_group_of(p0), Some(0));
    assert_eq!(plan.render_pass_group_of(p1), Some(0));
    let second = plan.render_pass_group(1).unwrap();
    assert_eq!(second.passes, vec![p2]);
    assert_eq!(second.attachments, vec![color, depth]);
    assert_eq!(plan.render_pass_group_of(p2), Some(1));

    let dump = graph.dump_plan(&plan);
    assert!(dump.contains("render_pass_groups: 2\n"));
    assert!(dump.contains("group 0: passes=[p0#0, p1#1] attachments=[color#0, depth#1]\n"));
    assert!(dump.contains("group 1: passes=[p2#2] attachments=[color#0, depth#1]\n"));
}

#[test]
fn never_merge_breaks_groups_and_blocks_following_merges() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color", TextureFormat::Rgba8Unorm, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .never_merge()
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    assert_eq!(graph.pass(p1).unwrap().merge_policy, PassMergePolicy::Never);
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 3);
    assert_eq!(plan.render_pass_group_of(p0), Some(0));
    assert_eq!(plan.render_pass_group_of(p1), Some(1));
    assert_eq!(plan.render_pass_group_of(p2), Some(2));
    for index in 0..3 {
        assert_eq!(plan.render_pass_group(index).unwrap().passes.len(), 1);
    }
}

#[test]
fn attachment_budget_and_sample_compatibility_split_groups() {
    let mut graph = RenderGraph::new();
    let rgba8 = texture(&mut graph, "rgba8", TextureFormat::Rgba8Unorm, &[1]);
    let rgba16 = texture(&mut graph, "rgba16", TextureFormat::Rgba16Float, &[1]);
    let msaa = texture(&mut graph, "msaa", TextureFormat::Rgba8Unorm, &[4]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    rgba8,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    rgba16,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    msaa,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();

    let default_plan = graph.compile().unwrap();
    assert_eq!(default_plan.passes(), &[p0, p1, p2]);
    assert_eq!(default_plan.render_pass_groups().len(), 2);
    assert_eq!(
        default_plan.render_pass_group(0).unwrap().passes,
        vec![p0, p1]
    );
    assert_eq!(
        default_plan.render_pass_group(0).unwrap().attachments,
        vec![rgba8, rgba16]
    );
    assert_eq!(default_plan.render_pass_group(1).unwrap().passes, vec![p2]);
    assert_eq!(
        default_plan.render_pass_group(1).unwrap().attachments,
        vec![msaa]
    );

    let tight_plan = graph
        .compile_with_options(GraphCompileOptions {
            color_attachment_budget_bits: 64,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(tight_plan.render_pass_groups().len(), 3);
    assert_eq!(tight_plan.render_pass_group_of(p0), Some(0));
    assert_eq!(tight_plan.render_pass_group_of(p1), Some(1));
    assert_eq!(tight_plan.render_pass_group_of(p2), Some(2));
}

#[test]
fn explicit_dependencies_and_non_attachment_barriers_split_groups() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color", TextureFormat::Rgba8Unorm, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    graph.add_explicit_dependency(p0, p1).unwrap();
    let sampled = external_texture(&mut graph, "sampled", TextureFormat::Rgba8Unorm);
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .read_with(sampled, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 3);
    assert_eq!(plan.render_pass_group_of(p0), Some(0));
    assert_eq!(plan.render_pass_group_of(p1), Some(1));
    assert_eq!(plan.render_pass_group_of(p2), Some(2));
}

#[test]
fn attachment_role_conflicts_with_earlier_pass_accesses_split_groups() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color", TextureFormat::Rgba8Unorm, &[1]);
    let late_attachment = texture(&mut graph, "late", TextureFormat::Rgba8Unorm, &[1]);
    let p_init = graph
        .add_pass(PassDesc::new("p_init", PassKind::Graphics).write_with(
            late_attachment,
            color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
        ))
        .unwrap();
    let p_sample = graph
        .add_pass(
            PassDesc::new("p_sample", PassKind::Graphics)
                .read_with(late_attachment, ResourceAccess::SampledRead)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                ),
        )
        .unwrap();
    let p_write = graph
        .add_pass(
            PassDesc::new("p_write", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    late_attachment,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(
        plan.passes(),
        &[p_init, p_sample, p_write],
        "deterministic dependency order"
    );
    assert_eq!(plan.render_pass_groups().len(), 3);
    assert_eq!(plan.render_pass_group_of(p_init), Some(0));
    assert_eq!(plan.render_pass_group_of(p_sample), Some(1));
    assert_eq!(plan.render_pass_group_of(p_write), Some(2));
    assert_eq!(
        plan.render_pass_group(0).unwrap().attachments,
        vec![late_attachment]
    );
    assert_eq!(plan.render_pass_group(1).unwrap().attachments, vec![color]);
    assert_eq!(
        plan.render_pass_group(2).unwrap().attachments,
        vec![color, late_attachment]
    );
}

#[test]
fn multiple_depth_attachments_split_groups_and_are_rejected_within_one_pass() {
    let mut graph = RenderGraph::new();
    let depth_a = texture(&mut graph, "depth-a", TextureFormat::D32Float, &[1]);
    let depth_b = texture(&mut graph, "depth-b", TextureFormat::D32Float, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    depth_a,
                    depth_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    depth_b,
                    depth_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 2);
    assert_eq!(plan.render_pass_group_of(p0), Some(0));
    assert_eq!(plan.render_pass_group_of(p1), Some(1));

    let mut invalid = RenderGraph::new();
    let depth_a = texture(&mut invalid, "depth-a", TextureFormat::D32Float, &[1]);
    let depth_b = texture(&mut invalid, "depth-b", TextureFormat::D32Float, &[1]);
    invalid
        .add_pass(
            PassDesc::new("two-depth", PassKind::Graphics)
                .write_with(
                    depth_a,
                    depth_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth_b,
                    depth_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    assert!(matches!(
        invalid.compile(),
        Err(resonate_render::graph::GraphError::InvalidPass(_))
    ));
}

#[test]
fn max_subpass_capability_splits_render_pass_groups() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color", TextureFormat::Rgba8Unorm, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color,
                    color_attachment(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let unlimited = graph.compile().unwrap();
    assert_eq!(unlimited.render_pass_groups().len(), 1);
    assert_eq!(
        unlimited.render_pass_group(0).unwrap().passes,
        vec![p0, p1, p2]
    );

    let two = graph
        .compile_with_options(GraphCompileOptions {
            max_subpasses_per_render_pass: 2,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(two.render_pass_groups().len(), 2);
    assert_eq!(two.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    assert_eq!(two.render_pass_group(1).unwrap().passes, vec![p2]);

    let single = graph
        .compile_with_options(GraphCompileOptions {
            max_subpasses_per_render_pass: 1,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(single.render_pass_groups().len(), 3);
    for index in 0..3 {
        assert_eq!(single.render_pass_group(index).unwrap().passes.len(), 1);
    }
}

#[test]
fn compile_options_follow_device_subpass_and_queue_caps() {
    let mut caps = resonate_rhi::DeviceCaps::null();
    let supported = GraphCompileOptions::from_device_caps(&caps);
    assert!(supported.supports_async_compute == caps.queue_support.async_compute);
    assert_eq!(supported.supports_compute_queue, caps.queue_support.compute);
    assert_eq!(
        supported.supports_transfer_queue,
        caps.queue_support.transfer
    );
    assert_eq!(supported.max_subpasses_per_render_pass, u32::MAX);
    assert_eq!(supported.color_attachment_budget_bits, 128);
    assert_eq!(
        supported.max_color_attachments,
        caps.limits.max_color_attachments
    );

    caps.queue_support.async_compute = true;
    caps.features.render_pass_subpasses = false;
    caps.limits.max_color_attachments = 2;
    let fallback = GraphCompileOptions::from_device_caps(&caps);
    assert!(fallback.supports_async_compute);
    assert_eq!(fallback.max_subpasses_per_render_pass, 1);
    assert_eq!(fallback.max_color_attachments, 2);
}

#[test]
fn max_color_attachments_splits_render_pass_groups() {
    let mut graph = RenderGraph::new();
    let color_a = texture(&mut graph, "color-a", TextureFormat::Rgba8Unorm, &[1]);
    let color_b = texture(&mut graph, "color-b", TextureFormat::Rgba8Unorm, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_a,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color_b,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let unlimited = graph.compile().unwrap();
    assert_eq!(unlimited.render_pass_groups().len(), 1);
    assert_eq!(unlimited.render_pass_group(0).unwrap().passes, vec![p0, p1]);

    let single = graph
        .compile_with_options(GraphCompileOptions {
            max_color_attachments: 1,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(single.render_pass_groups().len(), 2);
    assert_eq!(single.render_pass_group(0).unwrap().passes, vec![p0]);
    assert_eq!(single.render_pass_group(1).unwrap().passes, vec![p1]);

    let two = graph
        .compile_with_options(GraphCompileOptions {
            max_color_attachments: 2,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(two.render_pass_groups().len(), 1);
}

#[test]
fn attachment_merge_requires_matching_selected_sample_count() {
    let mut graph = RenderGraph::new();
    let flexible_msaa_first = texture(&mut graph, "msaa-first", TextureFormat::Rgba8Unorm, &[4, 1]);
    let single = texture(&mut graph, "single", TextureFormat::Rgba8Unorm, &[1]);
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    flexible_msaa_first,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    single,
                    color_attachment(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 2);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0]);
    assert_eq!(plan.render_pass_group(1).unwrap().passes, vec![p1]);
}
