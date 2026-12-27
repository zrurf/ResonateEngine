use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, BindingDesc,
    BindingLayoutDesc, BindingResource, BindingSetWrite, BindingType, BlendComponent, BlendFactor,
    BlendOperation, BlendState, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    ClearColorValue, ColorAttachmentDesc, ColorTargetState, CommandPoolDesc, ComputePipelineDesc,
    CullMode, DeviceDesc, DynamicState, FramebufferAttachment, FramebufferDesc,
    GraphicsPipelineDesc, IndexFormat, Instance, MemoryKind, PipelineCacheDesc, PipelineLayoutDesc,
    PipelineStage, PipelineStatisticFlags, PrimitiveState, PushConstantRange, QueryPoolDesc,
    QueryType, QueueKind, Rect2D, RenderPassBeginInfo, RenderPassDesc, RhiError, SamplerDesc,
    ShaderModuleDesc, ShaderStage, ShaderStageFlags, SubresourceRange, TextureAspect,
    TextureBarrier, TextureDesc, TextureDimension, TextureExtent, TextureFormat, TextureLayout,
    TextureOrigin, TextureState, TextureSubresourceRegion, TextureUsage, TextureViewDesc,
    TextureViewType, VertexAttribute, VertexBufferLayout, VertexFormat, VertexStepMode, Viewport,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

fn texture_desc(width: u32, height: u32, usage: TextureUsage) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width,
        height,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format: TextureFormat::Rgba8Unorm,
        usage,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    }
}

fn buffer_desc(size: u64, usage: BufferUsage) -> BufferDesc {
    BufferDesc {
        size,
        usage,
        memory: MemoryKind::Upload,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

fn color_view(
    device: &resonate_rhi::Device,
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
fn vulkan_pipeline_descriptors_and_draw_dispatch_recording() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan pipeline test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan pipeline test: no Vulkan physical devices");
        return;
    }
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let vulkan = resonate_rhi_vulkan::vulkan_device(&device).unwrap();

    assert!(matches!(
        device.create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Vertex,
            vec![1, 2, 3]
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    let vertex_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Vertex,
            VERTEX_SPIRV.to_vec(),
        ))
        .unwrap();
    let fragment_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Fragment,
            FRAGMENT_SPIRV.to_vec(),
        ))
        .unwrap();
    let compute_shader = device
        .create_shader_module(
            ShaderModuleDesc::new("main", ShaderStage::Compute, COMPUTE_SPIRV.to_vec())
                .with_workgroup_size([1, 1, 1]),
        )
        .unwrap();
    assert!(vulkan.raw_shader_module(vertex_shader).is_some());
    assert!(vulkan.raw_shader_module(fragment_shader).is_some());
    assert!(vulkan.raw_shader_module(compute_shader).is_some());
    let pipeline_cache = device
        .create_pipeline_cache(PipelineCacheDesc::new())
        .unwrap();
    assert!(vulkan.raw_pipeline_cache(pipeline_cache).is_some());

    let sampled_texture = device
        .create_texture(texture_desc(
            16,
            16,
            TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let storage_texture = device
        .create_texture(texture_desc(
            16,
            16,
            TextureUsage::STORAGE | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let input_texture = device
        .create_texture(texture_desc(
            16,
            16,
            TextureUsage::INPUT_ATTACHMENT | TextureUsage::COLOR_ATTACHMENT,
        ))
        .unwrap();
    let sampled_view = color_view(&device, sampled_texture);
    let storage_view = color_view(&device, storage_texture);
    let input_view = color_view(&device, input_texture);
    let storage_buffer = device
        .create_buffer(buffer_desc(
            64,
            BufferUsage::STORAGE | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let uniform_buffer = device
        .create_buffer(buffer_desc(
            512,
            BufferUsage::UNIFORM | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let sampler = device.create_sampler(SamplerDesc::default()).unwrap();

    let binding_layout = device
        .create_binding_layout(
            BindingLayoutDesc::new()
                .with_binding(BindingDesc::new(
                    0,
                    0,
                    BindingType::StorageBuffer,
                    ShaderStageFlags::COMPUTE,
                ))
                .with_binding(
                    BindingDesc::new(
                        0,
                        1,
                        BindingType::UniformBuffer,
                        ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
                    )
                    .with_dynamic_offset(true),
                )
                .with_binding(BindingDesc::new(
                    1,
                    0,
                    BindingType::CombinedImageSampler,
                    ShaderStageFlags::FRAGMENT,
                ))
                .with_binding(BindingDesc::new(
                    1,
                    1,
                    BindingType::Sampler,
                    ShaderStageFlags::FRAGMENT,
                ))
                .with_binding(BindingDesc::new(
                    1,
                    2,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT,
                ))
                .with_binding(BindingDesc::new(
                    2,
                    0,
                    BindingType::StorageTexture,
                    ShaderStageFlags::COMPUTE,
                ))
                .with_binding(BindingDesc::new(
                    2,
                    1,
                    BindingType::InputAttachment,
                    ShaderStageFlags::FRAGMENT,
                )),
        )
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(
            PipelineLayoutDesc::new(binding_layout).with_push_constant_range(PushConstantRange {
                stages: ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: 16,
            }),
        )
        .unwrap();
    assert!(vulkan.raw_pipeline_layout(pipeline_layout).is_some());
    let compute_pipeline_layout = device
        .create_pipeline_layout(
            PipelineLayoutDesc::new(binding_layout).with_push_constant_range(PushConstantRange {
                stages: ShaderStageFlags::COMPUTE,
                offset: 0,
                size: 16,
            }),
        )
        .unwrap();
    assert!(
        vulkan
            .raw_pipeline_layout(compute_pipeline_layout)
            .is_some()
    );

    let binding_set = device.create_binding_set(binding_layout).unwrap();
    for group in 0..4 {
        assert!(vulkan.raw_binding_set(binding_set, group).is_some());
    }
    device
        .update_binding_set(
            binding_set,
            &[
                BindingSetWrite::new(
                    0,
                    0,
                    0,
                    BindingResource::Buffer {
                        buffer: storage_buffer,
                        offset: 0,
                        size: 64,
                    },
                ),
                BindingSetWrite::new(
                    0,
                    1,
                    0,
                    BindingResource::Buffer {
                        buffer: uniform_buffer,
                        offset: 0,
                        size: 256,
                    },
                ),
                BindingSetWrite::new(
                    1,
                    0,
                    0,
                    BindingResource::CombinedImageSampler {
                        view: sampled_view,
                        sampler,
                    },
                ),
                BindingSetWrite::new(1, 1, 0, BindingResource::Sampler(sampler)),
                BindingSetWrite::new(1, 2, 0, BindingResource::TextureView(sampled_view)),
                BindingSetWrite::new(2, 0, 0, BindingResource::TextureView(storage_view)),
                BindingSetWrite::new(2, 1, 0, BindingResource::TextureView(input_view)),
            ],
        )
        .unwrap();

    let color_texture = device
        .create_texture(texture_desc(
            64,
            64,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_DST,
        ))
        .unwrap();
    let color_view = color_view(&device, color_texture);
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
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();

    let mut graphics_desc = GraphicsPipelineDesc::new(pipeline_layout, vertex_shader, render_pass);
    graphics_desc.fragment_shader = Some(fragment_shader);
    graphics_desc.color_targets = vec![ColorTargetState {
        format: TextureFormat::Rgba8Unorm,
        blend: Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::SrcAlpha,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent::REPLACE,
        }),
        write_mask: Default::default(),
    }];
    graphics_desc.vertex_buffers = vec![VertexBufferLayout {
        stride: 12,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }];
    graphics_desc.primitive = PrimitiveState::default();
    graphics_desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
    graphics_desc.pipeline_cache = Some(pipeline_cache);
    let graphics_pipeline = device.create_graphics_pipeline(graphics_desc).unwrap();
    assert!(vulkan.raw_graphics_pipeline(graphics_pipeline).is_some());

    let compute_pipeline = device
        .create_compute_pipeline(
            ComputePipelineDesc::new(compute_pipeline_layout, compute_shader)
                .with_pipeline_cache(pipeline_cache),
        )
        .unwrap();
    assert!(vulkan.raw_compute_pipeline(compute_pipeline).is_some());

    let vertex_buffer = device
        .create_buffer(buffer_desc(64, BufferUsage::VERTEX | BufferUsage::COPY_DST))
        .unwrap();
    let index_buffer = device
        .create_buffer(buffer_desc(64, BufferUsage::INDEX | BufferUsage::COPY_DST))
        .unwrap();
    let indirect_buffer = device
        .create_buffer(buffer_desc(
            64,
            BufferUsage::INDIRECT | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let statistics_pool = device
        .create_query_pool(
            QueryPoolDesc::new(QueryType::PipelineStatistics, 1).with_pipeline_statistics(
                PipelineStatisticFlags::INPUT_ASSEMBLY_VERTICES
                    | PipelineStatisticFlags::VERTEX_SHADER_INVOCATIONS
                    | PipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
            ),
        )
        .unwrap();

    let graphics_list = device.create_command_list(pool).unwrap();
    device.begin_command_list(graphics_list).unwrap();
    {
        let transfer = device.begin_transfer_encoder(graphics_list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture: color_texture,
                range: resonate_rhi::SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::RENDER_TARGET,
                access_before: AccessFlags::TRANSFER_WRITE,
                access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::ColorAttachmentOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer.end().unwrap();
    }
    {
        let encoder = device
            .begin_render_pass(
                graphics_list,
                RenderPassBeginInfo {
                    framebuffer,
                    render_area: Rect2D {
                        x: 0,
                        y: 0,
                        width: 64,
                        height: 64,
                    },
                    clear_colors: vec![ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])],
                    clear_depth_stencil: None,
                },
            )
            .unwrap();
        encoder.set_graphics_pipeline(graphics_pipeline).unwrap();
        encoder.bind_binding_set(0, binding_set, &[256]).unwrap();
        encoder.bind_binding_set(1, binding_set, &[]).unwrap();
        encoder.bind_binding_set(2, binding_set, &[]).unwrap();
        encoder
            .push_constants(
                ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
                0,
                &[7u8; 16],
            )
            .unwrap();
        encoder
            .set_viewport(Viewport {
                x: 0.0,
                y: 0.0,
                width: 64.0,
                height: 64.0,
                min_depth: 0.0,
                max_depth: 1.0,
            })
            .unwrap();
        encoder
            .set_scissor(Rect2D {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            })
            .unwrap();
        encoder.set_vertex_buffer(0, vertex_buffer, 0).unwrap();
        encoder.begin_query(statistics_pool, 0).unwrap();
        encoder.draw(3, 1, 0, 0).unwrap();
        encoder
            .set_index_buffer(index_buffer, 0, IndexFormat::Uint16)
            .unwrap();
        encoder.draw_indexed(3, 1, 0, 0, 0).unwrap();
        encoder.draw_indirect(indirect_buffer, 0).unwrap();
        encoder.draw_indexed_indirect(indirect_buffer, 0).unwrap();
        encoder
            .draw_indexed_indirect_batch(indirect_buffer, 0, 2, 20)
            .unwrap();
        encoder.end_query(statistics_pool, 0).unwrap();
        encoder.end().unwrap();
    }
    device.end_command_list(graphics_list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[graphics_list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    let statistics = device
        .query_pool_statistics_results(statistics_pool, 0, 1)
        .unwrap();
    let values = statistics[0]
        .as_ref()
        .expect("pipeline statistics result is available after submission");
    assert_eq!(values.len(), 3);
    assert!(
        values[0] >= 6,
        "expected at least six input-assembly vertices, got {values:?}"
    );
    assert!(
        values[1] >= 3,
        "expected at least three vertex shader invocations, got {values:?}"
    );
    device.reset_fence(fence).unwrap();
    device.destroy_fence(fence).unwrap();

    let compute_list = device.create_command_list(pool).unwrap();
    device.begin_command_list(compute_list).unwrap();
    {
        let encoder = device.begin_compute_encoder(compute_list).unwrap();
        encoder.set_compute_pipeline(compute_pipeline).unwrap();
        encoder.bind_binding_set(0, binding_set, &[256]).unwrap();
        encoder
            .push_constants(ShaderStageFlags::COMPUTE, 0, &[3u8; 16])
            .unwrap();
        encoder.dispatch(1, 1, 1).unwrap();
        encoder.dispatch_indirect(indirect_buffer, 0).unwrap();
        encoder.end().unwrap();
    }
    device.end_command_list(compute_list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[compute_list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    device.destroy_fence(fence).unwrap();

    device.destroy_command_list(compute_list).unwrap();
    device.destroy_command_list(graphics_list).unwrap();
    device.destroy_query_pool(statistics_pool).unwrap();
    device.destroy_command_pool(pool).unwrap();
    assert!(matches!(
        device.destroy_pipeline_cache(pipeline_cache),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_graphics_pipeline(graphics_pipeline).unwrap();
    device.destroy_compute_pipeline(compute_pipeline).unwrap();
    assert!(vulkan.raw_graphics_pipeline(graphics_pipeline).is_none());
    let cache_data = device.pipeline_cache_data(pipeline_cache).unwrap();
    assert!(!cache_data.is_empty());
    let restored_cache = device
        .create_pipeline_cache(PipelineCacheDesc::new().with_initial_data(cache_data))
        .unwrap();
    let restored_pipeline = device
        .create_compute_pipeline(
            ComputePipelineDesc::new(compute_pipeline_layout, compute_shader)
                .with_pipeline_cache(restored_cache),
        )
        .unwrap();
    device.destroy_compute_pipeline(restored_pipeline).unwrap();
    device.destroy_pipeline_cache(restored_cache).unwrap();
    device.destroy_pipeline_cache(pipeline_cache).unwrap();
    assert!(vulkan.raw_pipeline_cache(pipeline_cache).is_none());
    device.destroy_binding_set(binding_set).unwrap();
    device
        .destroy_pipeline_layout(compute_pipeline_layout)
        .unwrap();
    device.destroy_pipeline_layout(pipeline_layout).unwrap();
    device.destroy_binding_layout(binding_layout).unwrap();
    device.destroy_shader_module(compute_shader).unwrap();
    device.destroy_shader_module(fragment_shader).unwrap();
    device.destroy_shader_module(vertex_shader).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(color_view).unwrap();
    device.destroy_texture(color_texture).unwrap();
    device.destroy_sampler(sampler).unwrap();
    device.destroy_texture_view(input_view).unwrap();
    device.destroy_texture(input_texture).unwrap();
    device.destroy_texture_view(storage_view).unwrap();
    device.destroy_texture(storage_texture).unwrap();
    device.destroy_texture_view(sampled_view).unwrap();
    device.destroy_texture(sampled_texture).unwrap();
    device.destroy_buffer(indirect_buffer).unwrap();
    device.destroy_buffer(index_buffer).unwrap();
    device.destroy_buffer(vertex_buffer).unwrap();
    device.destroy_buffer(uniform_buffer).unwrap();
    device.destroy_buffer(storage_buffer).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_queue(queue).unwrap();
}

#[test]
fn vulkan_static_viewport_and_scissor_render_to_readback() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan static viewport test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan static viewport test: no Vulkan physical devices");
        return;
    }
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();

    let vertex_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Vertex,
            VERTEX_SPIRV.to_vec(),
        ))
        .unwrap();
    let fragment_shader = device
        .create_shader_module(ShaderModuleDesc::new(
            "main",
            ShaderStage::Fragment,
            FRAGMENT_SPIRV.to_vec(),
        ))
        .unwrap();
    let binding_layout = device
        .create_binding_layout(BindingLayoutDesc::new())
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc::new(binding_layout))
        .unwrap();

    let target = device
        .create_texture(texture_desc(
            64,
            64,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        ))
        .unwrap();
    let target_view = color_view(&device, target);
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
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: target_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();

    let mut graphics_desc = GraphicsPipelineDesc::new(pipeline_layout, vertex_shader, render_pass);
    graphics_desc.fragment_shader = Some(fragment_shader);
    graphics_desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    graphics_desc.vertex_buffers = vec![VertexBufferLayout {
        stride: 12,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }];
    graphics_desc.rasterization.cull_mode = CullMode::None;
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
    graphics_desc.dynamic_states = Vec::new();
    let pipeline = device.create_graphics_pipeline(graphics_desc).unwrap();

    let vertices: [f32; 9] = [-1.0, -1.0, 0.0, 3.0, -1.0, 0.0, -1.0, 3.0, 0.0];
    let vertex_buffer = device
        .create_buffer(BufferDesc {
            size: 64,
            usage: BufferUsage::VERTEX,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    {
        let mut mapping = device.map_buffer(vertex_buffer, 0, 36).unwrap();
        for (index, value) in vertices.iter().enumerate() {
            mapping[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        mapping.flush().unwrap();
    }
    let readback = device
        .create_buffer(BufferDesc {
            size: 64 * 64 * 4,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::Readback,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();

    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    {
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture: target,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::RENDER_TARGET,
                access_before: AccessFlags::TRANSFER_WRITE,
                access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::ColorAttachmentOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer.end().unwrap();
    }
    {
        let encoder = device
            .begin_render_pass(
                list,
                RenderPassBeginInfo {
                    framebuffer,
                    render_area: Rect2D {
                        x: 0,
                        y: 0,
                        width: 64,
                        height: 64,
                    },
                    clear_colors: vec![ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])],
                    clear_depth_stencil: None,
                },
            )
            .unwrap();
        encoder.set_graphics_pipeline(pipeline).unwrap();
        encoder.set_vertex_buffer(0, vertex_buffer, 0).unwrap();
        encoder.draw(3, 1, 0, 0).unwrap();
        encoder.end().unwrap();
    }
    {
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture: target,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::RENDER_TARGET,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::COLOR_ATTACHMENT_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::ColorAttachmentOptimal,
                layout_after: TextureLayout::TransferSrcOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer
            .copy_texture_to_buffer(BufferTextureCopy {
                buffer: readback,
                buffer_offset: 0,
                bytes_per_row: 64 * 4,
                rows_per_image: 64,
                texture: TextureSubresourceRegion {
                    texture: target,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(64, 64, 1),
                },
            })
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();

    {
        let mapping = device.map_buffer(readback, 0, 64 * 64 * 4).unwrap();
        mapping.invalidate().unwrap();
        let center = ((32 * 64 + 32) * 4) as usize;
        let pixel = &mapping[center..center + 4];
        assert!(
            pixel[0].abs_diff(64) <= 2
                && pixel[1].abs_diff(128) <= 2
                && pixel[2].abs_diff(191) <= 2
                && pixel[3].abs_diff(255) <= 2,
            "static viewport draw produced unexpected center pixel {pixel:?}"
        );
    }

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(readback).unwrap();
    device.destroy_buffer(vertex_buffer).unwrap();
    device.destroy_graphics_pipeline(pipeline).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(target_view).unwrap();
    device.destroy_texture(target).unwrap();
    device.destroy_pipeline_layout(pipeline_layout).unwrap();
    device.destroy_binding_layout(binding_layout).unwrap();
    device.destroy_shader_module(fragment_shader).unwrap();
    device.destroy_shader_module(vertex_shader).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_queue(queue).unwrap();
}

const VERTEX_SPIRV: &[u8] = &[
    3, 2, 35, 7, 0, 5, 1, 0, 11, 0, 8, 0, 27, 0, 0, 0, 0, 0, 0, 0, 17, 0, 2, 0, 1, 0, 0, 0, 11, 0,
    6, 0, 1, 0, 0, 0, 71, 76, 83, 76, 46, 115, 116, 100, 46, 52, 53, 48, 0, 0, 0, 0, 14, 0, 3, 0,
    0, 0, 0, 0, 1, 0, 0, 0, 15, 0, 7, 0, 0, 0, 0, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 13,
    0, 0, 0, 18, 0, 0, 0, 3, 0, 3, 0, 2, 0, 0, 0, 194, 1, 0, 0, 5, 0, 4, 0, 4, 0, 0, 0, 109, 97,
    105, 110, 0, 0, 0, 0, 5, 0, 6, 0, 11, 0, 0, 0, 103, 108, 95, 80, 101, 114, 86, 101, 114, 116,
    101, 120, 0, 0, 0, 0, 6, 0, 6, 0, 11, 0, 0, 0, 0, 0, 0, 0, 103, 108, 95, 80, 111, 115, 105,
    116, 105, 111, 110, 0, 6, 0, 7, 0, 11, 0, 0, 0, 1, 0, 0, 0, 103, 108, 95, 80, 111, 105, 110,
    116, 83, 105, 122, 101, 0, 0, 0, 0, 6, 0, 7, 0, 11, 0, 0, 0, 2, 0, 0, 0, 103, 108, 95, 67, 108,
    105, 112, 68, 105, 115, 116, 97, 110, 99, 101, 0, 6, 0, 7, 0, 11, 0, 0, 0, 3, 0, 0, 0, 103,
    108, 95, 67, 117, 108, 108, 68, 105, 115, 116, 97, 110, 99, 101, 0, 5, 0, 3, 0, 13, 0, 0, 0, 0,
    0, 0, 0, 5, 0, 5, 0, 18, 0, 0, 0, 112, 111, 115, 105, 116, 105, 111, 110, 0, 0, 0, 0, 71, 0, 3,
    0, 11, 0, 0, 0, 2, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0, 0, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 72,
    0, 5, 0, 11, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0, 1, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0, 2, 0, 0,
    0, 11, 0, 0, 0, 3, 0, 0, 0, 72, 0, 5, 0, 11, 0, 0, 0, 3, 0, 0, 0, 11, 0, 0, 0, 4, 0, 0, 0, 71,
    0, 4, 0, 18, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0, 19, 0, 2, 0, 2, 0, 0, 0, 33, 0, 3, 0, 3, 0, 0,
    0, 2, 0, 0, 0, 22, 0, 3, 0, 6, 0, 0, 0, 32, 0, 0, 0, 23, 0, 4, 0, 7, 0, 0, 0, 6, 0, 0, 0, 4, 0,
    0, 0, 21, 0, 4, 0, 8, 0, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 43, 0, 4, 0, 8, 0, 0, 0, 9, 0, 0, 0, 1,
    0, 0, 0, 28, 0, 4, 0, 10, 0, 0, 0, 6, 0, 0, 0, 9, 0, 0, 0, 30, 0, 6, 0, 11, 0, 0, 0, 7, 0, 0,
    0, 6, 0, 0, 0, 10, 0, 0, 0, 10, 0, 0, 0, 32, 0, 4, 0, 12, 0, 0, 0, 3, 0, 0, 0, 11, 0, 0, 0, 59,
    0, 4, 0, 12, 0, 0, 0, 13, 0, 0, 0, 3, 0, 0, 0, 21, 0, 4, 0, 14, 0, 0, 0, 32, 0, 0, 0, 1, 0, 0,
    0, 43, 0, 4, 0, 14, 0, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 23, 0, 4, 0, 16, 0, 0, 0, 6, 0, 0, 0, 3,
    0, 0, 0, 32, 0, 4, 0, 17, 0, 0, 0, 1, 0, 0, 0, 16, 0, 0, 0, 59, 0, 4, 0, 17, 0, 0, 0, 18, 0, 0,
    0, 1, 0, 0, 0, 43, 0, 4, 0, 6, 0, 0, 0, 20, 0, 0, 0, 0, 0, 128, 63, 32, 0, 4, 0, 25, 0, 0, 0,
    3, 0, 0, 0, 7, 0, 0, 0, 54, 0, 5, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 248, 0, 2,
    0, 5, 0, 0, 0, 61, 0, 4, 0, 16, 0, 0, 0, 19, 0, 0, 0, 18, 0, 0, 0, 81, 0, 5, 0, 6, 0, 0, 0, 21,
    0, 0, 0, 19, 0, 0, 0, 0, 0, 0, 0, 81, 0, 5, 0, 6, 0, 0, 0, 22, 0, 0, 0, 19, 0, 0, 0, 1, 0, 0,
    0, 81, 0, 5, 0, 6, 0, 0, 0, 23, 0, 0, 0, 19, 0, 0, 0, 2, 0, 0, 0, 80, 0, 7, 0, 7, 0, 0, 0, 24,
    0, 0, 0, 21, 0, 0, 0, 22, 0, 0, 0, 23, 0, 0, 0, 20, 0, 0, 0, 65, 0, 5, 0, 25, 0, 0, 0, 26, 0,
    0, 0, 13, 0, 0, 0, 15, 0, 0, 0, 62, 0, 3, 0, 26, 0, 0, 0, 24, 0, 0, 0, 253, 0, 1, 0, 56, 0, 1,
    0,
];

const FRAGMENT_SPIRV: &[u8] = &[
    3, 2, 35, 7, 0, 5, 1, 0, 11, 0, 8, 0, 15, 0, 0, 0, 0, 0, 0, 0, 17, 0, 2, 0, 1, 0, 0, 0, 11, 0,
    6, 0, 1, 0, 0, 0, 71, 76, 83, 76, 46, 115, 116, 100, 46, 52, 53, 48, 0, 0, 0, 0, 14, 0, 3, 0,
    0, 0, 0, 0, 1, 0, 0, 0, 15, 0, 6, 0, 4, 0, 0, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 9,
    0, 0, 0, 16, 0, 3, 0, 4, 0, 0, 0, 7, 0, 0, 0, 3, 0, 3, 0, 2, 0, 0, 0, 194, 1, 0, 0, 5, 0, 4, 0,
    4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 5, 0, 5, 0, 9, 0, 0, 0, 111, 117, 116, 67, 111, 108,
    111, 114, 0, 0, 0, 0, 71, 0, 4, 0, 9, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0, 0, 19, 0, 2, 0, 2, 0, 0,
    0, 33, 0, 3, 0, 3, 0, 0, 0, 2, 0, 0, 0, 22, 0, 3, 0, 6, 0, 0, 0, 32, 0, 0, 0, 23, 0, 4, 0, 7,
    0, 0, 0, 6, 0, 0, 0, 4, 0, 0, 0, 32, 0, 4, 0, 8, 0, 0, 0, 3, 0, 0, 0, 7, 0, 0, 0, 59, 0, 4, 0,
    8, 0, 0, 0, 9, 0, 0, 0, 3, 0, 0, 0, 43, 0, 4, 0, 6, 0, 0, 0, 10, 0, 0, 0, 0, 0, 128, 62, 43, 0,
    4, 0, 6, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 63, 43, 0, 4, 0, 6, 0, 0, 0, 12, 0, 0, 0, 0, 0, 64, 63,
    43, 0, 4, 0, 6, 0, 0, 0, 13, 0, 0, 0, 0, 0, 128, 63, 44, 0, 7, 0, 7, 0, 0, 0, 14, 0, 0, 0, 10,
    0, 0, 0, 11, 0, 0, 0, 12, 0, 0, 0, 13, 0, 0, 0, 54, 0, 5, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0,
    0, 3, 0, 0, 0, 248, 0, 2, 0, 5, 0, 0, 0, 62, 0, 3, 0, 9, 0, 0, 0, 14, 0, 0, 0, 253, 0, 1, 0,
    56, 0, 1, 0,
];

const COMPUTE_SPIRV: &[u8] = &[
    3, 2, 35, 7, 0, 5, 1, 0, 11, 0, 8, 0, 18, 0, 0, 0, 0, 0, 0, 0, 17, 0, 2, 0, 1, 0, 0, 0, 11, 0,
    6, 0, 1, 0, 0, 0, 71, 76, 83, 76, 46, 115, 116, 100, 46, 52, 53, 48, 0, 0, 0, 0, 14, 0, 3, 0,
    0, 0, 0, 0, 1, 0, 0, 0, 15, 0, 6, 0, 5, 0, 0, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 9,
    0, 0, 0, 16, 0, 6, 0, 4, 0, 0, 0, 17, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 3, 0, 3, 0,
    2, 0, 0, 0, 194, 1, 0, 0, 5, 0, 4, 0, 4, 0, 0, 0, 109, 97, 105, 110, 0, 0, 0, 0, 5, 0, 4, 0, 7,
    0, 0, 0, 68, 97, 116, 97, 0, 0, 0, 0, 6, 0, 5, 0, 7, 0, 0, 0, 0, 0, 0, 0, 118, 97, 108, 117,
    101, 0, 0, 0, 5, 0, 4, 0, 9, 0, 0, 0, 100, 97, 116, 97, 0, 0, 0, 0, 71, 0, 3, 0, 7, 0, 0, 0, 2,
    0, 0, 0, 72, 0, 5, 0, 7, 0, 0, 0, 0, 0, 0, 0, 35, 0, 0, 0, 0, 0, 0, 0, 71, 0, 4, 0, 9, 0, 0, 0,
    33, 0, 0, 0, 0, 0, 0, 0, 71, 0, 4, 0, 9, 0, 0, 0, 34, 0, 0, 0, 0, 0, 0, 0, 71, 0, 4, 0, 17, 0,
    0, 0, 11, 0, 0, 0, 25, 0, 0, 0, 19, 0, 2, 0, 2, 0, 0, 0, 33, 0, 3, 0, 3, 0, 0, 0, 2, 0, 0, 0,
    21, 0, 4, 0, 6, 0, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 30, 0, 3, 0, 7, 0, 0, 0, 6, 0, 0, 0, 32, 0,
    4, 0, 8, 0, 0, 0, 12, 0, 0, 0, 7, 0, 0, 0, 59, 0, 4, 0, 8, 0, 0, 0, 9, 0, 0, 0, 12, 0, 0, 0,
    21, 0, 4, 0, 10, 0, 0, 0, 32, 0, 0, 0, 1, 0, 0, 0, 43, 0, 4, 0, 10, 0, 0, 0, 11, 0, 0, 0, 0, 0,
    0, 0, 43, 0, 4, 0, 6, 0, 0, 0, 12, 0, 0, 0, 42, 0, 0, 0, 32, 0, 4, 0, 13, 0, 0, 0, 12, 0, 0, 0,
    6, 0, 0, 0, 23, 0, 4, 0, 15, 0, 0, 0, 6, 0, 0, 0, 3, 0, 0, 0, 43, 0, 4, 0, 6, 0, 0, 0, 16, 0,
    0, 0, 1, 0, 0, 0, 44, 0, 6, 0, 15, 0, 0, 0, 17, 0, 0, 0, 16, 0, 0, 0, 16, 0, 0, 0, 16, 0, 0, 0,
    54, 0, 5, 0, 2, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 248, 0, 2, 0, 5, 0, 0, 0, 65, 0,
    5, 0, 13, 0, 0, 0, 14, 0, 0, 0, 9, 0, 0, 0, 11, 0, 0, 0, 62, 0, 3, 0, 14, 0, 0, 0, 12, 0, 0, 0,
    253, 0, 1, 0, 56, 0, 1, 0,
];
