use std::collections::BTreeMap;

use resonate_render::execution::{
    GpuResource, PassRecorder, RenderError, RenderExecutionError, RenderExecutor, RenderFrameCache,
    RenderQueues, texture_state_for,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceId, ResourceKind, ResourceLifetime, ResourceState, SizeExpr,
    ViewportExtent,
};
use resonate_rhi::{
    CommandListState, Device, DeviceDesc, Instance, MemoryKind, QueueKind, TextureDesc,
    TextureDimension, TextureFormat, TextureUsage,
};

fn make_device() -> Device {
    let instance = Instance::new(Default::default()).unwrap();
    instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap()
}

fn build_graph() -> (RenderGraph, ResourceId, ResourceId) {
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let external = graph
        .create_resource(
            ResourceDesc::new(
                "present.image",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::SampledRead),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
                .read_with(external, ResourceAccess::SampledRead)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    (graph, color, external)
}

fn external_texture(device: &Device) -> resonate_rhi::TextureHandle {
    device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::SampledRead),
        })
        .unwrap()
}

#[test]
fn frame_cache_reuses_objects_and_rebuilds_on_contract_or_binding_changes() {
    let device = make_device();
    let (graph, color, external) = build_graph();
    let plan = graph.compile().unwrap();
    let resolution_64 = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let external_a = external_texture(&device);
    let external_b = external_texture(&device);
    let mut bindings_a = BTreeMap::new();
    bindings_a.insert(external, GpuResource::Texture(external_a));
    let mut cache =
        RenderFrameCache::new(&device, &graph, &plan, &resolution_64, &bindings_a).unwrap();
    assert_eq!(cache.generation(), 1);
    assert_eq!(cache.resources().owned_count(), 1);
    assert_eq!(cache.resources().external_count(), 1);
    assert_eq!(cache.render_passes().len(), 1);
    assert_eq!(cache.framebuffers().len(), 1);
    assert_eq!(cache.texture_views().len(), 1);
    assert_eq!(cache.group_begin_info(0).unwrap().render_area.width, 64);
    let handle_v1 = cache.resources().get(color).unwrap().as_texture().unwrap();
    let view_v1 = cache.texture_views()[0];
    let framebuffer_v1 = cache.framebuffers()[0];
    let render_pass_v1 = cache.render_passes()[0];

    assert!(
        !cache
            .update(&device, &graph, &plan, &resolution_64, &bindings_a)
            .unwrap()
    );
    assert_eq!(cache.generation(), 1);
    assert_eq!(
        cache.resources().get(color).unwrap().as_texture().unwrap(),
        handle_v1
    );

    let resolution_128 = graph
        .resolve(ViewportExtent {
            width: 128,
            height: 128,
        })
        .unwrap();
    assert!(
        cache
            .update(&device, &graph, &plan, &resolution_128, &bindings_a)
            .unwrap()
    );
    assert_eq!(cache.generation(), 2);
    assert!(matches!(
        device.texture_desc(handle_v1),
        Err(resonate_rhi::RhiError::InvalidHandle("texture"))
    ));
    assert!(matches!(
        device.texture_view_desc(view_v1),
        Err(resonate_rhi::RhiError::InvalidHandle("texture view"))
    ));
    assert!(matches!(
        device.framebuffer_desc(framebuffer_v1),
        Err(resonate_rhi::RhiError::InvalidHandle("framebuffer"))
    ));
    assert!(matches!(
        device.render_pass_desc(render_pass_v1),
        Err(resonate_rhi::RhiError::InvalidHandle("render pass"))
    ));
    let handle_v2 = cache.resources().get(color).unwrap().as_texture().unwrap();
    assert_eq!(device.texture_desc(handle_v2).unwrap().width, 128);
    assert_eq!(cache.group_begin_info(0).unwrap().render_area.width, 128);
    let view_v2 = cache.texture_views()[0];

    let mut bindings_b = BTreeMap::new();
    bindings_b.insert(external, GpuResource::Texture(external_b));
    assert!(
        cache
            .update(&device, &graph, &plan, &resolution_128, &bindings_b)
            .unwrap()
    );
    assert_eq!(cache.generation(), 3);
    assert!(device.texture_desc(handle_v2).is_ok());
    assert_eq!(
        cache.resources().get(color),
        Some(GpuResource::Texture(handle_v2))
    );
    assert!(device.texture_view_desc(view_v2).is_ok());
    assert!(device.texture_desc(external_a).is_ok());
    assert!(device.texture_desc(external_b).is_ok());
    assert_eq!(
        cache.external_bindings().get(&external),
        Some(&GpuResource::Texture(external_b))
    );
    assert_eq!(
        cache.resources().get(external),
        Some(GpuResource::Texture(external_b))
    );

    let handle_v3 = cache.resources().get(color).unwrap().as_texture().unwrap();
    assert_eq!(handle_v3, handle_v2);
    match cache.update(&device, &graph, &plan, &resolution_128, &BTreeMap::new()) {
        Err(RenderExecutionError::Resource(RenderError::MissingExternalBinding {
            resource,
            ..
        })) => assert_eq!(resource, external),
        other => panic!("unexpected update result {other:?}"),
    }
    assert_eq!(cache.generation(), 3);
    assert!(device.texture_desc(handle_v3).is_ok());
    assert!(cache.group_begin_info(0).is_some());
    assert!(cache.group_begin_info(99).is_none());

    let view_v3 = cache.texture_views()[0];
    cache.destroy(&device).unwrap();
    assert!(cache.is_destroyed());
    assert!(matches!(
        device.texture_desc(handle_v3),
        Err(resonate_rhi::RhiError::InvalidHandle("texture"))
    ));
    assert!(device.texture_view_desc(view_v3).is_err());
    assert!(device.texture_desc(external_b).is_ok());
    cache.destroy(&device).unwrap();
}

struct NoopRecorder;

impl PassRecorder for NoopRecorder {}

#[test]
fn cached_executor_reuses_frame_objects_across_frames() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let (graph, color, external) = build_graph();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let external_handle = external_texture(&device);
    let mut bindings = BTreeMap::new();
    bindings.insert(external, GpuResource::Texture(external_handle));
    let mut cache = RenderFrameCache::new(&device, &graph, &plan, &resolution, &bindings).unwrap();
    let color_handle = cache.resources().get(color).unwrap().as_texture().unwrap();
    let mut recorder = NoopRecorder;

    let commands = RenderExecutor::execute_cached(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &cache,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(commands.submissions().len(), 1);
    assert_eq!(commands.submissions()[0].queue, QueueKind::Graphics);
    assert_eq!(
        device
            .command_list_state(commands.command_lists()[0])
            .unwrap(),
        CommandListState::Submitted
    );
    commands.destroy(&device).unwrap();
    assert_eq!(cache.generation(), 1);
    assert_eq!(
        cache.resources().get(color).unwrap().as_texture().unwrap(),
        color_handle
    );
    assert!(device.texture_desc(color_handle).is_ok());

    let commands = RenderExecutor::execute_cached(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &cache,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(commands.submissions().len(), 1);
    commands.destroy(&device).unwrap();
    assert_eq!(cache.generation(), 1);
    assert!(device.texture_desc(color_handle).is_ok());

    let mut other_graph = build_graph().0;
    other_graph
        .add_pass(PassDesc::new("extra", PassKind::Compute).side_effect())
        .unwrap();
    let other_plan = other_graph.compile().unwrap();
    assert!(matches!(
        RenderExecutor::execute_cached(
            &device,
            RenderQueues::new(graphics_queue),
            &other_graph,
            &other_plan,
            &cache,
            &mut recorder,
        ),
        Err(RenderExecutionError::StaleFrameCache)
    ));

    cache.destroy(&device).unwrap();
    assert!(matches!(
        RenderExecutor::execute_cached(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            &plan,
            &cache,
            &mut recorder,
        ),
        Err(RenderExecutionError::StaleFrameCache)
    ));
    assert!(device.texture_desc(external_handle).is_ok());
}

#[test]
fn frame_cache_refreshes_external_attachment_objects_without_rebuilding_owned_resources() {
    let device = make_device();
    let mut graph = RenderGraph::new();
    let external = graph
        .create_resource(
            ResourceDesc::new(
                "external.color",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::ColorAttachment),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present", PassKind::Graphics)
                .write_with(
                    external,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let make_target = |device: &Device| {
        device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width: 32,
                height: 32,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsage::COLOR_ATTACHMENT,
                memory: MemoryKind::DeviceLocal,
                initial_state: texture_state_for(ResourceState::ColorAttachment),
            })
            .unwrap()
    };
    let target_a = make_target(&device);
    let target_b = make_target(&device);
    let mut bindings_a = BTreeMap::new();
    bindings_a.insert(external, GpuResource::Texture(target_a));
    let mut cache =
        RenderFrameCache::new(&device, &graph, &plan, &resolution, &bindings_a).unwrap();
    assert_eq!(cache.resources().owned_count(), 0);
    assert_eq!(cache.resources().external_count(), 1);
    assert_eq!(cache.render_passes().len(), 1);
    assert_eq!(cache.framebuffers().len(), 1);
    assert_eq!(cache.texture_views().len(), 1);
    let view_v1 = cache.texture_views()[0];
    let framebuffer_v1 = cache.framebuffers()[0];
    let render_pass_v1 = cache.render_passes()[0];

    let mut bindings_b = BTreeMap::new();
    bindings_b.insert(external, GpuResource::Texture(target_b));
    assert!(
        cache
            .update(&device, &graph, &plan, &resolution, &bindings_b)
            .unwrap()
    );
    assert_eq!(cache.generation(), 2);
    assert_eq!(cache.resources().owned_count(), 0);
    assert_eq!(
        cache.resources().get(external),
        Some(GpuResource::Texture(target_b))
    );
    // The previous binding set stays cached instead of being destroyed and
    // re-created when swapchain images alternate.
    assert!(device.texture_view_desc(view_v1).is_ok());
    assert!(device.framebuffer_desc(framebuffer_v1).is_ok());
    assert!(device.render_pass_desc(render_pass_v1).is_ok());
    assert_eq!(cache.render_passes(), &[render_pass_v1]);
    assert_eq!(cache.framebuffers().len(), 1);
    assert_eq!(cache.texture_views().len(), 1);
    let view_b = cache.texture_views()[0];
    let framebuffer_b = cache.framebuffers()[0];
    assert_ne!(view_b, view_v1);
    assert_ne!(framebuffer_b, framebuffer_v1);
    assert_eq!(
        cache.group_begin_info(0).unwrap().framebuffer,
        cache.framebuffers()[0]
    );
    assert!(device.texture_desc(target_a).is_ok());
    assert!(device.texture_desc(target_b).is_ok());

    // Switching back to the first binding set reuses its cached objects.
    assert!(
        cache
            .update(&device, &graph, &plan, &resolution, &bindings_a)
            .unwrap()
    );
    assert_eq!(cache.generation(), 3);
    assert_eq!(cache.framebuffers(), &[framebuffer_v1]);
    assert_eq!(cache.texture_views(), &[view_v1]);
    assert_eq!(
        cache.resources().get(external),
        Some(GpuResource::Texture(target_a))
    );
    assert_eq!(cache.render_passes(), &[render_pass_v1]);

    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut recorder = NoopRecorder;
    let commands = RenderExecutor::execute_cached(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &cache,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(commands.submissions().len(), 1);
    commands.destroy(&device).unwrap();
    cache.destroy(&device).unwrap();
    assert!(device.texture_view_desc(view_v1).is_err());
    assert!(device.texture_view_desc(view_b).is_err());
    assert!(device.framebuffer_desc(framebuffer_v1).is_err());
    assert!(device.framebuffer_desc(framebuffer_b).is_err());
    assert!(device.texture_desc(target_a).is_ok());
    assert!(device.texture_desc(target_b).is_ok());
}
