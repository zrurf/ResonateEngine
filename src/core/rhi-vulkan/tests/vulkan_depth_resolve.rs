use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, BufferDesc,
    BufferState, BufferTextureCopy, BufferUsage, ClearDepthStencilValue, CommandPoolDesc,
    DepthStencilAttachmentDesc, DepthStencilResolveMode, DeviceDesc, FramebufferAttachment,
    FramebufferDesc, Instance, MemoryKind, PipelineStage, QueueKind, Rect2D, RenderPassBeginInfo,
    RenderPassDesc, RhiError, SampleCounts, SubresourceRange, TextureAspect, TextureBarrier,
    TextureDesc, TextureDimension, TextureExtent, TextureFormat, TextureLayout, TextureOrigin,
    TextureState, TextureSubresourceRegion, TextureUsage, TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

fn depth_texture(sample_count: u8, usage: TextureUsage) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 64,
        height: 64,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count,
        format: TextureFormat::D32Float,
        usage,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
    }
}

fn depth_view(
    device: &resonate_rhi::Device,
    texture: resonate_rhi::TextureHandle,
) -> resonate_rhi::TextureViewHandle {
    device
        .create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Depth,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap()
}

#[test]
fn vulkan_render_pass_resolves_msaa_depth_attachment() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan depth resolve test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan depth resolve test: no Vulkan physical devices");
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
    let caps = device.caps();
    if !caps.features.depth_stencil_resolve
        || !caps
            .depth_stencil_resolve
            .depth_modes
            .supports(DepthStencilResolveMode::SampleZero)
        || !caps
            .format_features
            .get(TextureFormat::D32Float)
            .sample_counts
            .contains(SampleCounts::FOUR)
    {
        eprintln!("skipping Vulkan depth resolve test: device lacks depth resolve support");
        return;
    }

    let msaa_texture = device
        .create_texture(depth_texture(4, TextureUsage::DEPTH_STENCIL_ATTACHMENT))
        .unwrap();
    let resolve_texture = device
        .create_texture(depth_texture(
            1,
            TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::COPY_SRC,
        ))
        .unwrap();
    let msaa_view = depth_view(&device, msaa_texture);
    let resolve_view = depth_view(&device, resolve_texture);
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: Vec::new(),
            depth_stencil: Some(DepthStencilAttachmentDesc {
                format: TextureFormat::D32Float,
                sample_count: 4,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::DontCare,
                stencil_load_op: None,
                stencil_store_op: None,
                resolve_format: Some(TextureFormat::D32Float),
                depth_resolve_mode: DepthStencilResolveMode::SampleZero,
                stencil_resolve_mode: DepthStencilResolveMode::SampleZero,
            }),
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
            color_attachments: Vec::new(),
            depth_stencil: Some(FramebufferAttachment {
                view: msaa_view,
                resolve_view: Some(resolve_view),
            }),
            input_attachments: Vec::new(),
        })
        .unwrap();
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
            .barrier(&[
                Barrier::Texture(TextureBarrier {
                    texture: msaa_texture,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::DEPTH_STENCIL,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::DEPTH_STENCIL_WRITE,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::DepthStencilAttachmentOptimal,
                    flags: BarrierFlags::NONE,
                }),
                Barrier::Texture(TextureBarrier {
                    texture: resolve_texture,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::DEPTH_STENCIL,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::DEPTH_STENCIL_WRITE,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::DepthStencilAttachmentOptimal,
                    flags: BarrierFlags::NONE,
                }),
            ])
            .unwrap();
        transfer.end().unwrap();
    }
    device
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
                clear_colors: Vec::new(),
                clear_depth_stencil: Some(ClearDepthStencilValue {
                    depth: 0.25,
                    stencil: 0,
                }),
            },
        )
        .unwrap()
        .end()
        .unwrap();
    {
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture: resolve_texture,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: PipelineStage::DEPTH_STENCIL,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::DEPTH_STENCIL_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::DepthStencilAttachmentOptimal,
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
                    texture: resolve_texture,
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
        for (x, y) in [(0, 0), (32, 32), (63, 63)] {
            let offset = ((y * 64 + x) * 4) as usize;
            let depth = f32::from_le_bytes(mapping[offset..offset + 4].try_into().unwrap());
            assert!(
                (depth - 0.25).abs() <= 1.0e-6,
                "resolved depth at ({x}, {y}) was {depth}"
            );
        }
    }

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(readback).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(resolve_view).unwrap();
    device.destroy_texture_view(msaa_view).unwrap();
    device.destroy_texture(resolve_texture).unwrap();
    device.destroy_texture(msaa_texture).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_queue(queue).unwrap();
}
