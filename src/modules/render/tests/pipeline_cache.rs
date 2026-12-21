use resonate_render::pipeline_cache::RenderPipelineCache;
use resonate_rhi::{
    AttachmentLoadOp, AttachmentStoreOp, BindingDesc, BindingLayoutDesc, BindingType,
    ColorAttachmentDesc, ColorTargetState, ComputePipelineDesc, Device, DeviceDesc, FilterMode,
    GraphicsPipelineDesc, Instance, PipelineLayoutDesc, PushConstantRange, Rect2D, RenderPassDesc,
    SamplerDesc, ShaderModuleDesc, ShaderStage, ShaderStageFlags, TextureFormat, Viewport,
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

#[test]
fn pipeline_cache_deduplicates_objects_and_destroys_in_dependency_order() {
    let device = make_device();
    let mut cache = RenderPipelineCache::new();
    let vertex_desc = ShaderModuleDesc::new("vs_main", ShaderStage::Vertex, vec![1, 2, 3]);
    let fragment_desc = ShaderModuleDesc::new("ps_main", ShaderStage::Fragment, vec![4, 5, 6]);
    let compute_desc = ShaderModuleDesc::new("cs_main", ShaderStage::Compute, vec![7, 8, 9])
        .with_workgroup_size([8, 8, 1]);
    let vertex = cache.shader_module(&device, vertex_desc.clone()).unwrap();
    assert_eq!(cache.shader_module(&device, vertex_desc).unwrap(), vertex);
    assert_eq!(cache.shader_module_count(), 1);
    let fragment = cache.shader_module(&device, fragment_desc.clone()).unwrap();
    assert_ne!(fragment, vertex);
    let compute = cache.shader_module(&device, compute_desc).unwrap();
    assert_eq!(cache.shader_module_count(), 3);

    let layout_desc = BindingLayoutDesc::new().with_binding(BindingDesc::new(
        0,
        0,
        BindingType::UniformBuffer,
        ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
    ));
    let layout = cache.binding_layout(&device, layout_desc.clone()).unwrap();
    assert_eq!(cache.binding_layout(&device, layout_desc).unwrap(), layout);
    assert_eq!(cache.binding_layout_count(), 1);
    let pipeline_layout_desc =
        PipelineLayoutDesc::new(layout).with_push_constant_range(PushConstantRange {
            stages: ShaderStageFlags::ALL_GRAPHICS,
            offset: 0,
            size: 16,
        });
    let pipeline_layout = cache
        .pipeline_layout(&device, pipeline_layout_desc.clone())
        .unwrap();
    assert_eq!(
        cache
            .pipeline_layout(&device, pipeline_layout_desc)
            .unwrap(),
        pipeline_layout
    );
    assert_eq!(cache.pipeline_layout_count(), 1);

    let sampler_desc = SamplerDesc::default();
    let sampler = cache.sampler(&device, sampler_desc.clone()).unwrap();
    assert_eq!(cache.sampler(&device, sampler_desc).unwrap(), sampler);
    let nearest = cache
        .sampler(
            &device,
            SamplerDesc {
                mag_filter: FilterMode::Nearest,
                ..SamplerDesc::default()
            },
        )
        .unwrap();
    assert_ne!(nearest, sampler);
    assert_eq!(cache.sampler_count(), 2);

    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let mut graphics_desc = GraphicsPipelineDesc::new(pipeline_layout, vertex, render_pass);
    graphics_desc.fragment_shader = Some(fragment);
    graphics_desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    graphics_desc.viewport = Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 64.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    });
    graphics_desc.scissor = Some(Rect2D {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    });
    let graphics = cache
        .graphics_pipeline(&device, graphics_desc.clone())
        .unwrap();
    assert_eq!(
        cache
            .graphics_pipeline(&device, graphics_desc.clone())
            .unwrap(),
        graphics
    );
    assert_eq!(
        device.graphics_pipeline_desc(graphics).unwrap(),
        graphics_desc
    );
    assert_eq!(cache.graphics_pipeline_count(), 1);

    let mut invalid = graphics_desc.clone();
    invalid.fragment_shader = Some(vertex);
    assert!(cache.graphics_pipeline(&device, invalid).is_err());
    assert_eq!(cache.graphics_pipeline_count(), 1);

    let compute_desc = ComputePipelineDesc::new(pipeline_layout, compute);
    let compute_pipeline = cache
        .compute_pipeline(&device, compute_desc.clone())
        .unwrap();
    assert_eq!(
        cache.compute_pipeline(&device, compute_desc).unwrap(),
        compute_pipeline
    );
    assert_eq!(cache.compute_pipeline_count(), 1);

    cache.destroy(&device).unwrap();
    assert!(cache.is_destroyed());
    assert!(device.shader_module_desc(vertex).is_err());
    assert!(device.pipeline_layout_desc(pipeline_layout).is_err());
    assert!(device.binding_layout_desc(layout).is_err());
    assert!(device.sampler_desc(sampler).is_err());
    assert!(device.graphics_pipeline_desc(graphics).is_err());
    assert!(device.compute_pipeline_desc(compute_pipeline).is_err());
    assert!(device.render_pass_desc(render_pass).is_ok());
    assert!(matches!(
        cache.shader_module(
            &device,
            ShaderModuleDesc::new("vs2", ShaderStage::Vertex, vec![1])
        ),
        Err(resonate_rhi::RhiError::InvalidArgument(_))
    ));
    cache.destroy(&device).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
}

#[test]
fn pipeline_cache_blob_roundtrip_and_native_cache_attachment() {
    use resonate_render::pipeline_cache::{PipelineCacheBlob, PipelineCacheBlobError};
    use resonate_rhi::{AttachmentLoadOp, AttachmentStoreOp, ColorAttachmentDesc, RenderPassDesc};

    let device = make_device();
    let initial = vec![9u8, 8, 7, 6, 5];
    let mut cache = RenderPipelineCache::with_pipeline_cache(&device, initial.clone()).unwrap();
    let native_cache = cache.pipeline_cache_handle().unwrap();
    assert_eq!(cache.pipeline_cache_data(&device).unwrap(), initial);
    assert!(matches!(
        cache.enable_pipeline_cache(&device, vec![1, 2, 3]),
        Err(resonate_rhi::RhiError::InvalidArgument(_))
    ));

    let vertex = cache
        .shader_module(
            &device,
            ShaderModuleDesc::new("vs_main", ShaderStage::Vertex, vec![1, 2, 3]),
        )
        .unwrap();
    let fragment = cache
        .shader_module(
            &device,
            ShaderModuleDesc::new("ps_main", ShaderStage::Fragment, vec![4, 5, 6]),
        )
        .unwrap();
    let compute = cache
        .shader_module(
            &device,
            ShaderModuleDesc::new("cs_main", ShaderStage::Compute, vec![7, 8, 9])
                .with_workgroup_size([8, 8, 1]),
        )
        .unwrap();
    let binding_layout = cache
        .binding_layout(&device, BindingLayoutDesc::new())
        .unwrap();
    let pipeline_layout = cache
        .pipeline_layout(&device, PipelineLayoutDesc::new(binding_layout))
        .unwrap();
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let mut graphics_desc = GraphicsPipelineDesc::new(pipeline_layout, vertex, render_pass);
    graphics_desc.fragment_shader = Some(fragment);
    graphics_desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    graphics_desc.viewport = Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 64.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    });
    graphics_desc.scissor = Some(Rect2D {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    });
    let graphics = cache
        .graphics_pipeline(&device, graphics_desc.clone())
        .unwrap();
    assert_eq!(
        device
            .graphics_pipeline_desc(graphics)
            .unwrap()
            .pipeline_cache,
        Some(native_cache)
    );
    let compute_pipeline = cache
        .compute_pipeline(&device, ComputePipelineDesc::new(pipeline_layout, compute))
        .unwrap();
    assert_eq!(
        device
            .compute_pipeline_desc(compute_pipeline)
            .unwrap()
            .pipeline_cache,
        Some(native_cache)
    );

    let data = cache.pipeline_cache_data(&device).unwrap();
    let blob = PipelineCacheBlob::for_device(&device, data);
    assert!(blob.matches_device(&device));
    let bytes = blob.to_bytes();
    assert_eq!(PipelineCacheBlob::from_bytes(&bytes).unwrap(), blob);
    let foreign = PipelineCacheBlob {
        vendor_id: 0x1234,
        device_id: 0x5678,
        driver_version: 99,
        ..blob.clone()
    };
    assert!(!foreign.matches_device(&device));
    let foreign_uuid = PipelineCacheBlob {
        pipeline_cache_uuid: [1; 16],
        ..blob.clone()
    };
    assert!(!foreign_uuid.matches_device(&device));
    assert!(PipelineCacheBlob::new(device.backend(), vec![1]).matches_device(&device));

    let mut corrupted = bytes.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    assert!(matches!(
        PipelineCacheBlob::from_bytes(&corrupted),
        Err(PipelineCacheBlobError::ChecksumMismatch)
    ));
    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert!(matches!(
        PipelineCacheBlob::from_bytes(&bad_magic),
        Err(PipelineCacheBlobError::InvalidFormat(_))
    ));
    assert!(matches!(
        PipelineCacheBlob::from_bytes(&bytes[..8]),
        Err(PipelineCacheBlobError::InvalidFormat(_))
    ));
    let mut oversized = bytes.clone();
    oversized[28..36].copy_from_slice(
        &((resonate_render::pipeline_cache::MAX_PIPELINE_CACHE_BLOB_BYTES as u64) + 1)
            .to_le_bytes(),
    );
    assert!(matches!(
        PipelineCacheBlob::from_bytes(&oversized),
        Err(PipelineCacheBlobError::TooLarge { .. })
    ));

    let path = std::env::temp_dir().join(format!(
        "resonate-pipeline-cache-test-{}.bin",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    assert_eq!(PipelineCacheBlob::load(&path).unwrap(), None);
    blob.save(&path).unwrap();
    assert_eq!(PipelineCacheBlob::load(&path).unwrap(), Some(blob.clone()));
    let replacement = PipelineCacheBlob::for_device(&device, vec![1, 2, 3, 4]);
    replacement.save(&path).unwrap();
    assert_eq!(
        PipelineCacheBlob::load(&path).unwrap(),
        Some(replacement.clone())
    );
    assert_eq!(
        PipelineCacheBlob::load_for_device(&path, &device).unwrap(),
        Some(replacement)
    );
    std::fs::remove_file(&path).unwrap();

    cache.clear_graphics_pipelines(&device).unwrap();
    assert!(device.graphics_pipeline_desc(graphics).is_err());
    assert!(device.compute_pipeline_desc(compute_pipeline).is_ok());
    let rebuilt_graphics = cache.graphics_pipeline(&device, graphics_desc).unwrap();
    assert_ne!(rebuilt_graphics, graphics);
    assert!(device.graphics_pipeline_desc(rebuilt_graphics).is_ok());
    cache.clear_compute_pipelines(&device).unwrap();
    assert!(device.compute_pipeline_desc(compute_pipeline).is_err());

    cache.destroy(&device).unwrap();
    assert!(device.pipeline_cache_desc(native_cache).is_err());
    device.destroy_render_pass(render_pass).unwrap();
}

#[test]
fn pipeline_cache_blob_merge_filters_device_and_warms_cache() {
    use resonate_render::pipeline_cache::PipelineCacheBlob;

    let device = make_device();
    let foreign = PipelineCacheBlob::new(resonate_rhi::BackendKind::D3D12, vec![9, 9]);
    let compatible = PipelineCacheBlob::new(device.backend(), vec![1, 2, 3]);
    assert!(
        RenderPipelineCache::merge_pipeline_cache_blobs(&device, std::slice::from_ref(&foreign))
            .unwrap()
            .is_none()
    );
    let merged = RenderPipelineCache::merge_pipeline_cache_blobs(&device, &[foreign, compatible])
        .unwrap()
        .unwrap();
    assert!(merged.matches_device(&device));
    assert_eq!(merged.backend, device.backend());

    let mut warm =
        RenderPipelineCache::with_pipeline_cache_blobs(&device, std::slice::from_ref(&merged))
            .unwrap();
    assert!(warm.pipeline_cache_handle().is_some());
    let _ = warm.pipeline_cache_data(&device).unwrap();
    warm.destroy(&device).unwrap();
}
