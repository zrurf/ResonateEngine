use resonate_rhi::{
    AccessFlags, AddressMode, AttachmentLoadOp, AttachmentStoreOp, BackendKind, Barrier,
    BarrierFlags, BorderColor, BufferBarrier, BufferDesc, BufferState, BufferTextureCopy,
    BufferUsage, ClearColorValue, ColorAttachmentDesc, CommandListState, CommandPoolDesc,
    CompareOp, DeviceDesc, FenceSignal, FenceWait, FramebufferAttachment, FramebufferDesc,
    GlobalBarrier, Instance, MemoryKind, PipelineStage, QueueKind, Rect2D, RenderPassBeginInfo,
    RenderPassDesc, RhiError, SamplerDesc, SubmitInfo, SubpassDependencyDesc,
    SubpassDependencyEndpoint, SubpassDependencyRegion, SubresourceRange, TextureAspect,
    TextureBarrier, TextureClear, TextureClearValue, TextureCopy, TextureDesc, TextureDimension,
    TextureExtent, TextureFormat, TextureLayout, TextureOrigin, TextureResolve, TextureState,
    TextureSubresourceRegion, TextureUsage, TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_instance_enumerates_adapters_and_creates_device_with_queues() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan test: no Vulkan loader available");
        return;
    };
    assert_eq!(instance.backend(), BackendKind::Vulkan);
    let vulkan_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    assert!(!vulkan_instance.raw_instance().is_null());
    assert_ne!(vulkan_instance.loader_version(), 0);
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan device test: no Vulkan physical devices");
        return;
    }
    for adapter in instance.adapters() {
        assert_eq!(adapter.backend, BackendKind::Vulkan);
        assert!(!adapter.name.is_empty());
        assert!(adapter.caps.queue_support.graphics);
        assert!(adapter.caps.queue_support.compute);
        assert!(adapter.caps.queue_support.transfer);
    }
    assert!(vulkan_instance.physical_device(0).is_some());
    assert_ne!(vulkan_instance.adapter_api_version(0).unwrap(), 0);
    assert!(vulkan_instance.physical_device(99).is_none());
    assert!(matches!(
        instance.create_device(99, DeviceDesc::default()),
        Err(RhiError::AdapterNotFound { index: 99, .. })
    ));

    let device = instance.create_device(0, DeviceDesc::default()).unwrap();
    assert_eq!(device.backend(), BackendKind::Vulkan);
    let backend = device.backend_device().unwrap();
    assert_eq!(backend.backend_kind(), BackendKind::Vulkan);
    let vulkan = resonate_rhi_vulkan::vulkan_device(&device).unwrap();
    assert!(!vulkan.raw_device().is_null());
    assert!(!vulkan.physical_device().is_null());
    assert!(vulkan.queue_family_index() < u32::MAX);
    assert_ne!(vulkan.queue_family_flags() & 1, 0);

    for kind in [QueueKind::Graphics, QueueKind::Compute, QueueKind::Transfer] {
        let queue = device.create_queue(kind).unwrap();
        assert_eq!(device.queue_kind(queue).unwrap(), kind);
        assert!(vulkan.raw_queue(queue).is_some());
        assert!(vulkan.raw_queue_for_kind(kind).is_some());
        device.destroy_queue(queue).unwrap();
        assert!(matches!(
            device.queue_kind(queue),
            Err(RhiError::InvalidHandle("queue"))
        ));
    }

    let state = BufferState::new(PipelineStage::NONE, AccessFlags::NONE);
    let device_local = device
        .create_buffer(BufferDesc {
            size: 256,
            usage: BufferUsage::UNIFORM | BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: state,
        })
        .unwrap();
    assert!(vulkan.raw_buffer(device_local).is_some());
    assert!(vulkan.raw_buffer_memory(device_local).is_some());
    assert!(vulkan.buffer_allocation_size(device_local).unwrap() >= 256);
    assert!(vulkan.buffer_memory_type_index(device_local).unwrap() < 32);
    device.destroy_buffer(device_local).unwrap();
    assert!(vulkan.raw_buffer(device_local).is_none());
    assert!(matches!(
        device.buffer_desc(device_local),
        Err(RhiError::InvalidHandle("buffer"))
    ));

    let upload = device
        .create_buffer(BufferDesc {
            size: 128,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: state,
        })
        .unwrap();
    let readback = device
        .create_buffer(BufferDesc {
            size: 128,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::Readback,
            initial_state: state,
        })
        .unwrap();
    assert!(vulkan.raw_buffer(upload).is_some());
    assert!(vulkan.raw_buffer(readback).is_some());
    assert_ne!(
        vulkan.buffer_memory_type_index(upload),
        vulkan.buffer_memory_type_index(readback)
    );
    device.destroy_buffer(upload).unwrap();
    device.destroy_buffer(readback).unwrap();

    let image_state = TextureState::new(
        PipelineStage::NONE,
        AccessFlags::NONE,
        TextureLayout::Undefined,
    );
    let color_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 2,
            sample_count: 1,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: image_state,
        })
        .unwrap();
    assert!(vulkan.raw_image(color_texture).is_some());
    assert!(vulkan.raw_image_memory(color_texture).is_some());
    assert!(vulkan.image_allocation_size(color_texture).unwrap() > 0);
    assert!(vulkan.image_memory_type_index(color_texture).unwrap() < 32);
    let color_view = device
        .create_texture_view(TextureViewDesc {
            texture: color_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 2,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    assert!(vulkan.raw_image_view(color_view).is_some());
    assert!(matches!(
        device.destroy_texture(color_texture),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_texture_view(color_view).unwrap();
    assert!(vulkan.raw_image_view(color_view).is_none());
    device.destroy_texture(color_texture).unwrap();
    assert!(vulkan.raw_image(color_texture).is_none());

    let cube_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 6,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: image_state,
        })
        .unwrap();
    let cube_view = device
        .create_texture_view(TextureViewDesc {
            texture: cube_texture,
            view_type: TextureViewType::Cube,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 6,
        })
        .unwrap();
    assert!(vulkan.raw_image_view(cube_view).is_some());
    device.destroy_texture_view(cube_view).unwrap();
    device.destroy_texture(cube_texture).unwrap();

    let depth_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::D32Float,
            usage: TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: image_state,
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
    assert!(vulkan.raw_image_view(depth_view).is_some());
    device.destroy_texture_view(depth_view).unwrap();
    device.destroy_texture(depth_texture).unwrap();

    let sampler = device.create_sampler(SamplerDesc::default()).unwrap();
    assert!(vulkan.raw_sampler(sampler).is_some());
    let anisotropy_supported = instance.adapters()[0].caps.features.sampler_anisotropy;
    let custom_sampler_result = device.create_sampler(SamplerDesc {
        max_anisotropy: 4,
        compare: Some(CompareOp::LessOrEqual),
        address_u: AddressMode::ClampToBorder,
        border_color: BorderColor::OpaqueWhite,
        lod_max_clamp: 8.0,
        ..SamplerDesc::default()
    });
    if anisotropy_supported {
        let custom_sampler = custom_sampler_result.unwrap();
        assert!(vulkan.raw_sampler(custom_sampler).is_some());
        device.destroy_sampler(custom_sampler).unwrap();
        assert!(vulkan.raw_sampler(custom_sampler).is_none());
    } else {
        assert!(matches!(
            custom_sampler_result,
            Err(RhiError::UnsupportedFeature {
                feature: "sampler anisotropy"
            })
        ));
    }
    device.destroy_sampler(sampler).unwrap();
    assert!(vulkan.raw_sampler(sampler).is_none());

    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    assert!(vulkan.raw_command_pool(pool).is_some());
    let list = device.create_command_list(pool).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Initial
    );
    assert!(vulkan.raw_command_list(list).is_some());
    device.begin_command_list(list).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Recording
    );
    device.end_command_list(list).unwrap();
    assert_eq!(
        device.command_list_state(list).unwrap(),
        CommandListState::Executable
    );
    device.destroy_command_list(list).unwrap();
    assert!(vulkan.raw_command_list(list).is_none());
    assert!(matches!(
        device.destroy_command_list(list),
        Err(RhiError::InvalidHandle("command list"))
    ));
    device.reset_command_pool(pool).unwrap();
    device.destroy_command_pool(pool).unwrap();
    assert!(vulkan.raw_command_pool(pool).is_none());
    assert!(matches!(
        device.create_command_list(pool),
        Err(RhiError::InvalidHandle("command pool"))
    ));

    let fence = device.create_fence().unwrap();
    assert!(!device.fence_signaled(fence).unwrap());
    assert_eq!(device.fence_value(fence).unwrap(), 0);
    assert_eq!(vulkan.is_timeline_fence(fence), Some(false));
    assert!(vulkan.raw_fence(fence).is_some());
    device.wait_fence(fence, 0).unwrap();
    device.reset_fence(fence).unwrap();
    device.destroy_fence(fence).unwrap();
    assert!(vulkan.raw_fence(fence).is_none());
    assert!(matches!(
        device.fence_value(fence),
        Err(RhiError::InvalidHandle("fence"))
    ));

    if instance.adapters()[0].caps.features.timeline_semaphores {
        let timeline = device.create_timeline_fence(7).unwrap();
        assert_eq!(vulkan.is_timeline_fence(timeline), Some(true));
        assert_eq!(device.fence_value(timeline).unwrap(), 7);
        assert!(device.fence_signaled(timeline).unwrap());
        device.wait_fence(timeline, 7).unwrap();
        assert_eq!(device.fence_value(timeline).unwrap(), 7);
        assert!(vulkan.raw_timeline_semaphore(timeline).is_some());
        device.destroy_fence(timeline).unwrap();
        assert!(vulkan.raw_fence(timeline).is_none());
    }

    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let submit_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let submit_list = device.create_command_list(submit_pool).unwrap();
    device.begin_command_list(submit_list).unwrap();
    device.end_command_list(submit_list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[submit_list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    assert!(device.fence_signaled(fence).unwrap());
    assert_eq!(device.fence_value(fence).unwrap(), 1);
    device.reset_fence(fence).unwrap();
    assert!(!device.fence_signaled(fence).unwrap());
    assert!(matches!(
        device.begin_command_list(submit_list),
        Err(RhiError::CommandListAlreadyUsed)
    ));
    device.destroy_command_list(submit_list).unwrap();
    device.destroy_fence(fence).unwrap();
    device.reset_command_pool(submit_pool).unwrap();

    if instance.adapters()[0].caps.features.timeline_semaphores {
        let timeline = device.create_timeline_fence(0).unwrap();
        let first_list = device.create_command_list(submit_pool).unwrap();
        device.begin_command_list(first_list).unwrap();
        device.end_command_list(first_list).unwrap();
        device
            .submit_with_info(SubmitInfo {
                queue,
                command_lists: vec![first_list],
                waits: Vec::new(),
                signal: Some(FenceSignal {
                    fence: timeline,
                    value: 5,
                }),
                presentation: None,
            })
            .unwrap();
        device.wait_fence(timeline, 5).unwrap();
        assert!(device.fence_value(timeline).unwrap() >= 5);

        let second_list = device.create_command_list(submit_pool).unwrap();
        device.begin_command_list(second_list).unwrap();
        device.end_command_list(second_list).unwrap();
        device
            .submit_with_info(SubmitInfo {
                queue,
                command_lists: vec![second_list],
                waits: vec![FenceWait {
                    fence: timeline,
                    value: 5,
                }],
                signal: Some(FenceSignal {
                    fence: timeline,
                    value: 9,
                }),
                presentation: None,
            })
            .unwrap();
        device.wait_fence(timeline, 9).unwrap();
        assert!(device.fence_value(timeline).unwrap() >= 9);
        assert!(device.fence_signaled(timeline).unwrap());
        device.destroy_command_list(first_list).unwrap();
        device.destroy_command_list(second_list).unwrap();
        device.destroy_fence(timeline).unwrap();
    }
    device.reset_command_pool(submit_pool).unwrap();

    let barrier_buffer = device
        .create_buffer(BufferDesc {
            size: 256,
            usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let barrier_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 8,
            height: 8,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COPY_SRC | TextureUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::TRANSFER,
                AccessFlags::TRANSFER_WRITE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let barrier_list = device.create_command_list(submit_pool).unwrap();
    device.begin_command_list(barrier_list).unwrap();
    let barriers = [
        Barrier::Global(GlobalBarrier {
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::TRANSFER,
            access_before: AccessFlags::TRANSFER_WRITE,
            access_after: AccessFlags::TRANSFER_READ,
        }),
        Barrier::Buffer(BufferBarrier {
            buffer: barrier_buffer,
            offset: 0,
            size: None,
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::TRANSFER,
            access_before: AccessFlags::TRANSFER_WRITE,
            access_after: AccessFlags::TRANSFER_READ,
        }),
        Barrier::Texture(TextureBarrier {
            texture: barrier_texture,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::TRANSFER,
            access_before: AccessFlags::TRANSFER_WRITE,
            access_after: AccessFlags::TRANSFER_READ,
            layout_before: TextureLayout::Undefined,
            layout_after: TextureLayout::TransferDstOptimal,
            flags: BarrierFlags::NONE,
        }),
    ];
    let encoder = device.begin_transfer_encoder(barrier_list).unwrap();
    encoder.barrier(&barriers).unwrap();
    encoder.end().unwrap();
    device.end_command_list(barrier_list).unwrap();
    assert_eq!(device.command_list_barriers(barrier_list).unwrap().len(), 3);
    let barrier_fence = device.create_fence().unwrap();
    device
        .submit(queue, &[barrier_list], Some(barrier_fence))
        .unwrap();
    device.wait_fence(barrier_fence, 1).unwrap();
    device.destroy_command_list(barrier_list).unwrap();
    device.destroy_fence(barrier_fence).unwrap();
    device.destroy_texture(barrier_texture).unwrap();
    device.destroy_buffer(barrier_buffer).unwrap();
    device.destroy_command_pool(submit_pool).unwrap();

    let render_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::TRANSFER,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let render_view = device
        .create_texture_view(TextureViewDesc {
            texture: render_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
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
            subpass_count: 2,
            subpass_dependencies: vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::Subpass(0),
                dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                src_stage: PipelineStage::RENDER_TARGET,
                dst_stage: PipelineStage::RENDER_TARGET,
                src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                dst_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                region: Some(SubpassDependencyRegion {
                    attachment: 0,
                    aspect: TextureAspect::Color,
                }),
            }],
            subpass_attachments: Vec::new(),
        })
        .unwrap();
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass,
            width: 32,
            height: 32,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: render_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();
    assert!(vulkan.raw_render_pass(render_pass).is_some());
    assert!(vulkan.raw_framebuffer(framebuffer).is_some());
    let rp_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let rp_list = device.create_command_list(rp_pool).unwrap();
    device.begin_command_list(rp_list).unwrap();
    let transition = device.begin_transfer_encoder(rp_list).unwrap();
    transition
        .barrier(&[Barrier::Texture(TextureBarrier {
            texture: render_texture,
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
    transition.end().unwrap();
    let encoder = device
        .begin_render_pass(
            rp_list,
            RenderPassBeginInfo {
                framebuffer,
                render_area: Rect2D {
                    x: 0,
                    y: 0,
                    width: 32,
                    height: 32,
                },
                clear_colors: vec![ClearColorValue::Float([1.0, 0.0, 0.0, 1.0])],
                clear_depth_stencil: None,
            },
        )
        .unwrap();
    encoder.next_subpass().unwrap();
    encoder.end().unwrap();
    device.end_command_list(rp_list).unwrap();
    let rp_fence = device.create_fence().unwrap();
    device.submit(queue, &[rp_list], Some(rp_fence)).unwrap();
    device.wait_fence(rp_fence, 1).unwrap();
    assert!(
        device
            .command_list_commands(rp_list)
            .unwrap()
            .iter()
            .any(|command| matches!(command, resonate_rhi::RecordedCommand::NextSubpass(1)))
    );
    device.destroy_command_list(rp_list).unwrap();
    device.destroy_fence(rp_fence).unwrap();
    device.reset_command_pool(rp_pool).unwrap();
    device.destroy_command_pool(rp_pool).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    assert!(vulkan.raw_framebuffer(framebuffer).is_none());
    device.destroy_render_pass(render_pass).unwrap();
    assert!(vulkan.raw_render_pass(render_pass).is_none());
    device.destroy_texture_view(render_view).unwrap();
    device.destroy_texture(render_texture).unwrap();

    let copy_src_buffer = device
        .create_buffer(BufferDesc {
            size: 1024,
            usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::TRANSFER, AccessFlags::TRANSFER_WRITE),
        })
        .unwrap();
    let copy_dst_buffer = device
        .create_buffer(BufferDesc {
            size: 1024,
            usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::TRANSFER, AccessFlags::TRANSFER_WRITE),
        })
        .unwrap();
    let make_transfer_texture = |usage: TextureUsage| {
        device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width: 16,
                height: 10,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: TextureFormat::Rgba8Unorm,
                usage,
                memory: MemoryKind::DeviceLocal,
                initial_state: TextureState::new(
                    PipelineStage::TRANSFER,
                    AccessFlags::NONE,
                    TextureLayout::Undefined,
                ),
            })
            .unwrap()
    };
    let transfer_src = make_transfer_texture(TextureUsage::COPY_SRC | TextureUsage::COPY_DST);
    let transfer_dst = make_transfer_texture(TextureUsage::COPY_SRC | TextureUsage::COPY_DST);
    let transfer_tex = make_transfer_texture(TextureUsage::COPY_SRC | TextureUsage::COPY_DST);
    let msaa_src = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 4,
            height: 4,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 4,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::TRANSFER,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let resolve_dst = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 4,
            height: 4,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::TRANSFER,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let transfer_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let transfer_list = device.create_command_list(transfer_pool).unwrap();
    device.begin_command_list(transfer_list).unwrap();
    let transfer = device.begin_transfer_encoder(transfer_list).unwrap();
    let region = |texture| TextureSubresourceRegion {
        texture,
        mip_level: 0,
        array_layer: 0,
        origin: TextureOrigin::ZERO,
        extent: TextureExtent::new(16, 10, 1),
    };
    transfer
        .barrier(&[Barrier::Texture(TextureBarrier {
            texture: transfer_src,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::TRANSFER,
            access_before: AccessFlags::NONE,
            access_after: AccessFlags::TRANSFER_WRITE,
            layout_before: TextureLayout::Undefined,
            layout_after: TextureLayout::TransferDstOptimal,
            flags: BarrierFlags::NONE,
        })])
        .unwrap();
    device
        .command_clear_texture(
            transfer_list,
            TextureClear {
                region: region(transfer_src),
                value: TextureClearValue::Color(ClearColorValue::Float([0.25, 0.5, 0.75, 1.0])),
            },
        )
        .unwrap();
    transfer
        .barrier(&[
            Barrier::Texture(TextureBarrier {
                texture: transfer_src,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::TRANSFER_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::TransferDstOptimal,
                layout_after: TextureLayout::TransferSrcOptimal,
                flags: BarrierFlags::NONE,
            }),
            Barrier::Texture(TextureBarrier {
                texture: transfer_dst,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::TransferDstOptimal,
                flags: BarrierFlags::NONE,
            }),
            Barrier::Texture(TextureBarrier {
                texture: transfer_tex,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::TransferDstOptimal,
                flags: BarrierFlags::NONE,
            }),
            Barrier::Texture(TextureBarrier {
                texture: msaa_src,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::TransferSrcOptimal,
                flags: BarrierFlags::NONE,
            }),
            Barrier::Texture(TextureBarrier {
                texture: resolve_dst,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::TransferDstOptimal,
                flags: BarrierFlags::NONE,
            }),
        ])
        .unwrap();
    device
        .command_copy_texture(
            transfer_list,
            TextureCopy {
                src: region(transfer_src),
                dst: region(transfer_dst),
            },
        )
        .unwrap();
    device
        .command_copy_buffer_to_texture(
            transfer_list,
            BufferTextureCopy {
                buffer: copy_src_buffer,
                buffer_offset: 0,
                bytes_per_row: 16 * 4,
                rows_per_image: 10,
                texture: region(transfer_tex),
            },
        )
        .unwrap();
    transfer
        .barrier(&[Barrier::Texture(TextureBarrier {
            texture: transfer_tex,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::TRANSFER,
            access_before: AccessFlags::TRANSFER_WRITE,
            access_after: AccessFlags::TRANSFER_READ,
            layout_before: TextureLayout::TransferDstOptimal,
            layout_after: TextureLayout::TransferSrcOptimal,
            flags: BarrierFlags::NONE,
        })])
        .unwrap();
    device
        .command_copy_texture_to_buffer(
            transfer_list,
            BufferTextureCopy {
                buffer: copy_dst_buffer,
                buffer_offset: 0,
                bytes_per_row: 16 * 4,
                rows_per_image: 10,
                texture: region(transfer_tex),
            },
        )
        .unwrap();
    device
        .command_copy_buffer(transfer_list, copy_src_buffer, copy_dst_buffer, 0, 128)
        .unwrap();
    device
        .command_fill_buffer(transfer_list, copy_dst_buffer, 0, 128, 0x1122_3344)
        .unwrap();
    device
        .command_resolve_texture(
            transfer_list,
            TextureResolve {
                src: TextureSubresourceRegion {
                    texture: msaa_src,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(4, 4, 1),
                },
                dst: TextureSubresourceRegion {
                    texture: resolve_dst,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(4, 4, 1),
                },
            },
        )
        .unwrap();
    transfer.end().unwrap();
    device.end_command_list(transfer_list).unwrap();
    let transfer_fence = device.create_fence().unwrap();
    device
        .submit(queue, &[transfer_list], Some(transfer_fence))
        .unwrap();
    device.wait_fence(transfer_fence, 1).unwrap();
    device.destroy_command_list(transfer_list).unwrap();
    device.destroy_fence(transfer_fence).unwrap();
    device.destroy_command_pool(transfer_pool).unwrap();
    device.destroy_texture(resolve_dst).unwrap();
    device.destroy_texture(msaa_src).unwrap();
    device.destroy_texture(transfer_tex).unwrap();
    device.destroy_texture(transfer_dst).unwrap();
    device.destroy_texture(transfer_src).unwrap();
    device.destroy_buffer(copy_dst_buffer).unwrap();
    device.destroy_buffer(copy_src_buffer).unwrap();
    device.destroy_queue(queue).unwrap();
}
