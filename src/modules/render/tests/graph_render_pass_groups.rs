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
