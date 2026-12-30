use std::collections::BTreeMap;

use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues, texture_state_for};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassKind, ResourceAccess, ResourceId, ResourceSize,
    ViewportExtent,
};
use resonate_render::pipeline::{
    CloudParameters, ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig,
    ForwardQuality,
};
use resonate_rhi::{
    DeviceCaps, DeviceDesc, Instance, MemoryKind, QueueKind, TextureDesc, TextureDimension,
    TextureFormat, TextureUsage,
};

#[test]
fn forward_quality_selects_low_single_pass_fallback() {
    assert_eq!(ForwardQuality::Low.path(), ForwardPath::SinglePass);
    assert_eq!(ForwardQuality::Main.path(), ForwardPath::DepthPrepass);
    assert_eq!(ForwardQuality::High.path(), ForwardPath::DepthPrepass);
    let caps = DeviceCaps::null();
    assert_eq!(
        ForwardPipelineConfig::preferred_depth_format(&caps),
        Some(TextureFormat::D32Float)
    );
}

#[test]
fn forward_pipeline_builds_compiles_and_resolves_both_paths() {
    for (path, expected_passes, expected_prepass) in [
        (ForwardPath::SinglePass, 2, false),
        (ForwardPath::DepthPrepass, 3, true),
    ] {
        let config =
            ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
                .with_path(path);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert_eq!(pipeline.path(), path);
        assert_eq!(pipeline.depth_prepass_pass().is_some(), expected_prepass);
        let graph = pipeline.graph();
        assert_eq!(graph.pass_count(), expected_passes);
        let forward = graph.pass(pipeline.forward_pass()).unwrap();
        assert_eq!(forward.name, "forward.color");
        assert_eq!(forward.kind, PassKind::Graphics);
        assert!(forward.writes.contains(&pipeline.present_resource()));
        assert!(forward.writes.contains(&pipeline.depth_resource()));
        if let Some(prepass) = pipeline.depth_prepass_pass() {
            let pass = graph.pass(prepass).unwrap();
            assert_eq!(pass.name, "forward.depth-prepass");
            assert_eq!(pass.writes, vec![pipeline.depth_resource()]);
            assert!(pass.reads.is_empty());
        }

        let viewport = ViewportExtent {
            width: 128,
            height: 72,
        };
        let caps = DeviceCaps::null();
        let (plan, resolution) = pipeline.compile(viewport, &caps).unwrap();
        assert_eq!(
            resolution.resource_format(pipeline.present_resource()),
            Some(TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(
            resolution.resource_format(pipeline.depth_resource()),
            Some(TextureFormat::D32Float)
        );
        match resolution.resource_size(pipeline.depth_resource()) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!(extent.width, 128);
                assert_eq!(extent.height, 72);
                assert_eq!(extent.depth, 1);
            }
            other => panic!("unexpected depth resource size: {other:?}"),
        }
        // Plan includes all passes and resource formats were validated.
        assert_eq!(plan.passes().len(), expected_passes);
        if expected_prepass {
            let order: Vec<_> = plan
                .passes()
                .iter()
                .map(|id| graph.pass(*id).unwrap().name.as_str())
                .collect();
            let prepass = order
                .iter()
                .position(|name| *name == "forward.depth-prepass")
                .unwrap();
            let color = order
                .iter()
                .position(|name| *name == "forward.color")
                .unwrap();
            assert!(
                prepass < color,
                "depth prepass must run before forward color"
            );
        }
    }
}

#[test]
fn forward_pipeline_executes_on_null_backend_for_both_paths() {
    let instance = Instance::new(Default::default()).unwrap();
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let color_format = TextureFormat::Bgra8Unorm;
        let pipeline = ForwardPipeline::build(
            ForwardPipelineConfig::new(color_format, TextureFormat::D32Float).with_path(path),
        )
        .unwrap();
        let viewport = ViewportExtent {
            width: 64,
            height: 64,
        };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width: 64,
                height: 64,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: color_format,
                usage: TextureUsage::COLOR_ATTACHMENT,
                memory: MemoryKind::DeviceLocal,
                initial_state: texture_state_for(resonate_render::graph::ResourceState::Present),
            })
            .unwrap();
        let mut external = BTreeMap::new();
        external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        let mut recorder = NoopRecorder;
        let frame = RenderExecutor::execute(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &resolution,
            &external,
            &mut recorder,
        )
        .unwrap();
        assert!(frame.resources().is_external(pipeline.present_resource()));
        assert_eq!(
            frame.resources().get(pipeline.present_resource()),
            Some(GpuResource::Texture(present))
        );
        frame.destroy(&device).unwrap();
        device.destroy_texture(present).unwrap();
    }
    device.destroy_queue(queue).unwrap();
}

struct NoopRecorder;

impl resonate_render::execution::PassRecorder for NoopRecorder {}

#[test]
fn forward_pipeline_cluster_build_compute_runs_before_graphics() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path)
            .with_cluster_build_compute(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        let cluster_pass = pipeline
            .cluster_build_pass()
            .expect("cluster build compute pass must exist");
        let graph = pipeline.graph();
        assert_eq!(
            graph.pass_count(),
            if path == ForwardPath::SinglePass {
                3
            } else {
                4
            }
        );
        let pass = graph.pass(cluster_pass).unwrap();
        assert_eq!(pass.name, "forward.cluster-build");
        assert_eq!(pass.kind, PassKind::Compute);
        let viewport = ViewportExtent {
            width: 128,
            height: 72,
        };
        let (plan, _) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
        let order: Vec<_> = plan
            .passes()
            .iter()
            .map(|pass| graph.pass(*pass).unwrap().name.as_str())
            .collect();
        assert_eq!(order.first(), Some(&"forward.cluster-build"));
        let forward = order
            .iter()
            .position(|name| *name == "forward.color")
            .unwrap();
        assert!(order.len() > forward);
    }
}

#[test]
fn forward_pipeline_visibility_cull_runs_before_cluster_and_graphics() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let base = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path)
            .with_cluster_build_compute(true)
            .with_visibility_cull(true);
        let pipeline = ForwardPipeline::build(base).unwrap();
        let cull_pass = pipeline
            .visibility_cull_pass()
            .expect("visibility cull compute pass must exist");
        assert!(pipeline.cluster_build_pass().is_some());
        let graph = pipeline.graph();
        let cull = graph.pass(cull_pass).unwrap();
        assert_eq!(cull.name, "forward.visibility-cull");
        assert_eq!(cull.kind, PassKind::Compute);
        let (plan, _) = pipeline
            .compile(
                ViewportExtent {
                    width: 128,
                    height: 72,
                },
                &DeviceCaps::null(),
            )
            .unwrap();
        let order: Vec<_> = plan
            .passes()
            .iter()
            .map(|pass| graph.pass(*pass).unwrap().name.as_str())
            .collect();
        let cull_pos = order
            .iter()
            .position(|name| *name == "forward.visibility-cull")
            .unwrap();
        let cluster_pos = order
            .iter()
            .position(|name| *name == "forward.cluster-build")
            .unwrap();
        let forward_pos = order
            .iter()
            .position(|name| *name == "forward.color")
            .unwrap();
        assert!(cull_pos < cluster_pos);
        assert!(cluster_pos < forward_pos);
        assert_eq!(graph.pass(cull_pass).unwrap().kind, PassKind::Compute);

        let cull_only = ForwardPipeline::build(
            ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                .with_path(path)
                .with_visibility_cull(true),
        )
        .unwrap();
        assert_eq!(
            cull_only.graph().pass_count(),
            if path == ForwardPath::SinglePass {
                3
            } else {
                4
            }
        );
        let (cull_plan, _) = cull_only
            .compile(
                ViewportExtent {
                    width: 128,
                    height: 72,
                },
                &DeviceCaps::null(),
            )
            .unwrap();
        let first = cull_plan
            .passes()
            .first()
            .map(|pass| cull_only.graph().pass(*pass).unwrap().name.as_str());
        assert_eq!(first, Some("forward.visibility-cull"));
    }
}

#[test]
fn forward_pipeline_shadow_pass_writes_external_atlas_before_graphics() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path)
            .with_directional_shadow(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        let shadow_pass = pipeline
            .shadow_pass()
            .expect("directional shadow pass must exist");
        let shadow_map = pipeline
            .shadow_map_resource()
            .expect("external shadow map resource must exist");
        let graph = pipeline.graph();
        let pass = graph.pass(shadow_pass).unwrap();
        assert_eq!(pass.name, "forward.shadow");
        assert_eq!(pass.kind, PassKind::Graphics);
        assert!(pass.writes.contains(&shadow_map));
        let forward = graph.pass(pipeline.forward_pass()).unwrap();
        assert!(forward.reads.contains(&shadow_map));
        let viewport = ViewportExtent {
            width: 128,
            height: 72,
        };
        let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
        let order: Vec<_> = plan
            .passes()
            .iter()
            .map(|pass| graph.pass(*pass).unwrap().name.as_str())
            .collect();
        let shadow = order
            .iter()
            .position(|name| *name == "forward.shadow")
            .unwrap();
        let color = order
            .iter()
            .position(|name| *name == "forward.color")
            .unwrap();
        assert!(shadow < color, "shadow pass must run before forward color");
        assert_eq!(
            resolution.resource_format(shadow_map),
            Some(TextureFormat::D32Float)
        );
        match resolution.resource_size(shadow_map) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!(
                    extent.width,
                    resonate_render::pipeline::FORWARD_SHADOW_ATLAS_WIDTH
                );
                assert_eq!(
                    extent.height,
                    resonate_render::pipeline::FORWARD_SHADOW_MAP_SIZE
                );
            }
            other => panic!("unexpected shadow resource size: {other:?}"),
        }
    }
}

#[test]
fn forward_pipeline_present_blit_upsamples_scene_color_into_present_target() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path)
            .with_present_blit(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        let scene_color = pipeline
            .scene_color_resource()
            .expect("present blit must allocate an internal scene-color resource");
        let blit_pass = pipeline
            .present_blit_pass()
            .expect("present blit pass must exist");
        let graph = pipeline.graph();
        let forward = graph.pass(pipeline.forward_pass()).unwrap();
        assert!(forward.writes.contains(&scene_color));
        assert!(!forward.writes.contains(&pipeline.present_resource()));
        let blit = graph.pass(blit_pass).unwrap();
        assert_eq!(blit.name, "forward.present-blit");
        assert_eq!(blit.kind, PassKind::Graphics);
        assert!(blit.reads.contains(&scene_color));
        assert!(blit.writes.contains(&pipeline.present_resource()));

        let viewport = ViewportExtent {
            width: 32,
            height: 18,
        };
        let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
        assert_eq!(
            resolution.resource_size(pipeline.present_resource()),
            Some(ResourceSize::Unspecified)
        );
        match resolution.resource_size(scene_color) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!((extent.width, extent.height), (32, 18));
            }
            other => panic!("unexpected scene-color resource size: {other:?}"),
        }
        let order: Vec<_> = plan
            .passes()
            .iter()
            .map(|pass| graph.pass(*pass).unwrap().name.as_str())
            .collect();
        let color = order
            .iter()
            .position(|name| *name == "forward.color")
            .unwrap();
        let blit = order
            .iter()
            .position(|name| *name == "forward.present-blit")
            .unwrap();
        let present = order
            .iter()
            .position(|name| *name == "forward.present-transition")
            .unwrap();
        assert!(color < blit && blit < present);
    }
}

#[test]
fn forward_pipeline_hdr_tonemap_resolves_ldr_after_forward_color() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        for present_blit in [false, true] {
            let config =
                ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                    .with_path(path)
                    .with_present_blit(present_blit)
                    .with_hdr_tonemap(true);
            let pipeline = ForwardPipeline::build(config).unwrap();
            let hdr_scene_color = pipeline
                .hdr_scene_color_resource()
                .expect("HDR variant must expose a half-float scene-color resource");
            let tonemap_pass = pipeline
                .tonemap_pass()
                .expect("HDR variant must include the tonemap pass");
            let graph = pipeline.graph();
            let forward = graph.pass(pipeline.forward_pass()).unwrap();
            assert!(
                forward.writes.contains(&hdr_scene_color),
                "forward color must write the HDR scene color"
            );
            assert!(
                !forward.writes.contains(&pipeline.present_resource()),
                "forward color must not write the present target directly"
            );
            let tonemap = graph.pass(tonemap_pass).unwrap();
            assert_eq!(tonemap.name, "forward.tonemap");
            assert_eq!(tonemap.kind, PassKind::Graphics);
            assert!(tonemap.reads.contains(&hdr_scene_color));
            let ldr_target = if present_blit {
                let scene_color = pipeline
                    .scene_color_resource()
                    .expect("present blit must sample the LDR resolve target");
                assert_ne!(scene_color, hdr_scene_color);
                let blit = graph
                    .pass(pipeline.present_blit_pass().unwrap())
                    .expect("present blit pass must exist");
                assert!(blit.reads.contains(&scene_color));
                assert!(blit.writes.contains(&pipeline.present_resource()));
                scene_color
            } else {
                pipeline.present_resource()
            };
            assert!(tonemap.writes.contains(&ldr_target));

            let viewport = ViewportExtent {
                width: 32,
                height: 18,
            };
            let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
            assert_eq!(
                resolution.resource_format(hdr_scene_color),
                Some(TextureFormat::Rgba16Float)
            );
            if present_blit {
                assert_eq!(
                    resolution.resource_format(ldr_target),
                    Some(TextureFormat::Bgra8Unorm)
                );
            }
            let order: Vec<_> = plan
                .passes()
                .iter()
                .map(|pass| graph.pass(*pass).unwrap().name.as_str())
                .collect();
            let color = order
                .iter()
                .position(|name| *name == "forward.color")
                .unwrap();
            let tonemap_pos = order
                .iter()
                .position(|name| *name == "forward.tonemap")
                .unwrap();
            let present_pos = order
                .iter()
                .position(|name| *name == "forward.present-transition")
                .unwrap();
            assert!(color < tonemap_pos && tonemap_pos < present_pos);
            if present_blit {
                let blit_pos = order
                    .iter()
                    .position(|name| *name == "forward.present-blit")
                    .unwrap();
                assert!(tonemap_pos < blit_pos && blit_pos < present_pos);
            }
        }
    }
}

#[test]
fn forward_pipeline_ldr_paths_skip_hdr_targets_and_tonemap_pass() {
    for color_pipeline in [ColorPipeline::LdrTonemapped, ColorPipeline::LdrDirect] {
        for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
            for present_blit in [false, true] {
                for fxaa in [false, true] {
                    let config = ForwardPipelineConfig::new(
                        TextureFormat::Bgra8UnormSrgb,
                        TextureFormat::D32Float,
                    )
                    .with_path(path)
                    .with_present_blit(present_blit)
                    .with_fxaa(fxaa)
                    .with_color_pipeline(color_pipeline);
                    let pipeline = ForwardPipeline::build(config).unwrap();
                    assert_eq!(pipeline.color_pipeline(), color_pipeline);
                    assert!(
                        pipeline.hdr_scene_color_resource().is_none(),
                        "{color_pipeline:?} must not allocate an HDR scene target"
                    );
                    assert!(
                        pipeline.tonemap_pass().is_none(),
                        "{color_pipeline:?} must not include a tonemap pass"
                    );
                    let graph = pipeline.graph();
                    let color_target = pipeline
                        .scene_color_resource()
                        .unwrap_or(pipeline.present_resource());
                    let forward = graph.pass(pipeline.forward_pass()).unwrap();
                    assert!(
                        forward.writes.contains(&color_target),
                        "forward color must write the LDR target directly"
                    );
                    if !present_blit && !fxaa {
                        assert!(
                            forward.writes.contains(&pipeline.present_resource()),
                            "without post-process passes the forward pass writes the present target"
                        );
                    }

                    let viewport = ViewportExtent {
                        width: 32,
                        height: 18,
                    };
                    let (plan, resolution) =
                        pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
                    assert_eq!(
                        resolution.resource_format(color_target),
                        Some(TextureFormat::Bgra8UnormSrgb)
                    );
                    let order: Vec<_> = plan
                        .passes()
                        .iter()
                        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
                        .collect();
                    let color = order
                        .iter()
                        .position(|name| *name == "forward.color")
                        .unwrap();
                    let present = order
                        .iter()
                        .position(|name| *name == "forward.present-transition")
                        .unwrap();
                    assert!(color < present);
                    if fxaa {
                        let fxaa_position = order
                            .iter()
                            .position(|name| *name == "forward.fxaa")
                            .unwrap();
                        assert!(color < fxaa_position && fxaa_position < present);
                    }
                    if present_blit {
                        let blit = order
                            .iter()
                            .position(|name| *name == "forward.present-blit")
                            .unwrap();
                        assert!(color < blit && blit < present);
                    }
                }
            }
        }
    }
}

#[test]
fn forward_pipeline_fxaa_runs_on_ldr_scene_color_before_present() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        for hdr_tonemap in [false, true] {
            for present_blit in [false, true] {
                let config =
                    ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                        .with_path(path)
                        .with_hdr_tonemap(hdr_tonemap)
                        .with_present_blit(present_blit)
                        .with_fxaa(true);
                let pipeline = ForwardPipeline::build(config).unwrap();
                let graph = pipeline.graph();
                let fxaa_pass = pipeline
                    .fxaa_pass()
                    .expect("fxaa variant must include the fxaa pass");
                let ldr_scene_color = pipeline
                    .scene_color_resource()
                    .expect("fxaa must read an internal LDR scene color");
                let fxaa_target = if present_blit {
                    let target = pipeline
                        .fxaa_color_resource()
                        .expect("fxaa with present blit must expose its own target");
                    let blit = graph.pass(pipeline.present_blit_pass().unwrap()).unwrap();
                    assert!(blit.reads.contains(&target));
                    assert!(blit.writes.contains(&pipeline.present_resource()));
                    target
                } else {
                    assert!(pipeline.fxaa_color_resource().is_none());
                    pipeline.present_resource()
                };
                let fxaa = graph.pass(fxaa_pass).unwrap();
                assert_eq!(fxaa.name, "forward.fxaa");
                assert_eq!(fxaa.kind, PassKind::Graphics);
                assert!(fxaa.reads.contains(&ldr_scene_color));
                assert!(fxaa.writes.contains(&fxaa_target));
                if hdr_tonemap {
                    let tonemap = graph.pass(pipeline.tonemap_pass().unwrap()).unwrap();
                    assert!(tonemap.writes.contains(&ldr_scene_color));
                } else {
                    let forward = graph.pass(pipeline.forward_pass()).unwrap();
                    assert!(forward.writes.contains(&ldr_scene_color));
                }

                let viewport = ViewportExtent {
                    width: 32,
                    height: 18,
                };
                let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
                assert_eq!(
                    resolution.resource_format(ldr_scene_color),
                    Some(TextureFormat::Bgra8Unorm)
                );
                match resolution.resource_size(ldr_scene_color) {
                    Some(ResourceSize::TextureExtent(extent)) => {
                        assert_eq!((extent.width, extent.height), (32, 18));
                    }
                    other => panic!("unexpected LDR scene-color size: {other:?}"),
                }
                let order: Vec<_> = plan
                    .passes()
                    .iter()
                    .map(|pass| graph.pass(*pass).unwrap().name.as_str())
                    .collect();
                let color = order
                    .iter()
                    .position(|name| *name == "forward.color")
                    .unwrap();
                let fxaa_pos = order
                    .iter()
                    .position(|name| *name == "forward.fxaa")
                    .unwrap();
                let present = order
                    .iter()
                    .position(|name| *name == "forward.present-transition")
                    .unwrap();
                assert!(color < fxaa_pos && fxaa_pos < present);
                if hdr_tonemap {
                    let tonemap = order
                        .iter()
                        .position(|name| *name == "forward.tonemap")
                        .unwrap();
                    assert!(color < tonemap && tonemap < fxaa_pos);
                }
                if present_blit {
                    let blit = order
                        .iter()
                        .position(|name| *name == "forward.present-blit")
                        .unwrap();
                    assert!(fxaa_pos < blit && blit < present);
                }
            }
        }
        let without_fxaa =
            ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                .with_path(path);
        let pipeline = ForwardPipeline::build(without_fxaa).unwrap();
        assert!(pipeline.fxaa_pass().is_none());
        assert!(pipeline.fxaa_color_resource().is_none());
        assert!(pipeline.scene_color_resource().is_none());
        assert_eq!(
            pipeline.graph().pass_count(),
            if path == ForwardPath::SinglePass {
                2
            } else {
                3
            }
        );
    }
}

#[test]
fn forward_pipeline_sky_clears_scene_color_before_forward_color() {
    for color_pipeline in [
        ColorPipeline::Hdr,
        ColorPipeline::LdrTonemapped,
        ColorPipeline::LdrDirect,
    ] {
        for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
            for (present_blit, fxaa) in [(false, false), (true, false), (true, true), (false, true)]
            {
                let config =
                    ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                        .with_path(path)
                        .with_present_blit(present_blit)
                        .with_fxaa(fxaa)
                        .with_color_pipeline(color_pipeline)
                        .with_sky(true);
                let pipeline = ForwardPipeline::build(config).unwrap();
                let graph = pipeline.graph();
                let sky_pass = pipeline.sky_pass().expect("sky pass must exist");
                let sky = graph.pass(sky_pass).unwrap();
                assert_eq!(sky.name, "forward.sky");
                assert_eq!(sky.kind, PassKind::Graphics);
                let target = if color_pipeline == ColorPipeline::Hdr {
                    pipeline
                        .hdr_scene_color_resource()
                        .expect("HDR sky writes the HDR scene color")
                } else {
                    pipeline
                        .scene_color_resource()
                        .unwrap_or(pipeline.present_resource())
                };
                assert!(sky.writes.contains(&target));
                match sky.write_access(target) {
                    Some(ResourceAccess::ColorAttachmentWrite { load, store }) => {
                        assert_eq!(load, AttachmentLoadOp::Clear);
                        assert_eq!(store, AttachmentStoreOp::Store);
                    }
                    other => panic!("unexpected sky write access: {other:?}"),
                }
                let forward = graph.pass(pipeline.forward_pass()).unwrap();
                match forward.write_access(target) {
                    Some(ResourceAccess::ColorAttachmentWrite { load, .. }) => {
                        assert_eq!(
                            load,
                            AttachmentLoadOp::Load,
                            "forward color must load the sky result"
                        );
                    }
                    other => panic!("unexpected forward write access: {other:?}"),
                }
                if color_pipeline != ColorPipeline::Hdr {
                    assert!(pipeline.hdr_scene_color_resource().is_none());
                    assert!(pipeline.tonemap_pass().is_none());
                }

                let viewport = ViewportExtent {
                    width: 32,
                    height: 18,
                };
                let (plan, _) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
                let order: Vec<_> = plan
                    .passes()
                    .iter()
                    .map(|pass| graph.pass(*pass).unwrap().name.as_str())
                    .collect();
                let sky_pos = order
                    .iter()
                    .position(|name| *name == "forward.sky")
                    .unwrap();
                let color_pos = order
                    .iter()
                    .position(|name| *name == "forward.color")
                    .unwrap();
                assert!(
                    sky_pos < color_pos,
                    "sky must run before forward color ({color_pipeline:?}, {path:?})"
                );
            }
        }
    }
}

#[test]
fn forward_pipeline_without_sky_keeps_forward_color_clear() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(pipeline.sky_pass().is_none());
        let graph = pipeline.graph();
        let forward = graph.pass(pipeline.forward_pass()).unwrap();
        match forward.write_access(pipeline.present_resource()) {
            Some(ResourceAccess::ColorAttachmentWrite { load, .. }) => {
                assert_eq!(load, AttachmentLoadOp::Clear);
            }
            other => panic!("unexpected forward write access: {other:?}"),
        }
        assert_eq!(
            graph.pass_count(),
            if path == ForwardPath::SinglePass {
                2
            } else {
                3
            }
        );
    }
}

#[test]
fn forward_pipeline_cloud_shadow_runs_between_shadow_and_forward() {
    for color_pipeline in [
        ColorPipeline::Hdr,
        ColorPipeline::LdrTonemapped,
        ColorPipeline::LdrDirect,
    ] {
        for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
            let config =
                ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
                    .with_path(path)
                    .with_color_pipeline(color_pipeline)
                    .with_directional_shadow(true)
                    .with_sky(true)
                    .with_clouds(true);
            let pipeline = ForwardPipeline::build(config).unwrap();
            let graph = pipeline.graph();
            let cloud_pass_id = pipeline
                .cloud_shadow_pass()
                .expect("cloud shadow pass must exist");
            let cloud_pass = graph.pass(cloud_pass_id).unwrap();
            assert_eq!(cloud_pass.name, "forward.cloud-shadow");
            assert_eq!(cloud_pass.kind, PassKind::Graphics);
            let resource = pipeline
                .cloud_shadow_resource()
                .expect("cloud shadow resource must exist");
            match cloud_pass.write_access(resource) {
                Some(ResourceAccess::ColorAttachmentWrite { load, store }) => {
                    assert_eq!(load, AttachmentLoadOp::Clear);
                    assert_eq!(store, AttachmentStoreOp::Store);
                }
                other => panic!("unexpected cloud shadow write access: {other:?}"),
            }
            let forward = graph.pass(pipeline.forward_pass()).unwrap();
            assert_eq!(
                forward.read_access(resource),
                Some(ResourceAccess::SampledRead),
                "forward color must sample the cloud shadow map"
            );

            let viewport = ViewportExtent {
                width: 32,
                height: 18,
            };
            let (plan, _) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
            let order: Vec<_> = plan
                .passes()
                .iter()
                .map(|pass| graph.pass(*pass).unwrap().name.as_str())
                .collect();
            let cloud_pos = order
                .iter()
                .position(|name| *name == "forward.cloud-shadow")
                .unwrap();
            let shadow_pos = order
                .iter()
                .position(|name| *name == "forward.shadow")
                .unwrap();
            let color_pos = order
                .iter()
                .position(|name| *name == "forward.color")
                .unwrap();
            assert!(
                shadow_pos < cloud_pos && cloud_pos < color_pos,
                "cloud shadow must run after the CSM pass and before forward color ({color_pipeline:?}, {path:?}): {order:?}"
            );
        }
    }
}

#[test]
fn forward_pipeline_without_clouds_keeps_the_pre_cloud_topology() {
    for path in [ForwardPath::SinglePass, ForwardPath::DepthPrepass] {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_path(path)
            .with_sky(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(pipeline.cloud_shadow_pass().is_none());
        assert!(pipeline.cloud_shadow_resource().is_none());
        let graph = pipeline.graph();
        assert_eq!(
            graph.pass_count(),
            if path == ForwardPath::SinglePass {
                3
            } else {
                4
            }
        );
        let order: Vec<_> = {
            let viewport = ViewportExtent {
                width: 32,
                height: 18,
            };
            let (plan, _) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
            plan.passes()
                .iter()
                .map(|pass| graph.pass(*pass).unwrap().name.clone())
                .collect()
        };
        assert!(
            !order.iter().any(|name| name == "forward.cloud-shadow"),
            "cloud-free topology must stay identical to the pre-cloud pipeline"
        );
    }
}

#[test]
fn forward_pipeline_ssao_runs_between_depth_prepass_and_forward_color() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_ssao(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(pipeline.ssao_enabled());
    let graph = pipeline.graph();
    let ssao_pass = pipeline.ssao_pass().expect("ssao generation pass");
    let blur_pass = pipeline.ssao_blur_pass().expect("ssao blur pass");
    let raw = pipeline.ssao_raw_resource().expect("raw AO target");
    let ao = pipeline.ssao_resource().expect("blurred AO target");

    let generation = graph.pass(ssao_pass).unwrap();
    assert_eq!(generation.name, "forward.ssao");
    assert_eq!(generation.kind, PassKind::Graphics);
    assert_eq!(
        generation.read_access(pipeline.depth_resource()),
        Some(ResourceAccess::SampledRead),
        "the generation pass must sample prepass depth"
    );
    match generation.write_access(raw) {
        Some(ResourceAccess::ColorAttachmentWrite { load, .. }) => {
            assert_eq!(load, AttachmentLoadOp::Clear);
        }
        other => panic!("unexpected raw AO write access: {other:?}"),
    }

    let blur = graph.pass(blur_pass).unwrap();
    assert_eq!(blur.name, "forward.ssao-blur");
    assert_eq!(
        blur.read_access(raw),
        Some(ResourceAccess::SampledRead),
        "the blur pass must sample the raw AO result"
    );
    assert_eq!(
        blur.read_access(pipeline.depth_resource()),
        Some(ResourceAccess::SampledRead),
        "the depth-aware blur must sample prepass depth"
    );
    assert!(blur.writes.contains(&ao));

    let forward = graph.pass(pipeline.forward_pass()).unwrap();
    assert_eq!(
        forward.read_access(ao),
        Some(ResourceAccess::SampledRead),
        "forward color must sample the blurred AO target"
    );

    let viewport = ViewportExtent {
        width: 128,
        height: 72,
    };
    let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
    assert_eq!(
        resolution.resource_format(raw),
        Some(TextureFormat::R8Unorm)
    );
    assert_eq!(resolution.resource_format(ao), Some(TextureFormat::R8Unorm));
    for resource in [raw, ao] {
        match resolution.resource_size(resource) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!((extent.width, extent.height), (64, 36));
            }
            other => panic!("unexpected SSAO target size: {other:?}"),
        }
    }
    let order: Vec<_> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let prepass = order
        .iter()
        .position(|name| *name == "forward.depth-prepass")
        .unwrap();
    let generation = order
        .iter()
        .position(|name| *name == "forward.ssao")
        .unwrap();
    let blur = order
        .iter()
        .position(|name| *name == "forward.ssao-blur")
        .unwrap();
    let color = order
        .iter()
        .position(|name| *name == "forward.color")
        .unwrap();
    assert!(
        prepass < generation && generation < blur && blur < color,
        "SSAO must run between the depth prepass and forward color: {order:?}"
    );
}

#[test]
fn forward_pipeline_ssao_is_dropped_on_the_single_pass_path() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::SinglePass)
        .with_ssao(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(
        !pipeline.ssao_enabled(),
        "SinglePass cannot sample prepass depth and must drop SSAO"
    );
    assert!(pipeline.ssao_pass().is_none());
    assert!(pipeline.ssao_blur_pass().is_none());
    assert!(pipeline.ssao_raw_resource().is_none());
    assert!(pipeline.ssao_resource().is_none());
    assert_eq!(pipeline.graph().pass_count(), 2);
}

#[test]
fn forward_pipeline_without_ssao_keeps_the_pre_ssao_topology() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(!pipeline.ssao_enabled());
    let graph = pipeline.graph();
    assert_eq!(graph.pass_count(), 3);
    let (plan, _) = pipeline
        .compile(
            ViewportExtent {
                width: 32,
                height: 18,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    assert!(
        plan.passes().iter().all(|pass| {
            let name = graph.pass(*pass).unwrap().name.as_str();
            name != "forward.ssao" && name != "forward.ssao-blur"
        }),
        "disabled SSAO must not add passes"
    );
}

#[test]
fn forward_pipeline_bloom_runs_after_color_and_before_tonemap() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr)
        .with_bloom(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(pipeline.bloom_enabled());
    let graph = pipeline.graph();
    let prefilter = pipeline.bloom_prefilter_pass().expect("bloom prefilter");
    let downs = pipeline.bloom_down_passes();
    let ups = pipeline.bloom_up_passes();
    let composite = pipeline.bloom_composite_pass().expect("bloom composite");
    let mips = pipeline.bloom_mip_resources();
    let up_resources = pipeline.bloom_up_resources();
    let hdr = pipeline
        .hdr_scene_color_resource()
        .expect("HDR scene color");

    assert_eq!(
        graph.pass(prefilter).unwrap().name,
        "forward.bloom-prefilter"
    );
    assert_eq!(
        graph.pass(prefilter).unwrap().read_access(hdr),
        Some(ResourceAccess::SampledRead)
    );
    assert_eq!(
        graph
            .pass(downs[0].unwrap())
            .unwrap()
            .read_access(mips[0].unwrap()),
        Some(ResourceAccess::SampledRead)
    );
    assert_eq!(
        graph
            .pass(ups[0].unwrap())
            .unwrap()
            .read_access(mips[2].unwrap()),
        Some(ResourceAccess::SampledRead)
    );
    assert_eq!(
        graph
            .pass(ups[1].unwrap())
            .unwrap()
            .read_access(up_resources[0].unwrap()),
        Some(ResourceAccess::SampledRead)
    );
    assert_eq!(
        graph.pass(composite).unwrap().read_access(hdr),
        Some(ResourceAccess::SampledRead)
    );

    let tonemap = graph.pass(pipeline.tonemap_pass().unwrap()).unwrap();
    assert_eq!(
        tonemap.read_access(pipeline.bloom_composite_resource().unwrap()),
        Some(ResourceAccess::SampledRead),
        "tonemap must read the bloom composite instead of raw HDR color"
    );

    let extent = ViewportExtent {
        width: 128,
        height: 72,
    };
    let (plan, resolution) = pipeline.compile(extent, &DeviceCaps::null()).unwrap();
    let bloom_targets: [(ResourceId, (u32, u32)); 6] = [
        (mips[0].unwrap(), (64, 36)),
        (mips[1].unwrap(), (32, 18)),
        (mips[2].unwrap(), (16, 9)),
        (up_resources[0].unwrap(), (32, 18)),
        (up_resources[1].unwrap(), (64, 36)),
        (pipeline.bloom_composite_resource().unwrap(), (128, 72)),
    ];
    for (resource, expected) in bloom_targets {
        assert_eq!(
            resolution.resource_format(resource),
            Some(TextureFormat::Rgba16Float)
        );
        match resolution.resource_size(resource) {
            Some(ResourceSize::TextureExtent(size)) => {
                assert_eq!((size.width, size.height), expected);
            }
            other => panic!("unexpected bloom target size: {other:?}"),
        }
    }
    let order: Vec<_> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let color = order
        .iter()
        .position(|name| *name == "forward.color")
        .unwrap();
    let bloom = order
        .iter()
        .position(|name| *name == "forward.bloom-prefilter")
        .unwrap();
    let tonemap_index = order
        .iter()
        .position(|name| *name == "forward.tonemap")
        .unwrap();
    assert!(
        color < bloom && bloom < tonemap_index,
        "bloom must sit between forward color and tonemap: {order:?}"
    );
}

#[test]
fn forward_pipeline_drops_bloom_on_ldr_paths() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::LdrTonemapped)
        .with_bloom(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(!pipeline.bloom_enabled());
    assert!(pipeline.bloom_prefilter_pass().is_none());
    assert!(pipeline.bloom_composite_resource().is_none());
    assert!(pipeline.bloom_down_passes().iter().all(Option::is_none));
}

#[test]
fn forward_pipeline_without_bloom_keeps_the_pre_bloom_topology() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(!pipeline.bloom_enabled());
    let graph = pipeline.graph();
    let tonemap = graph.pass(pipeline.tonemap_pass().unwrap()).unwrap();
    assert_eq!(
        tonemap.read_access(pipeline.hdr_scene_color_resource().unwrap()),
        Some(ResourceAccess::SampledRead)
    );
    let (plan, _) = pipeline
        .compile(
            ViewportExtent {
                width: 128,
                height: 72,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    assert!(
        plan.passes()
            .iter()
            .all(|pass| { !graph.pass(*pass).unwrap().name.starts_with("forward.bloom") })
    );
}

#[test]
fn forward_pipeline_point_shadows_render_before_forward_color() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr)
        .with_point_shadows(true, 4, 128);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(pipeline.point_shadows_enabled());
    let graph = pipeline.graph();
    let pass = pipeline.point_shadow_pass().expect("point shadow pass");
    let atlas = pipeline
        .point_shadow_atlas_resource()
        .expect("point shadow atlas");
    assert_eq!(graph.pass(pass).unwrap().name, "forward.point-shadow");
    assert_eq!(
        graph.pass(pass).unwrap().write_access(atlas),
        Some(ResourceAccess::DepthStencilAttachmentWrite {
            load: AttachmentLoadOp::Clear,
            store: AttachmentStoreOp::Store,
        })
    );
    assert_eq!(
        graph
            .pass(pipeline.forward_pass())
            .unwrap()
            .read_access(atlas),
        Some(ResourceAccess::SampledRead),
        "forward color must sample the point shadow atlas"
    );
    let (plan, resolution) = pipeline
        .compile(
            ViewportExtent {
                width: 128,
                height: 72,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    assert_eq!(
        resolution.resource_format(atlas),
        Some(TextureFormat::D32Float)
    );
    match resolution.resource_size(atlas) {
        Some(ResourceSize::TextureExtent(size)) => {
            assert_eq!((size.width, size.height), (384, 1024));
        }
        other => panic!("unexpected point shadow atlas size: {other:?}"),
    }
    let order: Vec<_> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let shadow = order
        .iter()
        .position(|name| *name == "forward.point-shadow")
        .unwrap();
    let color = order
        .iter()
        .position(|name| *name == "forward.color")
        .unwrap();
    assert!(
        shadow < color,
        "point shadows must render before forward color: {order:?}"
    );
}

#[test]
fn forward_pipeline_clamps_point_shadow_settings() {
    let high = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_point_shadows(true, 9, 512);
    let pipeline = ForwardPipeline::build(high).unwrap();
    let atlas = pipeline.point_shadow_atlas_resource().unwrap();
    let (_, resolution) = pipeline
        .compile(
            ViewportExtent {
                width: 64,
                height: 64,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    match resolution.resource_size(atlas) {
        Some(ResourceSize::TextureExtent(size)) => {
            assert_eq!((size.width, size.height), (768, 2048));
        }
        other => panic!("unexpected point shadow atlas size: {other:?}"),
    }

    let low = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_point_shadows(true, 0, 64);
    let pipeline = ForwardPipeline::build(low).unwrap();
    let atlas = pipeline.point_shadow_atlas_resource().unwrap();
    let (_, resolution) = pipeline
        .compile(
            ViewportExtent {
                width: 64,
                height: 64,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    match resolution.resource_size(atlas) {
        Some(ResourceSize::TextureExtent(size)) => {
            assert_eq!((size.width, size.height), (384, 256));
        }
        other => panic!("unexpected point shadow atlas size: {other:?}"),
    }
}

#[test]
fn forward_pipeline_without_point_shadows_keeps_the_previous_topology() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(!pipeline.point_shadows_enabled());
    assert!(pipeline.point_shadow_pass().is_none());
    assert!(pipeline.point_shadow_atlas_resource().is_none());
    let graph = pipeline.graph();
    let (plan, _) = pipeline
        .compile(
            ViewportExtent {
                width: 128,
                height: 72,
            },
            &DeviceCaps::null(),
        )
        .unwrap();
    assert!(plan.passes().iter().all(|pass| {
        !graph
            .pass(*pass)
            .unwrap()
            .name
            .starts_with("forward.point-shadow")
    }));
}

#[test]
fn forward_pipeline_rejects_invalid_format_contracts() {
    let bad_color = ForwardPipelineConfig::new(TextureFormat::D32Float, TextureFormat::D32Float);
    assert!(ForwardPipeline::build(bad_color).is_err());
    let bad_depth =
        ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::Rgba8Unorm);
    assert!(ForwardPipeline::build(bad_depth).is_err());
    assert!(
        ForwardPipeline::build(ForwardPipelineConfig::for_quality(
            TextureFormat::Bgra8Unorm,
            TextureFormat::D32Float,
            ForwardQuality::Low,
        ))
        .is_ok()
    );
}

#[test]
fn forward_pipeline_taa_orders_motion_and_resolve_between_depth_and_tonemap() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr)
        .with_taa(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(pipeline.taa_enabled());
    assert!(pipeline.config().taa);
    let motion_pass = pipeline.motion_vector_pass().expect("motion prepass");
    let motion_resource = pipeline.motion_vector_resource().expect("motion target");
    let taa_pass = pipeline.taa_pass().expect("TAA pass");
    let history = pipeline.taa_history_resource().expect("TAA history");
    let output = pipeline.taa_output_resource().expect("TAA output");
    let hdr = pipeline
        .hdr_scene_color_resource()
        .expect("HDR scene color");

    let graph = pipeline.graph();
    let viewport = ViewportExtent {
        width: 320,
        height: 180,
    };
    let caps = DeviceCaps::null();
    let (plan, resolution) = pipeline.compile(viewport, &caps).unwrap();
    let order: Vec<&str> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let position = |name: &str| {
        order
            .iter()
            .position(|candidate| *candidate == name)
            .unwrap_or_else(|| panic!("pass {name} missing from {order:?}"))
    };
    assert!(position("forward.depth-prepass") < position("forward.motion-vectors"));
    assert!(position("forward.motion-vectors") < position("forward.color"));
    assert!(position("forward.color") < position("forward.taa"));
    assert!(position("forward.taa") < position("forward.tonemap"));

    let motion = graph.pass(motion_pass).unwrap();
    assert_eq!(
        motion.writes,
        vec![motion_resource, pipeline.depth_resource()]
    );
    let taa = graph.pass(taa_pass).unwrap();
    assert!(taa.reads.contains(&hdr));
    assert!(taa.reads.contains(&motion_resource));
    assert!(taa.reads.contains(&history));
    assert_eq!(taa.writes, vec![output]);
    let tonemap = graph
        .pass(pipeline.tonemap_pass().expect("HDR tonemap"))
        .unwrap();
    assert!(tonemap.reads.contains(&output));
    assert!(!tonemap.reads.contains(&hdr));

    assert_eq!(
        resolution.resource_format(motion_resource),
        Some(TextureFormat::Rg16Float)
    );
    assert_eq!(
        resolution.resource_format(history),
        Some(TextureFormat::Rgba16Float)
    );
    assert_eq!(
        resolution.resource_format(output),
        Some(TextureFormat::Rgba16Float)
    );
    for resource in [motion_resource, history, output] {
        match resolution.resource_size(resource) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!((extent.width, extent.height), (320, 180));
            }
            other => panic!("unexpected temporal resource size: {other:?}"),
        }
    }
}

#[test]
fn forward_pipeline_drops_taa_on_single_pass_and_ldr_paths() {
    for config in [
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_color_pipeline(ColorPipeline::Hdr)
            .with_taa(true),
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_color_pipeline(ColorPipeline::LdrTonemapped)
            .with_taa(true),
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_color_pipeline(ColorPipeline::LdrDirect)
            .with_taa(true),
    ] {
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(!pipeline.config().taa);
        assert!(!pipeline.taa_enabled());
        assert!(pipeline.motion_vector_pass().is_none());
        assert!(pipeline.motion_vector_resource().is_none());
        assert!(pipeline.taa_pass().is_none());
        assert!(pipeline.taa_history_resource().is_none());
        assert!(pipeline.taa_output_resource().is_none());
        let graph = pipeline.graph();
        assert!(graph.pass_id("forward.motion-vectors").is_none());
        assert!(graph.pass_id("forward.taa").is_none());
    }
}

#[test]
fn forward_pipeline_volumetric_clouds_insert_march_and_composite_after_color() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr)
        .with_sky(true)
        .with_clouds(true)
        .with_volumetric_clouds(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert!(pipeline.volumetric_clouds_enabled());
    let march = pipeline.cloud_march_pass().expect("cloud march pass");
    let composite = pipeline
        .cloud_composite_pass()
        .expect("cloud composite pass");
    let history = pipeline.cloud_history_resource().expect("cloud history");
    let output = pipeline.cloud_output_resource().expect("cloud output");
    let depth = pipeline.depth_resource();
    let hdr = pipeline
        .hdr_scene_color_resource()
        .expect("HDR scene color");

    let graph = pipeline.graph();
    let forward = graph.pass(pipeline.forward_pass()).unwrap();
    match forward.write_access(depth) {
        Some(ResourceAccess::DepthStencilAttachmentWrite { load, store }) => {
            assert_eq!(load, AttachmentLoadOp::Load);
            assert_eq!(
                store,
                AttachmentStoreOp::Store,
                "forward color must preserve depth for cloud marching"
            );
        }
        other => panic!("unexpected forward depth write access: {other:?}"),
    }
    let march_pass = graph.pass(march).unwrap();
    assert_eq!(march_pass.name, "forward.cloud-march");
    assert_eq!(march_pass.kind, PassKind::Graphics);
    assert!(march_pass.reads.contains(&depth));
    assert!(march_pass.reads.contains(&history));
    assert_eq!(march_pass.writes, vec![output]);
    let composite_pass = graph.pass(composite).unwrap();
    assert_eq!(composite_pass.name, "forward.cloud-composite");
    assert!(composite_pass.reads.contains(&output));
    assert!(composite_pass.reads.contains(&depth));
    match composite_pass.write_access(hdr) {
        Some(ResourceAccess::ColorAttachmentWrite { load, store }) => {
            assert_eq!(load, AttachmentLoadOp::Load);
            assert_eq!(store, AttachmentStoreOp::Store);
        }
        other => panic!("unexpected cloud composite write access: {other:?}"),
    }

    let viewport = ViewportExtent {
        width: 320,
        height: 180,
    };
    let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
    let order: Vec<&str> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let position = |name: &str| {
        order
            .iter()
            .position(|candidate| *candidate == name)
            .unwrap_or_else(|| panic!("pass {name} missing from {order:?}"))
    };
    assert!(position("forward.color") < position("forward.cloud-march"));
    assert!(position("forward.cloud-march") < position("forward.cloud-composite"));
    assert!(position("forward.cloud-composite") < position("forward.tonemap"));
    for resource in [history, output] {
        assert_eq!(
            resolution.resource_format(resource),
            Some(TextureFormat::Rgba16Float)
        );
        match resolution.resource_size(resource) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!((extent.width, extent.height), (160, 90));
            }
            other => panic!("unexpected cloud temporal resource size: {other:?}"),
        }
    }
}

#[test]
fn forward_pipeline_drops_volumetric_clouds_without_hdr_or_clouds() {
    for config in [
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_color_pipeline(ColorPipeline::LdrTonemapped)
            .with_sky(true)
            .with_clouds(true)
            .with_volumetric_clouds(true),
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_color_pipeline(ColorPipeline::Hdr)
            .with_sky(true)
            .with_clouds(true)
            .with_volumetric_clouds(true),
        ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_color_pipeline(ColorPipeline::Hdr)
            .with_sky(true)
            .with_volumetric_clouds(true),
    ] {
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(!pipeline.volumetric_clouds_enabled());
        assert!(pipeline.cloud_march_pass().is_none());
        assert!(pipeline.cloud_composite_pass().is_none());
        assert!(pipeline.cloud_history_resource().is_none());
        assert!(pipeline.cloud_output_resource().is_none());
        let graph = pipeline.graph();
        assert!(graph.pass_id("forward.cloud-march").is_none());
        assert!(graph.pass_id("forward.cloud-composite").is_none());
    }
}

#[test]
fn cloud_parameters_defaults_are_stable_and_normalize() {
    let defaults = CloudParameters::default();
    assert_eq!(defaults, defaults.normalized());
    assert!(defaults.coverage > 0.0 && defaults.coverage <= 1.0);
    assert!(defaults.extinction > 0.0);
    assert!(defaults.march_steps >= 8 && defaults.march_steps <= 128);
    assert!(defaults.light_steps >= 1 && defaults.light_steps <= 16);
    assert!(defaults.shadow_enabled);
    let clamped = CloudParameters {
        coverage: 4.0,
        thickness: -10.0,
        march_steps: 1,
        light_steps: 99,
        history_weight: 2.0,
        forward_scattering: 5.0,
        wind: [f32::NAN, 1000.0],
        ..CloudParameters::default()
    }
    .normalized();
    assert_eq!(clamped.coverage, 1.0);
    assert_eq!(clamped.thickness, 1.0);
    assert_eq!(clamped.march_steps, 8);
    assert_eq!(clamped.light_steps, 16);
    assert_eq!(clamped.history_weight, 0.99);
    assert_eq!(clamped.forward_scattering, 0.95);
    assert_eq!(clamped.wind, [CloudParameters::default().wind[0], 256.0]);
}

#[test]
fn forward_pipeline_taa_feeds_bloom_and_tonemap_from_taa_output() {
    let config = ForwardPipelineConfig::new(TextureFormat::Bgra8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_color_pipeline(ColorPipeline::Hdr)
        .with_taa(true)
        .with_bloom(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    let graph = pipeline.graph();
    let viewport = ViewportExtent {
        width: 160,
        height: 90,
    };
    let (plan, _) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
    let order: Vec<&str> = plan
        .passes()
        .iter()
        .map(|pass| graph.pass(*pass).unwrap().name.as_str())
        .collect();
    let position = |name: &str| {
        order
            .iter()
            .position(|candidate| *candidate == name)
            .unwrap()
    };
    assert!(position("forward.taa") < position("forward.bloom-prefilter"));
    assert!(position("forward.bloom-composite") < position("forward.tonemap"));
    let output = pipeline.taa_output_resource().unwrap();
    let prefilter = graph
        .pass(pipeline.bloom_prefilter_pass().unwrap())
        .unwrap();
    assert!(prefilter.reads.contains(&output));
    let composite = graph
        .pass(pipeline.bloom_composite_pass().unwrap())
        .unwrap();
    assert!(composite.reads.contains(&output));
}

#[test]
fn forward_pipeline_csm_settings_drive_shadow_atlas_extent() {
    for (cascade_count, map_resolution, expected_width) in
        [(2u32, 1024u32, 2048u32), (3, 2048, 6144), (4, 2048, 8192)]
    {
        let config = ForwardPipelineConfig::new(TextureFormat::Bgra8Unorm, TextureFormat::D32Float)
            .with_directional_shadow(true)
            .with_csm_settings(resonate_render::pipeline::CsmSettings {
                cascade_count,
                map_resolution,
                ..resonate_render::pipeline::CsmSettings::default()
            });
        let pipeline = ForwardPipeline::build(config).unwrap();
        let shadow = pipeline.shadow_map_resource().expect("shadow atlas");
        let graph = pipeline.graph();
        let viewport = ViewportExtent {
            width: 64,
            height: 64,
        };
        let (plan, resolution) = pipeline.compile(viewport, &DeviceCaps::null()).unwrap();
        assert!(plan.passes().contains(&pipeline.shadow_pass().unwrap()));
        match resolution.resource_size(shadow) {
            Some(ResourceSize::TextureExtent(extent)) => {
                assert_eq!(extent.width, expected_width);
                assert_eq!(extent.height, map_resolution);
                assert_eq!(extent.depth, 1);
            }
            other => panic!("unexpected shadow atlas size: {other:?}"),
        }
        assert_eq!(
            resolution.resource_format(shadow),
            Some(TextureFormat::D32Float)
        );
        assert_eq!(
            graph.resource(shadow).unwrap().kind,
            resonate_render::graph::ResourceKind::Texture2D
        );
    }
}

#[test]
fn low_end_quality_defaults_keep_single_pass_without_taa_or_bloom() {
    let config = ForwardPipelineConfig::for_quality(
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::D32Float,
        ForwardQuality::Low,
    );
    assert_eq!(config.path, ForwardPath::SinglePass);
    assert!(!config.taa);
    assert!(!config.bloom);
    assert!(!config.fxaa);
    assert_eq!(config.csm.cascade_count, 2);
    assert_eq!(config.csm.map_resolution, 1024);
    let pipeline = ForwardPipeline::build(config).unwrap();
    assert_eq!(pipeline.path(), ForwardPath::SinglePass);
    assert!(!pipeline.taa_enabled());
    assert!(pipeline.depth_prepass_pass().is_none());
    assert!(pipeline.motion_vector_pass().is_none());
    assert!(pipeline.ssao_pass().is_none());
    assert!(pipeline.bloom_prefilter_pass().is_none());
}
