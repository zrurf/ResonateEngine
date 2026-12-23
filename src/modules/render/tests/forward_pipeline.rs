use std::collections::BTreeMap;

use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues, texture_state_for};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassKind, ResourceAccess, ResourceSize, ViewportExtent,
};
use resonate_render::pipeline::{
    ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig, ForwardQuality,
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
