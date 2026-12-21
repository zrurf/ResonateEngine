use resonate_rhi::{
    AttachmentLoadOp, AttachmentStoreOp, BindingLayoutDesc, ColorAttachmentDesc, ColorTargetState,
    ComputePipelineDesc, Device, DeviceDesc, DynamicState, GraphicsPipelineDesc, Instance,
    InstanceDesc, PipelineCacheDesc, PipelineLayoutDesc, Rect2D, RenderPassDesc, RhiError,
    ShaderModuleDesc, ShaderStage, TextureFormat, Viewport,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance.create_device(0, DeviceDesc::default()).unwrap()
}

#[test]
fn pipeline_cache_contract_tracks_data_and_references() {
    let device = device();
    let cache = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(vec![1, 2, 3, 4]))
        .unwrap();
    assert_eq!(
        device.pipeline_cache_desc(cache).unwrap().initial_data,
        vec![1, 2, 3, 4]
    );
    assert_eq!(device.pipeline_cache_data(cache).unwrap(), vec![1, 2, 3, 4]);
    let odd_cache = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(vec![1, 2, 3]))
        .unwrap();
    assert_eq!(
        device.pipeline_cache_data(odd_cache).unwrap(),
        vec![1, 2, 3]
    );
    device.destroy_pipeline_cache(odd_cache).unwrap();

    let vertex = device
        .create_shader_module(ShaderModuleDesc::new(
            "vs_main",
            ShaderStage::Vertex,
            vec![1, 2, 3, 4],
        ))
        .unwrap();
    let fragment = device
        .create_shader_module(ShaderModuleDesc::new(
            "fs_main",
            ShaderStage::Fragment,
            vec![5, 6, 7, 8],
        ))
        .unwrap();
    let compute = device
        .create_shader_module(
            ShaderModuleDesc::new("cs_main", ShaderStage::Compute, vec![9, 10, 11, 12])
                .with_workgroup_size([8, 8, 1]),
        )
        .unwrap();
    let binding_layout = device
        .create_binding_layout(BindingLayoutDesc::new())
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc::new(binding_layout))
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
    graphics_desc.pipeline_cache = Some(cache);
    let graphics = device.create_graphics_pipeline(graphics_desc).unwrap();
    assert_eq!(
        device
            .graphics_pipeline_desc(graphics)
            .unwrap()
            .pipeline_cache,
        Some(cache)
    );

    let compute_pipeline = device
        .create_compute_pipeline(
            ComputePipelineDesc::new(pipeline_layout, compute).with_pipeline_cache(cache),
        )
        .unwrap();
    assert_eq!(
        device
            .compute_pipeline_desc(compute_pipeline)
            .unwrap()
            .pipeline_cache,
        Some(cache)
    );

    assert!(matches!(
        device.destroy_pipeline_cache(cache),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_graphics_pipeline(graphics).unwrap();
    assert!(matches!(
        device.destroy_pipeline_cache(cache),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_compute_pipeline(compute_pipeline).unwrap();
    device.destroy_pipeline_cache(cache).unwrap();
    assert!(matches!(
        device.pipeline_cache_data(cache),
        Err(RhiError::InvalidHandle("pipeline cache"))
    ));
    assert!(matches!(
        device.destroy_pipeline_cache(cache),
        Err(RhiError::InvalidHandle("pipeline cache"))
    ));

    let mut dynamic_desc = GraphicsPipelineDesc::new(pipeline_layout, vertex, render_pass);
    dynamic_desc.fragment_shader = Some(fragment);
    dynamic_desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    dynamic_desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
    dynamic_desc.pipeline_cache = Some(cache);
    assert!(matches!(
        device.create_graphics_pipeline(dynamic_desc),
        Err(RhiError::InvalidHandle("pipeline cache"))
    ));

    let empty_cache = device
        .create_pipeline_cache(PipelineCacheDesc::new())
        .unwrap();
    assert!(device.pipeline_cache_data(empty_cache).unwrap().is_empty());
    device.destroy_pipeline_cache(empty_cache).unwrap();
}

#[test]
fn pipeline_cache_merge_validates_handles_and_keeps_target_data() {
    let device = device();
    let target = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(vec![1, 2]))
        .unwrap();
    let source_a = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(vec![3]))
        .unwrap();
    let source_b = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(vec![4]))
        .unwrap();

    device.merge_pipeline_caches(target, &[]).unwrap();
    device
        .merge_pipeline_caches(target, &[source_a, source_b])
        .unwrap();
    assert_eq!(device.pipeline_cache_data(target).unwrap(), vec![1, 2]);

    assert!(matches!(
        device.merge_pipeline_caches(target, &[target]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.merge_pipeline_caches(target, &[source_a, source_a]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(device.pipeline_cache_data(source_a).is_ok());
    device.destroy_pipeline_cache(source_a).unwrap();
    assert!(matches!(
        device.merge_pipeline_caches(target, &[source_a]),
        Err(RhiError::InvalidHandle("pipeline cache"))
    ));
    device.destroy_pipeline_cache(source_b).unwrap();
    device.destroy_pipeline_cache(target).unwrap();
}
