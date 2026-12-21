use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceKind, ResourceLifetime, SizeExpr, ViewportExtent,
};
use resonate_rhi::TextureFormat;

fn transient_texture(graph: &mut RenderGraph, name: &str) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 64,
                    height: 64,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap()
}

#[test]
fn plan_dump_lists_passes_resources_barriers_aliases_and_resolution() {
    let mut graph = RenderGraph::new();
    let scene = transient_texture(&mut graph, "scene");
    let blur = transient_texture(&mut graph, "blur");
    let final_color = transient_texture(&mut graph, "final");
    graph.mark_output(final_color).unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("scene-write", PassKind::Graphics)
                .write_with(
                    scene,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("scene-read", PassKind::Compute)
                .read_with(scene, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("blur-write", PassKind::Graphics)
                .write_with(
                    blur,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p3 = graph
        .add_pass(
            PassDesc::new("blur-read", PassKind::Compute)
                .read_with(blur, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let p4 = graph
        .add_pass(PassDesc::new("final-write", PassKind::Graphics).write_with(
            final_color,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::Store,
            },
        ))
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p0, p1, p2, p3, p4]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 1280,
            height: 720,
        })
        .unwrap();

    let dump = graph.dump_plan_with_resolution(&plan, &resolution);
    assert_eq!(dump, graph.dump_plan_with_resolution(&plan, &resolution));
    assert!(dump.starts_with("RenderGraph plan\n"));
    assert!(dump.contains("passes: 5\n"));
    assert!(dump.contains("[0] scene-write#0 kind=Graphics side_effect=true"));
    assert!(dump.contains("[1] scene-read#1 kind=Compute side_effect=true"));
    assert!(dump.contains("[2] blur-write#2 kind=Graphics side_effect=true"));
    assert!(dump.contains("[3] blur-read#3 kind=Compute side_effect=true"));
    assert!(dump.contains("[4] final-write#4 kind=Graphics side_effect=false"));
    assert!(dump.contains("scene#0 kind=Texture2D lifetime=Transient"));
    assert!(dump.contains("alias_slots: 1\n"));
    assert!(dump.contains("slot 0: scene#0 -> blur#1 -> final#2"));
    assert!(dump.contains("alias_barriers: 2\n"));
    assert!(dump.contains("before blur-write#2: slot 0 scene#0 -> blur#1"));
    assert!(dump.contains("before final-write#4: slot 0 blur#1 -> final#2"));
    assert!(dump.contains("barriers:"));
    assert!(dump.contains("resolution: viewport=1280x720\n"));
    assert!(dump.contains("scene#0 size=TextureExtent(64x64x1) samples=1 format=Rgba8Unorm\n"));

    let plain = graph.dump_plan(&plan);
    assert!(!plain.contains("resolution:"));
    assert_eq!(plain.lines().next(), Some("RenderGraph plan"));
    let scene_pos = plain.find("scene-write#0").unwrap();
    let blur_pos = plain.find("blur-write#2").unwrap();
    let final_pos = plain.find("final-write#4").unwrap();
    assert!(scene_pos < blur_pos && blur_pos < final_pos);
}
