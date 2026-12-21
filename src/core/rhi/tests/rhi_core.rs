use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, BackendKind, Barrier, BarrierFlags,
    BufferBarrier, BufferCopy, BufferDesc, BufferFill, BufferState, BufferUsage, ClearColorValue,
    ClearDepthStencilValue, ColorAttachmentDesc, CommandListState, CommandPoolDesc,
    DepthStencilAttachmentDesc, DeviceCaps, DeviceDesc, EncoderKind, FenceSignal, FenceWait,
    FramebufferAttachment, FramebufferDesc, GlobalBarrier, Instance, InstanceDesc, MemoryKind,
    PipelineStage, QueueKind, Rect2D, RenderPassBeginInfo, RenderPassDesc, ResolveAttachmentDesc,
    RhiError, SubmitInfo, TextureAspect, TextureBarrier, TextureDesc, TextureDimension,
    TextureFormat, TextureLayout, TextureState, TextureUsage, TextureViewDesc, TextureViewType,
};

fn buffer_desc(size: u64, usage: BufferUsage) -> BufferDesc {
    BufferDesc {
        size,
        usage,
        memory: MemoryKind::Upload,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

fn texture_desc() -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 256,
        height: 256,
        depth_or_layers: 1,
        mip_levels: 9,
        sample_count: 1,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    }
}

fn render_target(width: u32, height: u32, sample_count: u8, format: TextureFormat) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width,
        height,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count,
        format,
        usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    }
}

fn make_color_view(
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
fn instance_enumerates_null_adapter_and_reports_frozen_caps() {
    let instance = Instance::new(InstanceDesc::new(BackendKind::Null)).unwrap();
    assert_eq!(instance.backend(), BackendKind::Null);
    assert_eq!(instance.adapters().len(), 1);
    let adapter = &instance.adapters()[0];
    assert_eq!(adapter.backend, BackendKind::Null);
    assert_eq!(adapter.name, "Resonate Null Device");
    assert_eq!(adapter.caps, DeviceCaps::null());
    assert!(!adapter.caps.features.dynamic_rendering);
    assert_eq!(adapter.caps.limits.max_bind_groups, 4);

    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    assert_eq!(device.backend(), BackendKind::Null);
    assert_eq!(device.caps(), DeviceCaps::null());
    assert!(device.supports_queue(QueueKind::Graphics));
    assert!(device.supports_queue(QueueKind::Compute));
    assert!(device.supports_queue(QueueKind::Transfer));

    assert!(matches!(
        Instance::new(InstanceDesc::new(BackendKind::D3D12)),
        Err(RhiError::UnsupportedBackend(BackendKind::D3D12))
    ));
    assert!(matches!(
        instance.create_device(1, DeviceDesc::default()),
        Err(RhiError::AdapterNotFound { index: 1, count: 1 })
    ));
}

#[test]
fn buffers_and_textures_validate_and_recycle_generations() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();

    let desc = buffer_desc(256, BufferUsage::VERTEX | BufferUsage::COPY_DST);
    assert_eq!(
        desc.usage.bits(),
        BufferUsage::VERTEX.bits() | BufferUsage::COPY_DST.bits()
    );
    let first = device.create_buffer(desc.clone()).unwrap();
    assert!(first.is_valid());
    assert_eq!(device.buffer_desc(first).unwrap(), desc);
    assert_eq!(
        device.buffer_desc(first).unwrap().memory,
        MemoryKind::Upload
    );

    assert!(matches!(
        device.create_buffer(buffer_desc(0, BufferUsage::VERTEX)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_buffer(buffer_desc(1, BufferUsage::NONE)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_buffer(buffer_desc(u64::MAX, BufferUsage::STORAGE)),
        Err(RhiError::InvalidArgument(_))
    ));

    device.destroy_buffer(first).unwrap();
    assert!(matches!(
        device.destroy_buffer(first),
        Err(RhiError::InvalidHandle("buffer"))
    ));
    assert!(matches!(
        device.buffer_desc(first),
        Err(RhiError::InvalidHandle("buffer"))
    ));
    let second = device
        .create_buffer(buffer_desc(64, BufferUsage::STORAGE))
        .unwrap();
    assert_eq!(second.index(), first.index());
    assert_eq!(second.generation(), first.generation() + 1);
    assert!(matches!(
        device.buffer_desc(first),
        Err(RhiError::InvalidHandle("buffer"))
    ));
    assert_eq!(
        device.buffer_desc(second).unwrap().usage,
        BufferUsage::STORAGE
    );

    let desc = texture_desc();
    let texture = device.create_texture(desc.clone()).unwrap();
    assert_eq!(device.texture_desc(texture).unwrap(), desc);

    let mut bad = desc.clone();
    bad.mip_levels = 10;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = desc.clone();
    bad.sample_count = 3;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = desc.clone();
    bad.sample_count = 4;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = desc.clone();
    bad.sample_count = 4;
    bad.mip_levels = 1;
    assert!(device.create_texture(bad).is_ok());
    let mut bad = desc.clone();
    bad.dimension = TextureDimension::D1;
    bad.height = 4;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = desc.clone();
    bad.format = TextureFormat::D32Float;
    bad.usage = TextureUsage::COLOR_ATTACHMENT;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = desc;
    bad.width = 8192;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));

    device.destroy_texture(texture).unwrap();
    assert!(matches!(
        device.texture_desc(texture),
        Err(RhiError::InvalidHandle("texture"))
    ));
    assert_eq!(TextureFormat::R16Float.bytes_per_pixel(), 2);
    assert_eq!(TextureFormat::Rgba32Float.bytes_per_pixel(), 16);
}

#[test]
fn command_pools_lists_and_copy_validation_follow_state_machine() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    let src = device
        .create_buffer(buffer_desc(128, BufferUsage::COPY_SRC))
        .unwrap();
    let dst = device
        .create_buffer(buffer_desc(128, BufferUsage::COPY_DST))
        .unwrap();
    let src_only_dst = device
        .create_buffer(buffer_desc(128, BufferUsage::COPY_DST))
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Initial
    );
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 0, 16),
        Err(RhiError::CommandListNotRecording)
    ));
    assert!(matches!(
        device.end_command_list(list),
        Err(RhiError::CommandListNotRecording)
    ));

    device.begin_command_list(list).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Recording
    );
    device.command_copy_buffer(list, src, dst, 16, 32).unwrap();
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 100, 29),
        Err(RhiError::CopyOutOfBounds {
            offset: 100,
            end: 129,
            size: 128
        })
    ));
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, u64::MAX, 2),
        Err(RhiError::CopyOutOfBounds { .. })
    ));
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.command_copy_buffer(list, src_only_dst, dst, 0, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    assert_eq!(
        device.command_list_copies(list).unwrap(),
        vec![BufferCopy {
            src,
            dst,
            offset: 16,
            size: 32
        }]
    );
    device.end_command_list(list).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Executable
    );
    assert!(matches!(
        device.begin_command_list(list),
        Err(RhiError::CommandListAlreadyUsed)
    ));
    assert!(matches!(
        device.end_command_list(list),
        Err(RhiError::CommandListNotRecording)
    ));
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 0, 16),
        Err(RhiError::CommandListNotRecording)
    ));

    assert!(matches!(
        device.destroy_command_pool(pool),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_command_list(list).unwrap();
    assert!(matches!(
        device.destroy_command_list(list),
        Err(RhiError::InvalidHandle("command list"))
    ));
    device.destroy_command_pool(pool).unwrap();
    assert!(matches!(
        device.destroy_command_pool(pool),
        Err(RhiError::InvalidHandle("command pool"))
    ));
    assert!(matches!(
        device.create_command_list(pool),
        Err(RhiError::InvalidHandle("command pool"))
    ));
}

#[test]
fn queues_fences_and_submission_update_command_list_state() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let compute_queue = device.create_queue(QueueKind::Compute).unwrap();
    let graphics_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    assert_eq!(
        device.command_pool_desc(graphics_pool).unwrap().queue,
        QueueKind::Graphics
    );
    let compute_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Compute,
            thread: 1,
            frame_slot: 0,
        })
        .unwrap();
    let graphics_list = device.create_command_list(graphics_pool).unwrap();
    let compute_list = device.create_command_list(compute_pool).unwrap();
    let fence = device.create_fence().unwrap();
    assert!(!device.fence_signaled(fence).unwrap());

    assert!(matches!(
        device.submit(graphics_queue, &[graphics_list], Some(fence)),
        Err(RhiError::CommandListNotExecutable)
    ));
    let second_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 1,
        })
        .unwrap();
    let second_list = device.create_command_list(second_pool).unwrap();
    device.begin_command_list(graphics_list).unwrap();
    device.end_command_list(graphics_list).unwrap();
    device.begin_command_list(compute_list).unwrap();
    device.end_command_list(compute_list).unwrap();

    assert!(matches!(
        device.submit(graphics_queue, &[graphics_list, graphics_list], None),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.submit(graphics_queue, &[compute_list], None),
        Err(RhiError::InvalidArgument(_))
    ));
    let first = device
        .submit(graphics_queue, &[graphics_list], Some(fence))
        .unwrap();
    assert_eq!(first.0, 1);
    assert_eq!(
        device.command_list_state(graphics_list).unwrap(),
        CommandListState::Submitted
    );
    assert!(device.fence_signaled(fence).unwrap());
    assert!(matches!(
        device.submit(graphics_queue, &[graphics_list], None),
        Err(RhiError::CommandListAlreadyUsed)
    ));
    device.reset_fence(fence).unwrap();
    assert!(!device.fence_signaled(fence).unwrap());

    device.begin_command_list(second_list).unwrap();
    device.end_command_list(second_list).unwrap();
    let second = device
        .submit(graphics_queue, &[second_list], Some(fence))
        .unwrap();
    assert_eq!(second.0, 2);
    assert!(device.fence_signaled(fence).unwrap());
    let compute_submit = device.submit(compute_queue, &[compute_list], None).unwrap();
    assert_eq!(compute_submit.0, 3);

    assert!(matches!(
        device.submit(graphics_queue, &[second_list], None),
        Err(RhiError::CommandListAlreadyUsed)
    ));
    assert!(matches!(device.destroy_fence(fence), Ok(())));
    assert!(matches!(
        device.fence_signaled(fence),
        Err(RhiError::InvalidHandle("fence"))
    ));
    assert!(matches!(device.destroy_queue(graphics_queue), Ok(())));
    assert!(matches!(
        device.destroy_queue(graphics_queue),
        Err(RhiError::InvalidHandle("queue"))
    ));
}

#[test]
fn rejects_overlapping_self_copy() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    let buffer = device
        .create_buffer(buffer_desc(
            64,
            BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
        ))
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    assert!(matches!(
        device.command_copy_buffer(list, buffer, buffer, 0, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    device.end_command_list(list).unwrap();
}

#[test]
fn timeline_fences_and_submit_info_track_values() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    assert!(device.validation_enabled());
    assert!(device.caps().features.timeline_semaphores);
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    let timeline = device.create_timeline_fence(4).unwrap();
    assert_eq!(device.fence_value(timeline).unwrap(), 4);
    assert!(device.wait_fence(timeline, 4).is_ok());
    assert!(matches!(
        device.wait_fence(timeline, 5),
        Err(RhiError::FenceNotSignaled {
            requested: 5,
            completed: 4
        })
    ));
    assert!(matches!(
        device.reset_fence(timeline),
        Err(RhiError::InvalidArgument(_))
    ));

    device.begin_command_list(list).unwrap();
    device.end_command_list(list).unwrap();
    let unsatisfied = SubmitInfo {
        queue,
        command_lists: vec![list],
        waits: vec![FenceWait {
            fence: timeline,
            value: 5,
        }],
        signal: Some(FenceSignal {
            fence: timeline,
            value: 6,
        }),
        presentation: None,
    };
    assert!(matches!(
        device.submit_with_info(unsatisfied),
        Err(RhiError::FenceNotSignaled {
            requested: 5,
            completed: 4
        })
    ));
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Executable
    );

    let first = SubmitInfo {
        queue,
        command_lists: vec![list],
        waits: vec![FenceWait {
            fence: timeline,
            value: 4,
        }],
        signal: Some(FenceSignal {
            fence: timeline,
            value: 7,
        }),
        presentation: None,
    };
    assert_eq!(device.submit_with_info(first).unwrap().0, 1);
    assert_eq!(device.fence_value(timeline).unwrap(), 7);
    assert!(device.wait_fence(timeline, 7).is_ok());
    assert!(matches!(
        device.wait_fence(timeline, 8),
        Err(RhiError::FenceNotSignaled {
            requested: 8,
            completed: 7
        })
    ));

    device.reset_command_pool(pool).unwrap();
    device.begin_command_list(list).unwrap();
    device.end_command_list(list).unwrap();
    let non_monotonic = SubmitInfo {
        queue,
        command_lists: vec![list],
        waits: Vec::new(),
        signal: Some(FenceSignal {
            fence: timeline,
            value: 7,
        }),
        presentation: None,
    };
    assert!(matches!(
        device.submit_with_info(non_monotonic),
        Err(RhiError::InvalidArgument(_))
    ));
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Executable
    );
    let second = SubmitInfo {
        queue,
        command_lists: vec![list],
        waits: vec![FenceWait {
            fence: timeline,
            value: 7,
        }],
        signal: Some(FenceSignal {
            fence: timeline,
            value: 9,
        }),
        presentation: None,
    };
    assert_eq!(device.submit_with_info(second).unwrap().0, 2);
    assert_eq!(device.fence_value(timeline).unwrap(), 9);

    device.reset_command_pool(pool).unwrap();
    device.begin_command_list(list).unwrap();
    device.end_command_list(list).unwrap();
    assert!(matches!(
        device.submit(queue, &[list], Some(timeline)),
        Err(RhiError::InvalidArgument(_))
    ));
    let binary = device.create_fence().unwrap();
    assert!(matches!(
        device.wait_fence(binary, 1),
        Err(RhiError::FenceNotSignaled {
            requested: 1,
            completed: 0
        })
    ));
    let third = device.submit(queue, &[list], Some(binary)).unwrap();
    assert_eq!(third.0, 3);
    assert_eq!(device.fence_value(binary).unwrap(), 1);
    assert!(device.fence_signaled(binary).unwrap());
    device.wait_fence(binary, 1).unwrap();
    assert!(matches!(
        device.wait_fence(binary, 2),
        Err(RhiError::InvalidArgument(_))
    ));
}

#[test]
fn command_pool_reset_recycles_lists_and_rejects_unfinished() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let src = device
        .create_buffer(buffer_desc(64, BufferUsage::COPY_SRC))
        .unwrap();
    let dst = device
        .create_buffer(buffer_desc(64, BufferUsage::COPY_DST))
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    let spare = device.create_command_list(pool).unwrap();

    device.begin_command_list(list).unwrap();
    device.command_copy_buffer(list, src, dst, 0, 16).unwrap();
    assert!(matches!(
        device.reset_command_pool(pool),
        Err(RhiError::ResourceInUse(_))
    ));
    device.end_command_list(list).unwrap();
    assert!(matches!(
        device.reset_command_pool(pool),
        Err(RhiError::ResourceInUse(_))
    ));
    device.submit(queue, &[list], None).unwrap();
    device.reset_command_pool(pool).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Initial
    );
    assert!(device.command_list_copies(list).unwrap().is_empty());
    assert_eq!(
        device.command_list_state(spare).unwrap(),
        CommandListState::Initial
    );

    device.begin_command_list(list).unwrap();
    device.command_copy_buffer(list, src, dst, 8, 16).unwrap();
    device.end_command_list(list).unwrap();
    let second = device.submit(queue, &[list], None).unwrap();
    assert_eq!(second.0, 2);
    assert_eq!(device.command_list_copies(list).unwrap().len(), 1);

    device.destroy_command_list(list).unwrap();
    assert!(matches!(
        device.destroy_command_pool(pool),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_command_list(spare).unwrap();
    device.destroy_command_pool(pool).unwrap();
}

#[test]
fn render_pass_framebuffers_and_encoders_validate_commands() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    let target = device
        .create_texture(render_target(64, 64, 1, TextureFormat::Rgba8Unorm))
        .unwrap();
    let view = make_color_view(&device, target);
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
                view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();
    assert!(matches!(
        device.destroy_texture_view(view),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_texture(target),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_render_pass(render_pass),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass,
            width: 128,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));

    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    let src = device
        .create_buffer(buffer_desc(64, BufferUsage::COPY_SRC))
        .unwrap();
    let dst = device
        .create_buffer(buffer_desc(64, BufferUsage::COPY_DST))
        .unwrap();
    device.begin_command_list(list).unwrap();

    let valid_info = RenderPassBeginInfo {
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
    let missing_clear = RenderPassBeginInfo {
        framebuffer,
        render_area: valid_info.render_area,
        clear_colors: Vec::new(),
        clear_depth_stencil: None,
    };
    assert!(matches!(
        device.begin_render_pass(list, missing_clear),
        Err(RhiError::InvalidArgument(_))
    ));
    let bad_area = RenderPassBeginInfo {
        framebuffer,
        render_area: Rect2D {
            x: 32,
            y: 0,
            width: 64,
            height: 64,
        },
        clear_colors: valid_info.clear_colors.clone(),
        clear_depth_stencil: None,
    };
    assert!(matches!(
        device.begin_render_pass(list, bad_area),
        Err(RhiError::InvalidArgument(_))
    ));

    let render_encoder = device.begin_render_pass(list, valid_info).unwrap();
    assert_eq!(
        device.command_list_encoder(list).unwrap(),
        Some(EncoderKind::RenderPass)
    );
    assert!(matches!(
        device.begin_compute_encoder(list),
        Err(RhiError::EncoderAlreadyOpen)
    ));
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 0, 16),
        Err(RhiError::InvalidCommandForEncoder {
            encoder: "render pass",
            ..
        })
    ));
    assert!(matches!(
        device.command_barrier(
            list,
            &[Barrier::Global(GlobalBarrier {
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::TRANSFER_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
            })]
        ),
        Err(RhiError::InvalidCommandForEncoder {
            encoder: "render pass",
            ..
        })
    ));
    assert!(matches!(
        device.end_command_list(list),
        Err(RhiError::EncoderStillOpen)
    ));
    render_encoder.end().unwrap();
    assert_eq!(device.command_list_encoder(list).unwrap(), None);
    assert_eq!(device.command_list_render_passes(list).unwrap().len(), 1);

    let compute_encoder = device.begin_compute_encoder(list).unwrap();
    assert_eq!(
        device.command_list_encoder(list).unwrap(),
        Some(EncoderKind::Compute)
    );
    assert!(matches!(
        device.command_copy_buffer(list, src, dst, 0, 16),
        Err(RhiError::InvalidCommandForEncoder {
            encoder: "compute",
            ..
        })
    ));
    compute_encoder
        .barrier(&[Barrier::Global(GlobalBarrier {
            sync_before: PipelineStage::COMPUTE_SHADER,
            sync_after: PipelineStage::COMPUTE_SHADER,
            access_before: AccessFlags::SHADER_STORAGE_WRITE,
            access_after: AccessFlags::SHADER_STORAGE_READ,
        })])
        .unwrap();
    compute_encoder.end().unwrap();

    let transfer_encoder = device.begin_transfer_encoder(list).unwrap();
    assert_eq!(
        device.command_list_encoder(list).unwrap(),
        Some(EncoderKind::Transfer)
    );
    transfer_encoder.copy_buffer(src, dst, 0, 16).unwrap();
    transfer_encoder
        .fill_buffer(dst, 16, 8, 0xAAAA_AAAA)
        .unwrap();
    assert!(matches!(
        transfer_encoder.fill_buffer(dst, 4, 6, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        transfer_encoder.fill_buffer(dst, 60, 8, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    let bad_barrier = Barrier::Buffer(BufferBarrier {
        buffer: dst,
        offset: 60,
        size: Some(8),
        sync_before: PipelineStage::TRANSFER,
        sync_after: PipelineStage::TRANSFER,
        access_before: AccessFlags::TRANSFER_READ,
        access_after: AccessFlags::TRANSFER_WRITE,
    });
    assert!(matches!(
        transfer_encoder.barrier(&[bad_barrier]),
        Err(RhiError::InvalidArgument(_))
    ));
    let bad_texture_range = Barrier::Texture(TextureBarrier {
        texture: target,
        range: resonate_rhi::SubresourceRange::new(0, 2, 0, 1),
        sync_before: PipelineStage::RENDER_TARGET,
        sync_after: PipelineStage::FRAGMENT_SHADER,
        access_before: AccessFlags::COLOR_ATTACHMENT_WRITE,
        access_after: AccessFlags::SHADER_SAMPLED_READ,
        layout_before: TextureLayout::ColorAttachmentOptimal,
        layout_after: TextureLayout::ShaderReadOnlyOptimal,
        flags: BarrierFlags::NONE,
    });
    assert!(matches!(
        transfer_encoder.barrier(&[bad_texture_range]),
        Err(RhiError::InvalidArgument(_))
    ));
    let good_barrier = Barrier::Buffer(BufferBarrier {
        buffer: dst,
        offset: 0,
        size: Some(16),
        sync_before: PipelineStage::TRANSFER,
        sync_after: PipelineStage::TRANSFER,
        access_before: AccessFlags::TRANSFER_READ,
        access_after: AccessFlags::TRANSFER_WRITE,
    });
    transfer_encoder.barrier(&[good_barrier]).unwrap();
    transfer_encoder.end().unwrap();

    assert_eq!(device.command_list_copies(list).unwrap().len(), 1);
    assert_eq!(
        device.command_list_fills(list).unwrap(),
        vec![BufferFill {
            buffer: dst,
            offset: 16,
            size: 8,
            data: 0xAAAA_AAAA
        }]
    );
    assert_eq!(device.command_list_barriers(list).unwrap().len(), 2);
    assert_eq!(device.command_list_encoder(list).unwrap(), None);
    device.end_command_list(list).unwrap();

    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(view).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_texture(target).unwrap();
}

#[test]
fn texture_views_and_msaa_render_targets_validate_topology() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();

    let color = device
        .create_texture(render_target(32, 32, 1, TextureFormat::Rgba8Unorm))
        .unwrap();
    let bad_view = TextureViewDesc {
        texture: color,
        view_type: TextureViewType::D2,
        format: None,
        aspect: TextureAspect::Color,
        base_mip_level: 0,
        mip_level_count: 2,
        base_array_layer: 0,
        array_layer_count: 1,
    };
    assert!(matches!(
        device.create_texture_view(bad_view),
        Err(RhiError::InvalidArgument(_))
    ));
    let bad_format = TextureViewDesc {
        texture: color,
        view_type: TextureViewType::D2,
        format: Some(TextureFormat::R8Unorm),
        aspect: TextureAspect::Color,
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    };
    assert!(matches!(
        device.create_texture_view(bad_format),
        Err(RhiError::InvalidArgument(_))
    ));
    let reinterpreted = device
        .create_texture_view(TextureViewDesc {
            texture: color,
            view_type: TextureViewType::D2,
            format: Some(TextureFormat::Bgra8Unorm),
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    assert_eq!(
        device.texture_view_format(reinterpreted).unwrap(),
        TextureFormat::Bgra8Unorm
    );
    let bad_cube = device.create_texture_view(TextureViewDesc {
        texture: color,
        view_type: TextureViewType::Cube,
        format: None,
        aspect: TextureAspect::Color,
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 6,
    });
    assert!(matches!(bad_cube, Err(RhiError::InvalidArgument(_))));
    let bad_aspect = device.create_texture_view(TextureViewDesc {
        texture: color,
        view_type: TextureViewType::D2,
        format: None,
        aspect: TextureAspect::Depth,
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    });
    assert!(matches!(bad_aspect, Err(RhiError::InvalidArgument(_))));

    let color_view = make_color_view(&device, color);
    let render_pass = device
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
    let mismatch = device.create_framebuffer(FramebufferDesc {
        render_pass,
        width: 32,
        height: 32,
        layers: 1,
        color_attachments: vec![FramebufferAttachment {
            view: reinterpreted,
            resolve_view: None,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
    });
    assert!(matches!(mismatch, Err(RhiError::InvalidArgument(_))));
    let resolve_without_msaa = device.create_framebuffer(FramebufferDesc {
        render_pass,
        width: 32,
        height: 32,
        layers: 1,
        color_attachments: vec![FramebufferAttachment {
            view: color_view,
            resolve_view: Some(color_view),
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
    });
    assert!(matches!(
        resolve_without_msaa,
        Err(RhiError::InvalidArgument(_))
    ));

    let msaa_texture = device
        .create_texture(render_target(64, 64, 4, TextureFormat::Rgba8Unorm))
        .unwrap();
    let msaa_view = make_color_view(&device, msaa_texture);
    let resolve_texture = device
        .create_texture(render_target(64, 64, 1, TextureFormat::Rgba8Unorm))
        .unwrap();
    let resolve_view = make_color_view(&device, resolve_texture);
    let msaa_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 4,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: Some(DepthStencilAttachmentDesc {
                format: TextureFormat::D32Float,
                sample_count: 4,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::DontCare,
                stencil_load_op: None,
                stencil_store_op: None,
                resolve_format: None,
                depth_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
                stencil_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
            }),
            input_attachments: Vec::new(),
            resolve_attachments: vec![ResolveAttachmentDesc {
                color_attachment: 0,
                format: TextureFormat::Rgba8Unorm,
            }],
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let depth_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 4,
            format: TextureFormat::D32Float,
            usage: TextureUsage::DEPTH_STENCIL_ATTACHMENT,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let depth_view = device
        .create_texture_view(TextureViewDesc {
            texture: depth_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Depth,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass: msaa_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: msaa_view,
                resolve_view: Some(resolve_view),
            }],
            depth_stencil: Some(FramebufferAttachment {
                view: depth_view,
                resolve_view: None,
            }),
            input_attachments: Vec::new(),
        })
        .unwrap();

    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    let missing_depth = RenderPassBeginInfo {
        framebuffer,
        render_area: Rect2D {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        },
        clear_colors: vec![ClearColorValue::Float([0.0; 4])],
        clear_depth_stencil: None,
    };
    assert!(matches!(
        device.begin_render_pass(list, missing_depth),
        Err(RhiError::InvalidArgument(_))
    ));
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
                clear_colors: vec![ClearColorValue::Float([0.0; 4])],
                clear_depth_stencil: Some(ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                }),
            },
        )
        .unwrap();
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(depth_view).unwrap();
    device.destroy_texture_view(msaa_view).unwrap();
    device.destroy_texture_view(resolve_view).unwrap();
    device.destroy_render_pass(msaa_pass).unwrap();
}

#[test]
fn memoryless_transient_texture_contract_is_validated() {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    assert!(device.caps().features.memoryless_attachments);

    let lazy_buffer = device.create_buffer(BufferDesc {
        size: 16,
        usage: BufferUsage::STORAGE,
        memory: MemoryKind::Lazy,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    });
    assert!(matches!(lazy_buffer, Err(RhiError::InvalidArgument(_))));

    let transient = TextureDesc {
        dimension: TextureDimension::D2,
        width: 16,
        height: 16,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::TRANSIENT_ATTACHMENT,
        memory: MemoryKind::Lazy,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    };
    let texture = device.create_texture(transient.clone()).unwrap();
    assert_eq!(device.texture_desc(texture).unwrap(), transient);

    let mut bad = transient.clone();
    bad.memory = MemoryKind::DeviceLocal;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = transient.clone();
    bad.usage = TextureUsage::COLOR_ATTACHMENT;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = transient.clone();
    bad.usage = TextureUsage::TRANSIENT_ATTACHMENT;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = transient.clone();
    bad.usage =
        TextureUsage::TRANSIENT_ATTACHMENT | TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad = transient.clone();
    bad.usage = TextureUsage::TRANSIENT_ATTACHMENT
        | TextureUsage::COLOR_ATTACHMENT
        | TextureUsage::COPY_DST;
    assert!(matches!(
        device.create_texture(bad),
        Err(RhiError::InvalidArgument(_))
    ));

    let view = make_color_view(&device, texture);
    let make_pass = |load_op, store_op| RenderPassDesc {
        color_attachments: vec![ColorAttachmentDesc {
            format: TextureFormat::Rgba8Unorm,
            sample_count: 1,
            load_op,
            store_op,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
        resolve_attachments: Vec::new(),
        subpass_count: 1,
        subpass_dependencies: Vec::new(),
        subpass_attachments: Vec::new(),
    };
    let framebuffer_for = |render_pass| FramebufferDesc {
        render_pass,
        width: 16,
        height: 16,
        layers: 1,
        color_attachments: vec![FramebufferAttachment {
            view,
            resolve_view: None,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
    };

    let load_pass = device
        .create_render_pass(make_pass(
            AttachmentLoadOp::Load,
            AttachmentStoreOp::DontCare,
        ))
        .unwrap();
    assert!(matches!(
        device.create_framebuffer(framebuffer_for(load_pass)),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_render_pass(load_pass).unwrap();

    let store_pass = device
        .create_render_pass(make_pass(AttachmentLoadOp::Clear, AttachmentStoreOp::Store))
        .unwrap();
    assert!(matches!(
        device.create_framebuffer(framebuffer_for(store_pass)),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_render_pass(store_pass).unwrap();

    let transient_pass = device
        .create_render_pass(make_pass(
            AttachmentLoadOp::Clear,
            AttachmentStoreOp::DontCare,
        ))
        .unwrap();
    let framebuffer = device
        .create_framebuffer(framebuffer_for(transient_pass))
        .unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_render_pass(transient_pass).unwrap();
    device.destroy_texture_view(view).unwrap();
    device.destroy_texture(texture).unwrap();
}
