use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, BindingDesc, BindingLayoutDesc,
    BindingResource, BindingSetWrite, BindingType, BufferDesc, BufferState, BufferUsage,
    ClearColorValue, ColorAttachmentDesc, ColorTargetState, CommandPoolDesc, ComputePipelineDesc,
    DepthStencilAttachmentDesc, DepthStencilState as ResonateDepthState, Device, DeviceDesc,
    DispatchCommand, DrawCommand, DynamicState, FramebufferAttachment, FramebufferDesc,
    GraphicsPipelineDesc, IndexFormat, IndirectDispatch, IndirectDraw, IndirectDrawBatch,
    IndirectDrawKind, Instance, InstanceDesc, MemoryKind, PipelineLayoutDesc, PipelineStage,
    PrimitiveState, PushConstantRange, RecordedCommand, Rect2D, RenderPassBeginInfo,
    RenderPassDesc, RhiError, SamplerDesc, ShaderModuleDesc, ShaderStage, ShaderStageFlags,
    TextureAspect, TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState,
    TextureUsage, TextureViewDesc, TextureViewType, VertexAttribute, VertexBufferLayout,
    VertexFormat, VertexStepMode, Viewport,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance.create_device(0, DeviceDesc::default()).unwrap()
}

fn buffer_desc(size: u64, usage: BufferUsage) -> BufferDesc {
    BufferDesc {
        size,
        usage,
        memory: MemoryKind::Upload,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

fn texture_desc(
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsage,
) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width,
        height,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format,
        usage,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    }
}

fn color_view(
    device: &Device,
    texture: resonate_rhi::TextureHandle,
) -> resonate_rhi::TextureViewHandle {
    device
        .create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap()
}

#[test]
fn pipeline_and_binding_resources_validate_contracts_and_references() {
    let device = device();

    assert!(matches!(
        device.create_shader_module(ShaderModuleDesc::new("", ShaderStage::Vertex, vec![1])),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Vertex,
            Vec::<u8>::new()
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_shader_module(
            ShaderModuleDesc::new("main", ShaderStage::Vertex, vec![1])
                .with_workgroup_size([1, 1, 1])
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_shader_module(
            ShaderModuleDesc::new("main", ShaderStage::Compute, vec![1])
                .with_workgroup_size([128, 1, 1])
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    let vertex_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "vs_main",
            ShaderStage::Vertex,
            vec![1, 2, 3],
        ))
        .unwrap();
    let fragment_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "fs_main",
            ShaderStage::Fragment,
            vec![4, 5, 6],
        ))
        .unwrap();
    let compute_shader = device
        .create_shader_module(
            ShaderModuleDesc::new("cs_main", ShaderStage::Compute, vec![7, 8, 9])
                .with_workgroup_size([8, 8, 1]),
        )
        .unwrap();
    assert_eq!(
        device
            .shader_module_desc(compute_shader)
            .unwrap()
            .workgroup_size,
        Some([8, 8, 1])
    );

    let bad_sampler = SamplerDesc {
        max_anisotropy: 0,
        ..SamplerDesc::default()
    };
    assert!(matches!(
        device.create_sampler(bad_sampler),
        Err(RhiError::InvalidArgument(_))
    ));
    let bad_sampler = SamplerDesc {
        lod_min_clamp: 4.0,
        lod_max_clamp: 2.0,
        ..SamplerDesc::default()
    };
    assert!(matches!(
        device.create_sampler(bad_sampler),
        Err(RhiError::InvalidArgument(_))
    ));
    let sampler = device.create_sampler(SamplerDesc::default()).unwrap();

    let sampled_texture = device
        .create_texture(texture_desc(
            64,
            64,
            TextureFormat::Rgba8Unorm,
            TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let storage_texture = device
        .create_texture(texture_desc(
            64,
            64,
            TextureFormat::Rgba8Unorm,
            TextureUsage::STORAGE | TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let sampled_view = color_view(&device, sampled_texture);
    let storage_view = color_view(&device, storage_texture);
    let uniform_buffer = device
        .create_buffer(buffer_desc(
            1024,
            BufferUsage::UNIFORM | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let copy_only_buffer = device
        .create_buffer(buffer_desc(256, BufferUsage::COPY_DST))
        .unwrap();

    assert!(matches!(
        device.create_binding_layout(BindingLayoutDesc::new().with_binding(BindingDesc::new(
            4,
            0,
            BindingType::SampledTexture,
            ShaderStageFlags::FRAGMENT
        ))),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_binding_layout(
            BindingLayoutDesc::new()
                .with_binding(BindingDesc::new(
                    0,
                    0,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT
                ))
                .with_binding(BindingDesc::new(
                    0,
                    0,
                    BindingType::Sampler,
                    ShaderStageFlags::FRAGMENT
                ))
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(
                    0,
                    0,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT
                )
                .with_dynamic_offset(true)
            )
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(
                    0,
                    0,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT
                )
                .with_count(0)
            )
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    let layout = device
        .create_binding_layout(
            BindingLayoutDesc::new()
                .with_binding(BindingDesc::new(
                    0,
                    0,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT,
                ))
                .with_binding(BindingDesc::new(
                    0,
                    1,
                    BindingType::Sampler,
                    ShaderStageFlags::FRAGMENT,
                ))
                .with_binding(
                    BindingDesc::new(
                        2,
                        0,
                        BindingType::UniformBuffer,
                        ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
                    )
                    .with_dynamic_offset(true),
                )
                .with_binding(BindingDesc::new(
                    3,
                    0,
                    BindingType::StorageTexture,
                    ShaderStageFlags::COMPUTE,
                ))
                .with_binding(
                    BindingDesc::new(
                        3,
                        1,
                        BindingType::CombinedImageSampler,
                        ShaderStageFlags::FRAGMENT,
                    )
                    .with_count(2),
                ),
        )
        .unwrap();

    assert!(matches!(
        device.create_pipeline_layout(PipelineLayoutDesc::new(layout).with_push_constant_range(
            PushConstantRange {
                stages: ShaderStageFlags::VERTEX,
                offset: 2,
                size: 16,
            }
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_pipeline_layout(
            PipelineLayoutDesc::new(layout)
                .with_push_constant_range(PushConstantRange {
                    stages: ShaderStageFlags::VERTEX,
                    offset: 0,
                    size: 16,
                })
                .with_push_constant_range(PushConstantRange {
                    stages: ShaderStageFlags::VERTEX,
                    offset: 8,
                    size: 16,
                })
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_pipeline_layout(PipelineLayoutDesc::new(layout).with_push_constant_range(
            PushConstantRange {
                stages: ShaderStageFlags::VERTEX,
                offset: 0,
                size: 132,
            }
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc::new(layout).with_push_constant_range(
            PushConstantRange {
                stages: ShaderStageFlags::VERTEX,
                offset: 0,
                size: 16,
            },
        ))
        .unwrap();

    let binding_set = device.create_binding_set(layout).unwrap();
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                0,
                0,
                BindingResource::Buffer {
                    buffer: uniform_buffer,
                    offset: 0,
                    size: 256,
                }
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                2,
                0,
                0,
                BindingResource::Buffer {
                    buffer: copy_only_buffer,
                    offset: 0,
                    size: 64,
                }
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                2,
                0,
                0,
                BindingResource::Buffer {
                    buffer: uniform_buffer,
                    offset: 1000,
                    size: 64,
                }
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                3,
                0,
                0,
                BindingResource::TextureView(sampled_view)
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                3,
                1,
                2,
                BindingResource::CombinedImageSampler {
                    view: sampled_view,
                    sampler,
                }
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    device
        .update_binding_set(
            binding_set,
            &[
                BindingSetWrite::new(0, 0, 0, BindingResource::TextureView(sampled_view)),
                BindingSetWrite::new(0, 1, 0, BindingResource::Sampler(sampler)),
                BindingSetWrite::new(
                    2,
                    0,
                    0,
                    BindingResource::Buffer {
                        buffer: uniform_buffer,
                        offset: 0,
                        size: 256,
                    },
                ),
                BindingSetWrite::new(3, 0, 0, BindingResource::TextureView(storage_view)),
                BindingSetWrite::new(
                    3,
                    1,
                    1,
                    BindingResource::CombinedImageSampler {
                        view: sampled_view,
                        sampler,
                    },
                ),
            ],
        )
        .unwrap();
    assert_eq!(device.binding_set_writes(binding_set).unwrap().len(), 5);
    assert_eq!(device.binding_set_layout(binding_set).unwrap(), layout);

    assert!(matches!(
        device.destroy_sampler(sampler),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_buffer(uniform_buffer),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_texture_view(sampled_view),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_binding_layout(layout),
        Err(RhiError::ResourceInUse(_))
    ));

    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: Some(DepthStencilAttachmentDesc {
                format: TextureFormat::D32Float,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::DontCare,
                stencil_load_op: None,
                stencil_store_op: None,
                resolve_format: None,
                depth_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
                stencil_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
            }),
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let color_only_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Load,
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

    let mut graphics = GraphicsPipelineDesc::new(pipeline_layout, vertex_shader, render_pass);
    graphics.fragment_shader = Some(fragment_shader);
    graphics.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    graphics.vertex_buffers = vec![VertexBufferLayout {
        stride: 16,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }];

    let mut bad = graphics.clone();
    bad.vertex_shader = fragment_shader;
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.fragment_shader = Some(vertex_shader);
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.subpass = 1;
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.color_targets.clear();
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.color_targets[0].format = TextureFormat::Bgra8Unorm;
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.color_targets[0].format = TextureFormat::Rgba8Unorm;
    bad.vertex_buffers[0].stride = 8;
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.vertex_buffers[0].attributes.push(VertexAttribute {
        location: 0,
        format: VertexFormat::Float32,
        offset: 12,
    });
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.render_pass = color_only_pass;
    bad.depth_stencil = Some(ResonateDepthState::default());
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = graphics.clone();
    bad.dynamic_states = vec![DynamicState::Viewport, DynamicState::Viewport];
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));

    let mut static_pipeline = graphics.clone();
    static_pipeline.depth_stencil = Some(ResonateDepthState::default());
    assert!(matches!(
        device.create_graphics_pipeline(static_pipeline.clone()),
        Err(RhiError::InvalidArgument(_))
    ));
    static_pipeline.viewport = Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 64.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    });
    assert!(matches!(
        device.create_graphics_pipeline(static_pipeline.clone()),
        Err(RhiError::InvalidArgument(_))
    ));
    static_pipeline.scissor = Some(Rect2D {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    });
    let static_handle = device
        .create_graphics_pipeline(static_pipeline.clone())
        .unwrap();
    assert_eq!(
        device.graphics_pipeline_desc(static_handle).unwrap(),
        static_pipeline
    );
    device.destroy_graphics_pipeline(static_handle).unwrap();
    let mut bad = static_pipeline.clone();
    bad.viewport = Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    });
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = static_pipeline;
    bad.scissor = Some(Rect2D {
        x: -1,
        y: 0,
        width: 64,
        height: 64,
    });
    assert!(matches!(
        device.create_graphics_pipeline(bad),
        Err(RhiError::InvalidArgument(_))
    ));

    graphics.depth_stencil = Some(ResonateDepthState::default());
    graphics.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
    let graphics_pipeline = device.create_graphics_pipeline(graphics.clone()).unwrap();
    assert_eq!(
        device.graphics_pipeline_desc(graphics_pipeline).unwrap(),
        graphics
    );

    assert!(matches!(
        device.create_compute_pipeline(ComputePipelineDesc::new(pipeline_layout, vertex_shader)),
        Err(RhiError::InvalidArgument(_))
    ));
    let compute_pipeline = device
        .create_compute_pipeline(ComputePipelineDesc::new(pipeline_layout, compute_shader))
        .unwrap();
    assert_eq!(
        device.compute_pipeline_desc(compute_pipeline).unwrap(),
        ComputePipelineDesc::new(pipeline_layout, compute_shader)
    );

    assert!(matches!(
        device.destroy_shader_module(vertex_shader),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_pipeline_layout(pipeline_layout),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_binding_layout(layout),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_render_pass(render_pass),
        Err(RhiError::ResourceInUse(_))
    ));

    device.destroy_graphics_pipeline(graphics_pipeline).unwrap();
    device.destroy_compute_pipeline(compute_pipeline).unwrap();
    device.destroy_binding_set(binding_set).unwrap();
    device.destroy_pipeline_layout(pipeline_layout).unwrap();
    device.destroy_binding_layout(layout).unwrap();
    device.destroy_shader_module(vertex_shader).unwrap();
    device.destroy_shader_module(fragment_shader).unwrap();
    device.destroy_shader_module(compute_shader).unwrap();
    device.destroy_sampler(sampler).unwrap();
    device.destroy_buffer(uniform_buffer).unwrap();
    device.destroy_buffer(copy_only_buffer).unwrap();
    device.destroy_texture_view(sampled_view).unwrap();
    device.destroy_texture_view(storage_view).unwrap();
    device.destroy_texture(sampled_texture).unwrap();
    device.destroy_texture(storage_texture).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_render_pass(color_only_pass).unwrap();
}

#[test]
fn encoders_record_validated_bindings_draws_and_dispatches() {
    let device = device();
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
    let target = device
        .create_texture(texture_desc(
            64,
            64,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let view = color_view(&device, target);
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();

    let vertex_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "vs_main",
            ShaderStage::Vertex,
            vec![1],
        ))
        .unwrap();
    let fragment_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "fs_main",
            ShaderStage::Fragment,
            vec![2],
        ))
        .unwrap();
    let compute_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "cs_main",
            ShaderStage::Compute,
            vec![3],
        ))
        .unwrap();

    let graphics_layout = device
        .create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(0, 0, BindingType::UniformBuffer, ShaderStageFlags::VERTEX)
                    .with_dynamic_offset(true),
            ),
        )
        .unwrap();
    let graphics_pipeline_layout = device
        .create_pipeline_layout(
            PipelineLayoutDesc::new(graphics_layout).with_push_constant_range(PushConstantRange {
                stages: ShaderStageFlags::VERTEX,
                offset: 0,
                size: 16,
            }),
        )
        .unwrap();
    let mut graphics =
        GraphicsPipelineDesc::new(graphics_pipeline_layout, vertex_shader, render_pass);
    graphics.fragment_shader = Some(fragment_shader);
    graphics.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    graphics.vertex_buffers = vec![VertexBufferLayout {
        stride: 16,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }];
    graphics.primitive = PrimitiveState::default();
    graphics.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
    let graphics_pipeline = device.create_graphics_pipeline(graphics).unwrap();

    let compute_layout = device
        .create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(0, 0, BindingType::StorageBuffer, ShaderStageFlags::COMPUTE)
                    .with_dynamic_offset(true),
            ),
        )
        .unwrap();
    let compute_pipeline_layout = device
        .create_pipeline_layout(
            PipelineLayoutDesc::new(compute_layout).with_push_constant_range(PushConstantRange {
                stages: ShaderStageFlags::COMPUTE,
                offset: 0,
                size: 8,
            }),
        )
        .unwrap();
    let compute_pipeline = device
        .create_compute_pipeline(ComputePipelineDesc::new(
            compute_pipeline_layout,
            compute_shader,
        ))
        .unwrap();

    let vertex_buffer = device
        .create_buffer(buffer_desc(256, BufferUsage::VERTEX))
        .unwrap();
    let index_buffer = device
        .create_buffer(buffer_desc(128, BufferUsage::INDEX))
        .unwrap();
    let uniform_buffer = device
        .create_buffer(buffer_desc(
            1024,
            BufferUsage::UNIFORM | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let storage_buffer = device
        .create_buffer(buffer_desc(
            1024,
            BufferUsage::STORAGE | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let indirect_buffer = device
        .create_buffer(buffer_desc(
            64,
            BufferUsage::INDIRECT | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let compute_indirect_buffer = device
        .create_buffer(buffer_desc(12, BufferUsage::INDIRECT))
        .unwrap();

    let graphics_set = device.create_binding_set(graphics_layout).unwrap();
    device
        .update_binding_set(
            graphics_set,
            &[BindingSetWrite::new(
                0,
                0,
                0,
                BindingResource::Buffer {
                    buffer: uniform_buffer,
                    offset: 0,
                    size: 256,
                },
            )],
        )
        .unwrap();
    let compute_set = device.create_binding_set(compute_layout).unwrap();
    device
        .update_binding_set(
            compute_set,
            &[BindingSetWrite::new(
                0,
                0,
                0,
                BindingResource::Buffer {
                    buffer: storage_buffer,
                    offset: 0,
                    size: 256,
                },
            )],
        )
        .unwrap();

    let queue = device
        .create_queue(resonate_rhi::QueueKind::Graphics)
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: resonate_rhi::QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    let begin_info = RenderPassBeginInfo {
        framebuffer,
        render_area: Rect2D {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        },
        clear_colors: vec![ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])],
        clear_depth_stencil: None,
    };
    device.begin_command_list(list).unwrap();
    let encode = device.begin_render_pass(list, begin_info.clone()).unwrap();
    assert!(matches!(
        encode.draw(3, 1, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 0, 2, 20),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.bind_binding_set(0, graphics_set, &[0]),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.set_graphics_pipeline(graphics_pipeline).unwrap();
    encode.set_vertex_buffer(0, vertex_buffer, 0).unwrap();
    assert!(matches!(
        encode.set_vertex_buffer(1, vertex_buffer, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.set_vertex_buffer(0, vertex_buffer, 2),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.bind_binding_set(0, graphics_set, &[]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.bind_binding_set(0, graphics_set, &[128]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.bind_binding_set(0, compute_set, &[256]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.bind_binding_set(4, graphics_set, &[]),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.bind_binding_set(0, graphics_set, &[256]).unwrap();
    encode
        .push_constants(ShaderStageFlags::VERTEX, 0, &[1u8; 16])
        .unwrap();
    assert!(matches!(
        encode.push_constants(ShaderStageFlags::FRAGMENT, 0, &[1u8; 4]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.push_constants(ShaderStageFlags::VERTEX, 0, &[1u8; 3]),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.push_constants(ShaderStageFlags::COMPUTE, 0, &[1u8; 4]),
        Err(RhiError::InvalidArgument(_))
    ));
    encode
        .set_viewport(Viewport {
            x: 0.0,
            y: 0.0,
            width: 64.0,
            height: 64.0,
            min_depth: 0.0,
            max_depth: 1.0,
        })
        .unwrap();
    assert!(matches!(
        encode.set_viewport(Viewport {
            x: 0.0,
            y: 0.0,
            width: 64.0,
            height: 64.0,
            min_depth: 0.8,
            max_depth: 0.2,
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    encode
        .set_scissor(Rect2D {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        })
        .unwrap();
    assert!(matches!(
        encode.set_scissor(Rect2D {
            x: 32,
            y: 0,
            width: 64,
            height: 64,
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.draw(3, 1, 0, 0).unwrap();
    assert!(matches!(
        encode.draw(100, 1, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    encode
        .set_index_buffer(index_buffer, 0, IndexFormat::Uint16)
        .unwrap();
    assert!(matches!(
        encode.set_index_buffer(index_buffer, 3, IndexFormat::Uint32),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.draw_indexed(6, 1, 0, 0, 0).unwrap();
    assert!(matches!(
        encode.draw_indexed(100, 1, 0, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.draw_indirect(indirect_buffer, 0).unwrap();
    encode.draw_indirect(indirect_buffer, 48).unwrap();
    encode.draw_indexed_indirect(indirect_buffer, 4).unwrap();
    encode
        .draw_indexed_indirect_batch(indirect_buffer, 0, 3, 20)
        .unwrap();
    assert!(matches!(
        encode.draw_indirect(vertex_buffer, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indirect(indirect_buffer, 2),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect(indirect_buffer, 48),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 0, 0, 20),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 0, 2, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 0, 2, 22),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 2, 2, 20),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(indirect_buffer, 0, 4, 20),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode.draw_indexed_indirect_batch(vertex_buffer, 0, 2, 20),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.end().unwrap();

    let compute = device.begin_compute_encoder(list).unwrap();
    assert!(matches!(
        compute.dispatch(1, 1, 1),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        compute.dispatch_indirect(compute_indirect_buffer, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.set_compute_pipeline(compute_pipeline).unwrap();
    assert!(matches!(
        compute.bind_binding_set(0, graphics_set, &[256]),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.bind_binding_set(0, compute_set, &[256]).unwrap();
    compute
        .push_constants(ShaderStageFlags::COMPUTE, 0, &[0u8; 8])
        .unwrap();
    assert!(matches!(
        compute.push_constants(ShaderStageFlags::VERTEX, 0, &[0u8; 4]),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.dispatch(4, 4, 1).unwrap();
    compute
        .dispatch_indirect(compute_indirect_buffer, 0)
        .unwrap();
    assert!(matches!(
        compute.dispatch_indirect(compute_indirect_buffer, 4),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        compute.dispatch_indirect(storage_buffer, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.end().unwrap();
    device.end_command_list(list).unwrap();

    let commands = device.command_list_commands(list).unwrap();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, RecordedCommand::BindGraphicsPipeline(_)))
            .count(),
        1
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, RecordedCommand::BindComputePipeline(_)))
            .count(),
        1
    );
    assert!(commands.contains(&RecordedCommand::BindBindingSet {
        group: 0,
        set: graphics_set,
        dynamic_offsets: vec![256],
    }));
    assert!(commands.contains(&RecordedCommand::BindBindingSet {
        group: 0,
        set: compute_set,
        dynamic_offsets: vec![256],
    }));
    assert!(commands.contains(&RecordedCommand::PushConstants {
        stages: ShaderStageFlags::VERTEX,
        offset: 0,
        data: vec![1u8; 16],
    }));
    assert!(commands.contains(&RecordedCommand::SetVertexBuffer {
        slot: 0,
        buffer: vertex_buffer,
        offset: 0,
    }));
    assert!(commands.contains(&RecordedCommand::SetIndexBuffer {
        buffer: index_buffer,
        offset: 0,
        format: IndexFormat::Uint16,
    }));
    assert!(commands.contains(&RecordedCommand::Draw(DrawCommand::Draw {
        vertex_count: 3,
        instance_count: 1,
        first_vertex: 0,
        first_instance: 0,
    })));
    assert!(
        commands.contains(&RecordedCommand::Draw(DrawCommand::DrawIndexed {
            index_count: 6,
            instance_count: 1,
            first_index: 0,
            base_vertex: 0,
            first_instance: 0,
        }))
    );
    assert!(
        commands.contains(&RecordedCommand::Dispatch(DispatchCommand {
            x: 4,
            y: 4,
            z: 1,
        }))
    );
    assert!(
        commands.contains(&RecordedCommand::DrawIndirect(IndirectDraw {
            kind: IndirectDrawKind::Draw,
            buffer: indirect_buffer,
            offset: 0,
        }))
    );
    assert!(
        commands.contains(&RecordedCommand::DrawIndirect(IndirectDraw {
            kind: IndirectDrawKind::DrawIndexed,
            buffer: indirect_buffer,
            offset: 4,
        }))
    );
    assert!(
        commands.contains(&RecordedCommand::DrawIndirectBatch(IndirectDrawBatch {
            kind: IndirectDrawKind::DrawIndexed,
            buffer: indirect_buffer,
            offset: 0,
            count: 3,
            stride: 20,
        }))
    );
    assert!(
        commands.contains(&RecordedCommand::DispatchIndirect(IndirectDispatch {
            buffer: compute_indirect_buffer,
            offset: 0,
        }))
    );

    device.submit(queue, &[list], None).unwrap();
    device.reset_command_pool(pool).unwrap();
    assert!(device.command_list_commands(list).unwrap().is_empty());
    device.begin_command_list(list).unwrap();
    let encode = device.begin_render_pass(list, begin_info).unwrap();
    assert!(matches!(
        encode.draw(3, 1, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    encode.end().unwrap();
    device.end_command_list(list).unwrap();
}

#[test]
fn input_attachment_binding_validates_stage_usage_and_view_shape() {
    let device = device();
    assert!(matches!(
        device.create_binding_layout(BindingLayoutDesc::new().with_binding(BindingDesc::new(
            2,
            0,
            BindingType::InputAttachment,
            ShaderStageFlags::VERTEX,
        ))),
        Err(RhiError::InvalidArgument(_))
    ));
    let layout = device
        .create_binding_layout(BindingLayoutDesc::new().with_binding(BindingDesc::new(
            2,
            0,
            BindingType::InputAttachment,
            ShaderStageFlags::FRAGMENT,
        )))
        .unwrap();
    let set = device.create_binding_set(layout).unwrap();
    let texture = device
        .create_texture(texture_desc(
            64,
            64,
            TextureFormat::Rgba8Unorm,
            TextureUsage::INPUT_ATTACHMENT | TextureUsage::SAMPLED,
        ))
        .unwrap();
    let view = color_view(&device, texture);
    device
        .update_binding_set(
            set,
            &[BindingSetWrite::new(
                2,
                0,
                0,
                BindingResource::TextureView(view),
            )],
        )
        .unwrap();
    let sampled_only = device
        .create_texture(texture_desc(
            64,
            64,
            TextureFormat::Rgba8Unorm,
            TextureUsage::SAMPLED,
        ))
        .unwrap();
    let sampled_view = color_view(&device, sampled_only);
    assert!(matches!(
        device.update_binding_set(
            set,
            &[BindingSetWrite::new(
                2,
                0,
                0,
                BindingResource::TextureView(sampled_view),
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            set,
            &[BindingSetWrite::new(
                2,
                0,
                0,
                BindingResource::TextureView(view),
            )]
        ),
        Ok(())
    ));
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc {
            binding_layout: layout,
            push_constant_ranges: Vec::new(),
        })
        .unwrap();
    assert_eq!(
        device
            .pipeline_layout_desc(pipeline_layout)
            .unwrap()
            .binding_layout,
        layout
    );
}
