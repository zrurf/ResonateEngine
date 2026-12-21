use resonate_render::graph::{
    AttachmentLoadOp, AttachmentRole, AttachmentStoreOp, DependencyReason, PassDesc, PassKind,
    RenderGraph, ResourceAccess, ResourceDesc, ResourceId, ResourceKind, ResourceLifetime,
};
use resonate_rhi::TextureFormat;

fn texture(
    graph: &mut RenderGraph,
    name: &str,
    format: TextureFormat,
    lifetime: ResourceLifetime,
) -> ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, lifetime).with_formats([format]),
        )
        .unwrap()
}

fn color(load: AttachmentLoadOp, store: AttachmentStoreOp) -> ResourceAccess {
    ResourceAccess::ColorAttachmentWrite { load, store }
}

fn depth(load: AttachmentLoadOp, store: AttachmentStoreOp) -> ResourceAccess {
    ResourceAccess::DepthStencilAttachmentWrite { load, store }
}

#[test]
fn lowering_merges_attachment_ops_and_marks_memoryless_candidates() {
    let mut graph = RenderGraph::new();
    let color_target = texture(
        &mut graph,
        "color",
        TextureFormat::Rgba16Float,
        ResourceLifetime::Transient,
    );
    let depth_target = texture(
        &mut graph,
        "depth",
        TextureFormat::D32Float,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth_target,
                    depth(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth_target,
                    depth(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    assert_eq!(lowering.attachments.len(), 2);
    let color_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == color_target)
        .unwrap();
    assert_eq!(color_plan.role, AttachmentRole::Color);
    assert_eq!(color_plan.load_op, AttachmentLoadOp::Clear);
    assert_eq!(color_plan.store_op, AttachmentStoreOp::DontCare);
    assert_eq!(color_plan.first_pass, p0);
    assert_eq!(color_plan.last_pass, p1);
    assert!(!color_plan.read_only);
    assert!(color_plan.memoryless_candidate);
    let depth_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == depth_target)
        .unwrap();
    assert_eq!(depth_plan.role, AttachmentRole::DepthStencil);
    assert_eq!(depth_plan.load_op, AttachmentLoadOp::Clear);
    assert_eq!(depth_plan.store_op, AttachmentStoreOp::DontCare);
    assert!(depth_plan.memoryless_candidate);
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains(
        "render_pass_lowerings: 1
"
    ));
    assert!(dump.contains("role=Color load=Clear store=DontCare"));
    assert!(dump.contains("memoryless=true"));
}

#[test]
fn lowering_preserves_external_and_output_contents_and_discards_unused_loads() {
    let mut graph = RenderGraph::new();
    let external = texture(
        &mut graph,
        "external",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::External,
    );
    let unused_load = texture(
        &mut graph,
        "unused-load",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let output = texture(
        &mut graph,
        "output",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    external,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    unused_load,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .write_with(
                    output,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    graph.mark_output(output).unwrap();
    let plan = graph.compile().unwrap();
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    let external_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == external)
        .unwrap();
    assert_eq!(external_plan.load_op, AttachmentLoadOp::Load);
    assert_eq!(external_plan.store_op, AttachmentStoreOp::Store);
    assert!(!external_plan.memoryless_candidate);
    let unused_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == unused_load)
        .unwrap();
    assert_eq!(unused_plan.load_op, AttachmentLoadOp::DontCare);
    assert_eq!(unused_plan.store_op, AttachmentStoreOp::DontCare);
    assert!(unused_plan.memoryless_candidate);
    let output_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == output)
        .unwrap();
    assert_eq!(output_plan.load_op, AttachmentLoadOp::Clear);
    assert_eq!(output_plan.store_op, AttachmentStoreOp::Store);
    assert!(!output_plan.memoryless_candidate);
    assert_eq!(output_plan.first_pass, p0);
}

#[test]
fn lowering_keeps_store_when_a_later_pass_consumes_the_attachment() {
    let mut graph = RenderGraph::new();
    let color_target = texture(
        &mut graph,
        "color",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(color_target, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p0, p1]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    let color_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == color_target)
        .unwrap();
    assert_eq!(color_plan.store_op, AttachmentStoreOp::Store);
    assert_eq!(color_plan.first_pass, p0);
    assert_eq!(color_plan.last_pass, p0);
    assert!(!color_plan.memoryless_candidate);
}

#[test]
fn lowering_marks_read_only_input_attachments_and_preserves_external_loads() {
    let mut graph = RenderGraph::new();
    let input = texture(
        &mut graph,
        "input",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::External,
    );
    let color_target = texture(
        &mut graph,
        "color",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .read_with(input, ResourceAccess::InputAttachmentRead)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    let input_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == input)
        .unwrap();
    assert_eq!(input_plan.role, AttachmentRole::Input);
    assert_eq!(input_plan.load_op, AttachmentLoadOp::Load);
    assert_eq!(input_plan.store_op, AttachmentStoreOp::Store);
    assert!(input_plan.read_only);
    assert!(!input_plan.memoryless_candidate);
}

#[test]
fn lowering_emits_region_scoped_subpass_dependencies() {
    let mut graph = RenderGraph::new();
    let color_target = texture(
        &mut graph,
        "color",
        TextureFormat::Rgba16Float,
        ResourceLifetime::Transient,
    );
    let depth_target = texture(
        &mut graph,
        "depth",
        TextureFormat::D32Float,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(
                    depth_target,
                    depth(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                ),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(depth_target, ResourceAccess::DepthStencilRead)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                ),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let group = plan.render_pass_group(0).unwrap();
    assert_eq!(group.passes, vec![p0, p1, p2]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    assert_eq!(lowering.subpasses.len(), 3);
    assert_eq!(lowering.subpasses[0].pass, p0);
    assert!(lowering.subpasses[0].dependencies_before.is_empty());
    assert_eq!(lowering.subpasses[1].pass, p1);
    let subpass_one = &lowering.subpasses[1].dependencies_before;
    assert!(subpass_one.iter().any(|dependency| {
        dependency.from_subpass == 0
            && dependency.to_subpass == 1
            && dependency.resource == depth_target
            && dependency.kind
                == DependencyReason::ReadAfterWrite {
                    resource: depth_target,
                }
            && dependency.region_scoped
    }));
    assert!(subpass_one.iter().any(|dependency| {
        dependency.from_subpass == 0
            && dependency.to_subpass == 1
            && dependency.resource == color_target
            && dependency.kind
                == DependencyReason::WriteAfterWrite {
                    resource: color_target,
                }
            && dependency.region_scoped
    }));
    assert_eq!(lowering.subpasses[2].pass, p2);
    let subpass_two = &lowering.subpasses[2].dependencies_before;
    assert_eq!(subpass_two.len(), 1);
    assert_eq!(subpass_two[0].from_subpass, 1);
    assert_eq!(subpass_two[0].resource, color_target);
    assert_eq!(
        subpass_two[0].kind,
        DependencyReason::WriteAfterWrite {
            resource: color_target
        }
    );
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains(
        "subpass 1 pass=p1#1
"
    ));
    assert!(dump.contains(
        "dependency 0 -> 1 resource=depth#1 kind=ReadAfterWrite { resource: ResourceId(1) } region_scoped=true
"
    ));
}

#[test]
fn lowering_pairs_resolve_source_and_target_and_excludes_target_from_attachments() {
    let mut graph = RenderGraph::new();
    let msaa_color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([4]),
        )
        .unwrap();
    let resolved = graph
        .create_resource(
            ResourceDesc::new(
                "scene.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let pass = graph
        .add_pass(
            PassDesc::new("resolve", PassKind::Graphics)
                .read_with(msaa_color, ResourceAccess::ResolveSource)
                .write_with(
                    msaa_color,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(resolved, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    let group = plan.render_pass_group(0).unwrap();
    assert_eq!(group.passes, vec![pass]);
    assert_eq!(group.attachments, vec![msaa_color]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    assert_eq!(lowering.attachments.len(), 1);
    let attachment = &lowering.attachments[0];
    assert_eq!(attachment.resource, msaa_color);
    assert_eq!(attachment.role, AttachmentRole::Color);
    assert_eq!(attachment.resolve_target, Some(resolved));
    assert_eq!(attachment.store_op, AttachmentStoreOp::DontCare);
    assert!(attachment.memoryless_candidate);
    assert!(plan.lifetime(resolved).is_some());
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains(&format!("resolve=scene.resolved#{}\n", resolved.0)));
}

#[test]
fn resolve_target_prevents_merging_with_a_later_color_attachment_pass() {
    let mut graph = RenderGraph::new();
    let msaa_color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([4]),
        )
        .unwrap();
    let resolved = graph
        .create_resource(
            ResourceDesc::new(
                "scene.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let resolve_pass = graph
        .add_pass(
            PassDesc::new("resolve", PassKind::Graphics)
                .read_with(msaa_color, ResourceAccess::ResolveSource)
                .write_with(
                    msaa_color,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .write_with(resolved, ResourceAccess::ResolveTarget),
        )
        .unwrap();
    let post_pass = graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .write_with(
                    resolved,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 2);
    assert_eq!(
        plan.render_pass_group(0).unwrap().passes,
        vec![resolve_pass]
    );
    assert_eq!(plan.render_pass_group(1).unwrap().passes, vec![post_pass]);
    assert_eq!(
        plan.render_pass_group(1).unwrap().attachments,
        vec![resolved]
    );
}

#[test]
fn add_pass_rejects_unpaired_or_incompatible_resolve_accesses() {
    let mut graph = RenderGraph::new();
    let msaa_color = graph
        .create_resource(
            ResourceDesc::new("msaa", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_formats([TextureFormat::Rgba8Unorm])
                .with_sample_counts([4]),
        )
        .unwrap();
    let single = graph
        .create_resource(
            ResourceDesc::new(
                "single",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let other_format = graph
        .create_resource(
            ResourceDesc::new(
                "other-format",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba16Float])
            .with_sample_counts([1]),
        )
        .unwrap();

    let unpaired = graph
        .add_pass(
            PassDesc::new("unpaired", PassKind::Graphics)
                .read_with(msaa_color, ResourceAccess::ResolveSource)
                .write_with(
                    msaa_color,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::DontCare),
                )
                .side_effect(),
        )
        .unwrap_err();
    assert!(matches!(
        unpaired,
        resonate_render::graph::GraphError::InvalidResolve { .. }
    ));

    let non_multisampled_source = graph
        .add_pass(
            PassDesc::new("non-msaa-source", PassKind::Graphics)
                .read_with(single, ResourceAccess::ResolveSource)
                .write_with(
                    single,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::DontCare),
                )
                .write_with(other_format, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap_err();
    assert!(matches!(
        non_multisampled_source,
        resonate_render::graph::GraphError::InvalidResolve { .. }
    ));

    let mismatched_format = graph
        .add_pass(
            PassDesc::new("mismatched-format", PassKind::Graphics)
                .read_with(msaa_color, ResourceAccess::ResolveSource)
                .write_with(
                    msaa_color,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::DontCare),
                )
                .write_with(other_format, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap_err();
    assert!(matches!(
        mismatched_format,
        resonate_render::graph::GraphError::InvalidResolve { .. }
    ));
}

#[test]
fn transfer_pass_resolve_validation_rejects_unpaired_and_depth_pairs() {
    let mut graph = RenderGraph::new();
    let msaa_color = graph
        .create_resource(
            ResourceDesc::new("msaa", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_formats([TextureFormat::Rgba8Unorm])
                .with_sample_counts([4]),
        )
        .unwrap();
    let resolved = graph
        .create_resource(
            ResourceDesc::new(
                "resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let unpaired = graph
        .add_pass(
            PassDesc::new("transfer-unpaired", PassKind::Transfer)
                .read_with(msaa_color, ResourceAccess::ResolveSource)
                .side_effect(),
        )
        .unwrap_err();
    assert!(matches!(
        unpaired,
        resonate_render::graph::GraphError::InvalidResolve { .. }
    ));

    let depth_msaa = graph
        .create_resource(
            ResourceDesc::new(
                "depth-msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([4]),
        )
        .unwrap();
    let depth_single = graph
        .create_resource(
            ResourceDesc::new(
                "depth-single",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([1]),
        )
        .unwrap();
    let depth_resolve = graph
        .add_pass(
            PassDesc::new("transfer-depth-resolve", PassKind::Transfer)
                .read_with(depth_msaa, ResourceAccess::ResolveSource)
                .write_with(depth_single, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap_err();
    assert!(matches!(
        depth_resolve,
        resonate_render::graph::GraphError::InvalidResolve { .. }
    ));

    // A valid transfer resolve can still be declared once the invalid ones are rejected.
    let paired = graph.add_pass(
        PassDesc::new("transfer-resolve", PassKind::Transfer)
            .read_with(msaa_color, ResourceAccess::ResolveSource)
            .write_with(resolved, ResourceAccess::ResolveTarget)
            .side_effect(),
    );
    assert!(paired.is_ok());
}

#[test]
fn lowering_supports_color_to_input_attachment_transition_between_subpasses() {
    let mut graph = RenderGraph::new();
    let color_target = texture(
        &mut graph,
        "color",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_target,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(color_target, ResourceAccess::InputAttachmentRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    let color_plan = lowering
        .attachments
        .iter()
        .find(|attachment| attachment.resource == color_target)
        .unwrap();
    assert_eq!(color_plan.role, AttachmentRole::Color);
    assert_eq!(color_plan.first_pass, p0);
    assert_eq!(color_plan.last_pass, p1);

    assert_eq!(lowering.subpasses[0].color_attachments, vec![color_target]);
    assert!(lowering.subpasses[0].input_attachments.is_empty());
    assert!(lowering.subpasses[1].color_attachments.is_empty());
    assert_eq!(lowering.subpasses[1].input_attachments, vec![color_target]);
    let dependency = lowering.subpasses[1]
        .dependencies_before
        .iter()
        .find(|dependency| dependency.resource == color_target)
        .unwrap();
    assert_eq!(
        dependency.kind,
        DependencyReason::ReadAfterWrite {
            resource: color_target
        }
    );
    assert_eq!(dependency.src_role, AttachmentRole::Color);
    assert_eq!(dependency.dst_role, AttachmentRole::Input);
    assert!(dependency.region_scoped);
}

#[test]
fn lowering_preserves_gap_attachments_across_intermediate_subpasses() {
    let mut graph = RenderGraph::new();
    let color_a = texture(
        &mut graph,
        "color-a",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let color_b = texture(
        &mut graph,
        "color-b",
        TextureFormat::Rgba8Unorm,
        ResourceLifetime::Transient,
    );
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_a,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color_b,
                    color(AttachmentLoadOp::Clear, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color_a,
                    color(AttachmentLoadOp::Load, AttachmentStoreOp::Store),
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1, p2]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    assert!(lowering.subpasses[0].preserve_attachments.is_empty());
    assert_eq!(lowering.subpasses[1].preserve_attachments, vec![color_a]);
    assert_eq!(lowering.subpasses[1].color_attachments, vec![color_b]);
    assert!(lowering.subpasses[2].preserve_attachments.is_empty());
}

#[test]
fn lowering_pairs_depth_resolve_and_preserves_resolve_modes() {
    use resonate_render::graph::DepthStencilResolveMode;

    let mut graph = RenderGraph::new();
    let depth_msaa = graph
        .create_resource(
            ResourceDesc::new(
                "depth.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([4]),
        )
        .unwrap();
    let depth_resolved = graph
        .create_resource(
            ResourceDesc::new(
                "depth.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([1]),
        )
        .unwrap();
    let pass = graph
        .add_pass(
            PassDesc::new("depth-resolve", PassKind::Graphics)
                .read_with(depth_msaa, ResourceAccess::ResolveSource)
                .write_with(
                    depth_msaa,
                    depth(AttachmentLoadOp::Clear, AttachmentStoreOp::DontCare),
                )
                .write_with(depth_resolved, ResourceAccess::ResolveTarget)
                .with_depth_resolve_modes(
                    DepthStencilResolveMode::Average,
                    DepthStencilResolveMode::SampleZero,
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    let group = plan.render_pass_group(0).unwrap();
    assert_eq!(group.passes, vec![pass]);
    assert_eq!(group.attachments, vec![depth_msaa]);
    let lowering = plan.render_pass_group_lowering(0).unwrap();
    assert_eq!(lowering.attachments.len(), 1);
    let attachment = &lowering.attachments[0];
    assert_eq!(attachment.resource, depth_msaa);
    assert_eq!(attachment.role, AttachmentRole::DepthStencil);
    assert_eq!(attachment.resolve_target, Some(depth_resolved));
    assert_eq!(
        attachment.depth_resolve_mode,
        DepthStencilResolveMode::Average
    );
    assert_eq!(
        attachment.stencil_resolve_mode,
        DepthStencilResolveMode::SampleZero
    );
    assert_eq!(attachment.store_op, AttachmentStoreOp::DontCare);
    assert!(attachment.memoryless_candidate);
    let subpass = &lowering.subpasses[0];
    assert_eq!(subpass.depth_stencil, Some(depth_msaa));
    assert_eq!(subpass.resolve_attachments, vec![depth_resolved]);
    let target_barrier = plan
        .barriers_before(pass)
        .find(|barrier| barrier.resource == depth_resolved)
        .expect("resolve target has an initial transition barrier");
    assert_eq!(
        target_barrier.after,
        resonate_render::graph::ResourceState::ResolveTarget
    );
}
