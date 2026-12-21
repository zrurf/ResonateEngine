use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BindingDesc, BindingLayoutDesc, BindingResource,
    BindingSetWrite, BindingType, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    CommandPoolDesc, ComputePipelineDesc, Device, DeviceDesc, FramebufferAttachment,
    FramebufferDesc, Instance, InstanceDesc, MemoryKind, PipelineLayoutDesc, PipelineStage,
    QueryPoolDesc, QueryType, QueueKind, RhiError, ShaderModuleDesc, ShaderStage, ShaderStageFlags,
    SubresourceRange, TextureBarrier, TextureDesc, TextureDimension, TextureExtent, TextureFormat,
    TextureLayout, TextureOrigin, TextureState, TextureSubresourceRegion, TextureUsage,
    TextureViewDesc, TextureViewType,
};

fn device(validation: bool) -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: validation,
            },
        )
        .unwrap()
}

fn texture_desc(
    mip_levels: u32,
    layers: u32,
    format: TextureFormat,
    usage: TextureUsage,
) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 64,
        height: 64,
        depth_or_layers: layers,
        mip_levels,
        sample_count: 1,
        format,
        usage,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::TRANSFER,
            AccessFlags::TRANSFER_WRITE,
            TextureLayout::Undefined,
        ),
    }
}

fn texture_barrier(
    texture: resonate_rhi::TextureHandle,
    before: TextureLayout,
    after: TextureLayout,
) -> Barrier {
    Barrier::Texture(TextureBarrier {
        texture,
        range: SubresourceRange::new(0, 1, 0, 1),
        sync_before: PipelineStage::TRANSFER,
        sync_after: PipelineStage::TRANSFER,
        access_before: AccessFlags::TRANSFER_WRITE,
        access_after: AccessFlags::TRANSFER_READ,
        layout_before: before,
        layout_after: after,
        flags: BarrierFlags::NONE,
    })
}

#[test]
fn encoder_queue_compatibility_and_scope_balance_are_enforced() {
    let device = device(false);
    let transfer_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Transfer,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(transfer_pool).unwrap();
    device.begin_command_list(list).unwrap();
    assert_eq!(
        device.begin_compute_encoder(list).err(),
        Some(RhiError::EncoderUnsupportedForQueue {
            encoder: "compute",
            queue: QueueKind::Transfer,
        })
    );
    device.begin_transfer_encoder(list).unwrap().end().unwrap();
    device.end_command_list(list).unwrap();

    let graphics_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let graphics_list = device.create_command_list(graphics_pool).unwrap();
    device.begin_command_list(graphics_list).unwrap();
    let encoder = device.begin_transfer_encoder(graphics_list).unwrap();
    encoder.begin_debug_label("unclosed").unwrap();
    assert!(matches!(
        encoder.end(),
        Err(RhiError::UnbalancedEncoderScope(_))
    ));
    assert_eq!(
        device.end_command_list(graphics_list),
        Err(RhiError::EncoderStillOpen)
    );

    let query_list = device.create_command_list(graphics_pool).unwrap();
    device.begin_command_list(query_list).unwrap();
    let queries = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Occlusion,
            count: 1,
            ..Default::default()
        })
        .unwrap();
    let encoder = device.begin_compute_encoder(query_list).unwrap();
    encoder.begin_query(queries, 0).unwrap();
    assert!(matches!(
        encoder.end(),
        Err(RhiError::UnbalancedEncoderScope(_))
    ));
}

#[test]
fn texture_layouts_validate_per_list_and_commit_only_on_submit() {
    let device = device(true);
    let texture = device
        .create_texture(texture_desc(
            1,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COPY_SRC | TextureUsage::COPY_DST | TextureUsage::SAMPLED,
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
    let first = device.create_command_list(pool).unwrap();
    let second = device.create_command_list(pool).unwrap();
    device.begin_command_list(first).unwrap();
    device
        .command_barrier(
            first,
            &[texture_barrier(
                texture,
                TextureLayout::Undefined,
                TextureLayout::TransferDstOptimal,
            )],
        )
        .unwrap();
    device
        .command_barrier(
            first,
            &[texture_barrier(
                texture,
                TextureLayout::TransferDstOptimal,
                TextureLayout::ShaderReadOnlyOptimal,
            )],
        )
        .unwrap();
    device.end_command_list(first).unwrap();

    // Recording begins from committed layout (Undefined), not from another list's
    // unsubmitted simulation.
    device.begin_command_list(second).unwrap();
    device
        .command_barrier(
            second,
            &[texture_barrier(
                texture,
                TextureLayout::Undefined,
                TextureLayout::TransferDstOptimal,
            )],
        )
        .unwrap();
    device.end_command_list(second).unwrap();

    device.submit(queue, &[first], None).unwrap();
    assert_eq!(
        device.submit(queue, &[second], None),
        Err(RhiError::InvalidResourceState(
            "submitted texture barrier expected layout Undefined for mip 0 layer 0, but current layout is ShaderReadOnlyOptimal".to_string()
        ))
    );

    let discarded = device.create_command_list(pool).unwrap();
    device.begin_command_list(discarded).unwrap();
    device
        .command_barrier(
            discarded,
            &[texture_barrier(
                texture,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::TransferSrcOptimal,
            )],
        )
        .unwrap();
    device.end_command_list(discarded).unwrap();
    device.destroy_command_list(discarded).unwrap();

    let next = device.create_command_list(pool).unwrap();
    device.begin_command_list(next).unwrap();
    device
        .command_barrier(
            next,
            &[texture_barrier(
                texture,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::TransferSrcOptimal,
            )],
        )
        .unwrap();
    device.end_command_list(next).unwrap();
    device.submit(queue, &[next], None).unwrap();
}

#[test]
fn framebuffer_validation_checks_usage_mip_shape_and_resolve_usage() {
    let device = device(false);
    let render_pass = device
        .create_render_pass(resonate_rhi::RenderPassDesc {
            color_attachments: vec![resonate_rhi::ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: resonate_rhi::AttachmentLoadOp::Clear,
                store_op: resonate_rhi::AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let view_for = |texture: resonate_rhi::TextureHandle,
                    mip_levels: u32|
     -> resonate_rhi::TextureViewHandle {
        device
            .create_texture_view(TextureViewDesc {
                texture,
                view_type: TextureViewType::D2,
                format: None,
                aspect: resonate_rhi::TextureAspect::Color,
                base_mip_level: 0,
                mip_level_count: mip_levels,
                base_array_layer: 0,
                array_layer_count: 1,
            })
            .unwrap()
    };
    let framebuffer = |view: resonate_rhi::TextureViewHandle,
                       resolve: Option<resonate_rhi::TextureViewHandle>| {
        FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view,
                resolve_view: resolve,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }
    };

    let no_attachment_usage = device
        .create_texture(texture_desc(
            1,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
        ))
        .unwrap();
    assert!(matches!(
        device.create_framebuffer(framebuffer(view_for(no_attachment_usage, 1), None)),
        Err(RhiError::InvalidArgument(_))
    ));

    let multi_mip = device
        .create_texture(texture_desc(
            2,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT,
        ))
        .unwrap();
    let multi_mip_view = view_for(multi_mip, 2);
    assert!(matches!(
        device.create_framebuffer(framebuffer(multi_mip_view, None)),
        Err(RhiError::InvalidArgument(_))
    ));

    let mut msaa_desc = texture_desc(
        1,
        1,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT,
    );
    msaa_desc.sample_count = 4;
    let msaa = device.create_texture(msaa_desc).unwrap();
    let msaa_pass = device
        .create_render_pass(resonate_rhi::RenderPassDesc {
            color_attachments: vec![resonate_rhi::ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 4,
                load_op: resonate_rhi::AttachmentLoadOp::Clear,
                store_op: resonate_rhi::AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let resolve_target = device
        .create_texture(texture_desc(
            1,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsage::SAMPLED,
        ))
        .unwrap();
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass: msaa_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: view_for(msaa, 1),
                resolve_view: Some(view_for(resolve_target, 1)),
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));
}

#[test]
fn binding_alignment_freeze_and_texture_contracts_are_enforced() {
    let device = device(true);
    let buffer = device
        .create_buffer(BufferDesc {
            size: 512,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let layout = device
        .create_binding_layout(BindingLayoutDesc::new().with_binding(BindingDesc::new(
            0,
            0,
            BindingType::UniformBuffer,
            ShaderStageFlags::COMPUTE,
        )))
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
                    buffer,
                    offset: 16,
                    size: 64,
                }
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    device
        .update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                0,
                0,
                BindingResource::Buffer {
                    buffer,
                    offset: 256,
                    size: 64,
                },
            )],
        )
        .unwrap();

    let shader = device
        .create_shader_module(
            ShaderModuleDesc::new("cs_main", ShaderStage::Compute, vec![1, 2, 3])
                .with_workgroup_size([1, 1, 1]),
        )
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc::new(layout))
        .unwrap();
    let pipeline = device
        .create_compute_pipeline(ComputePipelineDesc::new(pipeline_layout, shader))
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
    let encoder = device.begin_compute_encoder(list).unwrap();
    encoder.set_compute_pipeline(pipeline).unwrap();
    encoder.bind_binding_set(0, binding_set, &[]).unwrap();
    assert_eq!(
        device.destroy_binding_set(binding_set),
        Err(RhiError::ResourceInUse(
            "binding set is referenced by a recording or executable command list"
        ))
    );
    assert!(matches!(
        device.update_binding_set(binding_set, &[]),
        Err(RhiError::ResourceInUse(_))
    ));
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    assert!(matches!(
        device.update_binding_set(binding_set, &[]),
        Err(RhiError::ResourceInUse(_))
    ));
    device.submit(queue, &[list], None).unwrap();
    device.update_binding_set(binding_set, &[]).unwrap();

    assert!(matches!(
        device.create_texture(texture_desc(
            1,
            1,
            TextureFormat::Rgba8Unorm,
            TextureUsage::DEPTH_STENCIL_ATTACHMENT,
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_texture(texture_desc(
            1,
            1,
            TextureFormat::D32Float,
            TextureUsage::STORAGE,
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut msaa_storage = texture_desc(1, 1, TextureFormat::Rgba8Unorm, TextureUsage::STORAGE);
    msaa_storage.sample_count = 4;
    assert!(matches!(
        device.create_texture(msaa_storage),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut msaa_3d = texture_desc(
        1,
        1,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT,
    );
    msaa_3d.dimension = TextureDimension::D3;
    msaa_3d.sample_count = 4;
    assert!(matches!(
        device.create_texture(msaa_3d),
        Err(RhiError::InvalidArgument(_))
    ));
}

#[test]
fn padded_rows_do_not_require_trailing_padding_after_last_row() {
    let device = device(false);
    let buffer = device
        .create_buffer(BufferDesc {
            size: 224,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let mut texture = texture_desc(1, 1, TextureFormat::Rgba8Unorm, TextureUsage::COPY_DST);
    texture.width = 8;
    texture.height = 8;
    let texture = device.create_texture(texture).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    let encoder = device.begin_transfer_encoder(list).unwrap();
    let copy = BufferTextureCopy {
        buffer,
        buffer_offset: 0,
        bytes_per_row: 64,
        rows_per_image: 4,
        texture: TextureSubresourceRegion {
            texture,
            mip_level: 0,
            array_layer: 0,
            origin: TextureOrigin::ZERO,
            extent: TextureExtent::new(8, 4, 1),
        },
    };
    encoder.copy_buffer_to_texture(copy).unwrap();
    let mut out_of_bounds = copy;
    out_of_bounds.buffer_offset = 1;
    assert!(matches!(
        encoder.copy_buffer_to_texture(out_of_bounds),
        Err(RhiError::CopyOutOfBounds {
            offset: 1,
            end: 225,
            size: 224
        })
    ));
    encoder.end().unwrap();
    assert_eq!(
        device.command_list_buffer_to_texture_copies(list).unwrap(),
        vec![copy]
    );
}
