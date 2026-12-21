use std::collections::BTreeMap;

use resonate_render::execution::{
    GpuResource, RenderError, RenderResources, buffer_state_for, texture_state_for,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceId, ResourceKind, ResourceLifetime, ResourceState, SizeExpr,
    ViewportExtent,
};
use resonate_rhi::{
    BufferDesc, BufferState, BufferUsage, Device, DeviceDesc, Instance, MemoryKind, PipelineStage,
    TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage,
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

fn sample_graph() -> (RenderGraph, ResourceId, ResourceId, ResourceId, ResourceId) {
    let mut graph = RenderGraph::new();
    let scene = graph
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
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();
    let storage = graph
        .create_resource(
            ResourceDesc::new(
                "sim.storage",
                ResourceKind::StorageBuffer,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedBytes(256)),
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
                .write_with(
                    scene,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    depth,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .read_with(external, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("sim", PassKind::Compute)
                .write_with(storage, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    (graph, scene, depth, storage, external)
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
fn render_resources_create_owned_and_external_resources() {
    let device = make_device();
    let (graph, scene, depth, storage, external) = sample_graph();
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
    let mut resources =
        RenderResources::create(&graph, &plan, &resolution, &device, &bindings).unwrap();
    assert_eq!(resources.owned_count(), 3);
    assert_eq!(resources.external_count(), 1);
    assert!(resources.is_external(external));
    assert!(!resources.is_external(scene));
    assert_eq!(
        resources.get(external),
        Some(GpuResource::Texture(external_handle))
    );
    let scene_handle = resources.get(scene).unwrap().as_texture().unwrap();
    let depth_handle = resources.get(depth).unwrap().as_texture().unwrap();
    let storage_handle = resources.get(storage).unwrap().as_buffer().unwrap();

    let scene_desc = device.texture_desc(scene_handle).unwrap();
    assert_eq!((scene_desc.width, scene_desc.height), (64, 64));
    assert_eq!(scene_desc.format, TextureFormat::Rgba16Float);
    assert_eq!(scene_desc.sample_count, 1);
    assert!(scene_desc.usage.contains(TextureUsage::COLOR_ATTACHMENT));
    assert_eq!(scene_desc.initial_state.layout, TextureLayout::Undefined);

    let depth_desc = device.texture_desc(depth_handle).unwrap();
    assert_eq!(depth_desc.format, TextureFormat::D32Float);
    assert!(
        depth_desc
            .usage
            .contains(TextureUsage::DEPTH_STENCIL_ATTACHMENT)
    );

    let storage_desc = device.buffer_desc(storage_handle).unwrap();
    assert_eq!(storage_desc.size, 256);
    assert!(storage_desc.usage.contains(BufferUsage::STORAGE));
    assert_eq!(storage_desc.memory, MemoryKind::DeviceLocal);
    assert_eq!(
        storage_desc.initial_state,
        BufferState::new(PipelineStage::NONE, resonate_rhi::AccessFlags::NONE)
    );

    resources.destroy(&device).unwrap();
    assert!(resources.is_destroyed());
    assert_eq!(resources.owned_count(), 0);
    assert_eq!(resources.external_count(), 1);
    assert!(matches!(
        device.texture_desc(scene_handle),
        Err(resonate_rhi::RhiError::InvalidHandle("texture"))
    ));
    assert!(matches!(
        device.buffer_desc(storage_handle),
        Err(resonate_rhi::RhiError::InvalidHandle("buffer"))
    ));
    assert!(device.texture_desc(external_handle).is_ok());
    resources.destroy(&device).unwrap();
}

#[test]
fn render_resources_validate_bindings_and_translate_states() {
    let device = make_device();
    let (graph, scene, _depth, _storage, external) = sample_graph();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();

    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &BTreeMap::new()),
        Err(RenderError::MissingExternalBinding { resource, .. }) if resource == external
    ));

    let external_handle = external_texture(&device);
    let mut wrong_kind = BTreeMap::new();
    let buffer = device
        .create_buffer(BufferDesc {
            size: 64,
            usage: BufferUsage::STORAGE,
            memory: MemoryKind::DeviceLocal,
            initial_state: buffer_state_for(ResourceState::Undefined),
        })
        .unwrap();
    wrong_kind.insert(external, GpuResource::Buffer(buffer));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &wrong_kind),
        Err(RenderError::ExternalKindMismatch { resource, .. }) if resource == external
    ));

    let wrong_format = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::ALL_COMMANDS,
                resonate_rhi::AccessFlags::NONE,
                TextureLayout::ShaderReadOnlyOptimal,
            ),
        })
        .unwrap();
    let mut bad_format = BTreeMap::new();
    bad_format.insert(external, GpuResource::Texture(wrong_format));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &bad_format),
        Err(RenderError::ExternalContractMismatch { resource, .. }) if resource == external
    ));

    let wrong_size = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::SampledRead),
        })
        .unwrap();
    let mut bad_size = BTreeMap::new();
    bad_size.insert(external, GpuResource::Texture(wrong_size));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &bad_size),
        Err(RenderError::ExternalContractMismatch { resource, .. }) if resource == external
    ));

    let mut unexpected = BTreeMap::new();
    unexpected.insert(external, GpuResource::Texture(external_handle));
    unexpected.insert(scene, GpuResource::Texture(external_handle));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &unexpected),
        Err(RenderError::UnexpectedExternalBinding { resource, .. }) if resource == scene
    ));

    let mut unknown = BTreeMap::new();
    unknown.insert(ResourceId(99), GpuResource::Texture(external_handle));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &unknown),
        Err(RenderError::UnknownExternalBinding(ResourceId(99)))
    ));

    assert_eq!(
        texture_state_for(ResourceState::ColorAttachment).layout,
        TextureLayout::ColorAttachmentOptimal
    );
    assert_eq!(
        texture_state_for(ResourceState::ResolveSource).layout,
        TextureLayout::ColorAttachmentOptimal
    );
    assert_eq!(
        texture_state_for(ResourceState::ResolveTarget).layout,
        TextureLayout::ColorAttachmentOptimal
    );
    assert_eq!(
        texture_state_for(ResourceState::Present).layout,
        TextureLayout::PresentSrc
    );
    assert_eq!(
        texture_state_for(ResourceState::CopyTarget).layout,
        TextureLayout::TransferDstOptimal
    );
    assert_eq!(
        buffer_state_for(ResourceState::StorageWrite).stage,
        PipelineStage::COMPUTE_SHADER
    );
    assert!(
        buffer_state_for(ResourceState::StorageReadWrite)
            .access
            .contains(resonate_rhi::AccessFlags::SHADER_STORAGE_WRITE)
    );
}

#[test]
fn render_resources_use_resolved_sample_count() {
    let device = make_device();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba16Float])
            .with_sample_counts([4, 1]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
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
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let resources =
        RenderResources::create(&graph, &plan, &resolution, &device, &BTreeMap::new()).unwrap();
    let handle = resources.get(color).unwrap().as_texture().unwrap();
    assert_eq!(device.texture_desc(handle).unwrap().sample_count, 4);
}

#[test]
fn render_resources_reject_external_sample_count_not_matching_resolution() {
    let device = make_device();
    let mut graph = RenderGraph::new();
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
            .with_sample_counts([4, 1])
            .with_initial_state(ResourceState::SampledRead),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("read", PassKind::Graphics)
                .read_with(external, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    assert_eq!(resolution.resource_sample_count(external), Some(4));
    let handle = external_texture(&device);
    let mut bindings = BTreeMap::new();
    bindings.insert(external, GpuResource::Texture(handle));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &bindings),
        Err(RenderError::ExternalContractMismatch { resource, message, .. })
            if resource == external && message.contains("resolved sample count 4")
    ));
}

#[test]
fn render_resources_use_resolved_texture_format() {
    let device = make_device();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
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
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let resources =
        RenderResources::create(&graph, &plan, &resolution, &device, &BTreeMap::new()).unwrap();
    let handle = resources.get(color).unwrap().as_texture().unwrap();
    assert_eq!(
        device.texture_desc(handle).unwrap().format,
        TextureFormat::Rgba16Float
    );
}

#[test]
fn render_resources_reject_external_format_not_matching_resolution() {
    let device = make_device();
    let mut graph = RenderGraph::new();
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
            .with_formats([TextureFormat::Rgba8Unorm, TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::SampledRead),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("read", PassKind::Graphics)
                .read_with(external, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    assert_eq!(
        resolution.resource_format(external),
        Some(TextureFormat::Rgba8Unorm)
    );
    let handle = external_texture(&device);
    let mut bindings = BTreeMap::new();
    bindings.insert(external, GpuResource::Texture(handle));
    assert!(matches!(
        RenderResources::create(&graph, &plan, &resolution, &device, &bindings),
        Err(RenderError::ExternalContractMismatch { resource, message, .. })
            if resource == external && message.contains("does not match resolved format Rgba8Unorm")
    ));
}
