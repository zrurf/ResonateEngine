use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, ClearColorValue,
    ClearDepthStencilValue, ColorAttachmentDesc, CommandPoolDesc, DepthStencilAttachmentDesc,
    DepthStencilResolveMode, DeviceDesc, FramebufferAttachment, FramebufferDesc,
    InputAttachmentDesc, Instance, MemoryKind, PipelineStage, QueueKind, Rect2D,
    RenderPassBeginInfo, RenderPassDesc, RhiError, SubpassAttachmentBindings,
    SubpassDependencyDesc, SubpassDependencyEndpoint, SubpassDependencyRegion, SubresourceRange,
    TextureAspect, TextureBarrier, TextureDesc, TextureDimension, TextureFormat, TextureLayout,
    TextureState, TextureUsage, TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

fn texture_desc(
    format: TextureFormat,
    usage: TextureUsage,
    initial_layout: TextureLayout,
) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 32,
        height: 32,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format,
        usage,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(PipelineStage::NONE, AccessFlags::NONE, initial_layout),
    }
}

fn view(
    device: &resonate_rhi::Device,
    texture: resonate_rhi::TextureHandle,
    aspect: TextureAspect,
) -> resonate_rhi::TextureViewHandle {
    device
        .create_texture_view(TextureViewDesc {
            texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap()
}

#[test]
fn vulkan_standalone_depth_input_attachment_passes_validation() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan depth input test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan depth input test: no Vulkan physical devices");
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
    let color = device
        .create_texture(texture_desc(
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT,
            TextureLayout::Undefined,
        ))
        .unwrap();
    let depth = device
        .create_texture(texture_desc(
            TextureFormat::D32Float,
            TextureUsage::INPUT_ATTACHMENT,
            TextureLayout::Undefined,
        ))
        .unwrap();
    let color_view = view(&device, color, TextureAspect::Color);
    let depth_view = view(&device, depth, TextureAspect::Depth);
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: vec![InputAttachmentDesc {
                format: TextureFormat::D32Float,
                sample_count: 1,
            }],
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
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
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: vec![FramebufferAttachment {
                view: depth_view,
                resolve_view: None,
            }],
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
                    texture: color,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::RENDER_TARGET,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::ColorAttachmentOptimal,
                    flags: BarrierFlags::NONE,
                }),
                Barrier::Texture(TextureBarrier {
                    texture: depth,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::FRAGMENT_SHADER,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::INPUT_ATTACHMENT_READ,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::DepthStencilReadOnlyOptimal,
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
                    width: 32,
                    height: 32,
                },
                clear_colors: vec![ClearColorValue::Float([0.0; 4])],
                clear_depth_stencil: None,
            },
        )
        .unwrap()
        .end()
        .unwrap();
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(depth_view).unwrap();
    device.destroy_texture_view(color_view).unwrap();
    device.destroy_texture(depth).unwrap();
    device.destroy_texture(color).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_queue(queue).unwrap();
}

#[test]
fn vulkan_depth_attachment_can_be_input_in_later_subpass() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan depth input test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan depth input test: no Vulkan physical devices");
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
    let color = device
        .create_texture(texture_desc(
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT,
            TextureLayout::Undefined,
        ))
        .unwrap();
    let depth = device
        .create_texture(texture_desc(
            TextureFormat::D32Float,
            TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::INPUT_ATTACHMENT,
            TextureLayout::Undefined,
        ))
        .unwrap();
    let color_view = view(&device, color, TextureAspect::Color);
    let depth_view = view(&device, depth, TextureAspect::Depth);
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
                store_op: AttachmentStoreOp::Store,
                stencil_load_op: None,
                stencil_store_op: None,
                resolve_format: None,
                depth_resolve_mode: DepthStencilResolveMode::SampleZero,
                stencil_resolve_mode: DepthStencilResolveMode::SampleZero,
            }),
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 2,
            subpass_dependencies: vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::Subpass(0),
                dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                src_stage: PipelineStage::DEPTH_STENCIL,
                dst_stage: PipelineStage::FRAGMENT_SHADER,
                src_access: AccessFlags::DEPTH_STENCIL_WRITE,
                dst_access: AccessFlags::INPUT_ATTACHMENT_READ,
                region: Some(SubpassDependencyRegion {
                    attachment: 1,
                    aspect: TextureAspect::Depth,
                }),
            }],
            subpass_attachments: vec![
                SubpassAttachmentBindings {
                    color_attachments: vec![0],
                    depth_stencil: true,
                    input_attachments: Vec::new(),
                    resolve_attachments: false,
                    preserve_attachments: Vec::new(),
                },
                SubpassAttachmentBindings {
                    color_attachments: Vec::new(),
                    depth_stencil: false,
                    input_attachments: vec![1],
                    resolve_attachments: false,
                    preserve_attachments: Vec::new(),
                },
            ],
        })
        .unwrap();
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass,
            width: 32,
            height: 32,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: Some(FramebufferAttachment {
                view: depth_view,
                resolve_view: None,
            }),
            input_attachments: Vec::new(),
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
                    texture: color,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: PipelineStage::TRANSFER,
                    sync_after: PipelineStage::RENDER_TARGET,
                    access_before: AccessFlags::TRANSFER_WRITE,
                    access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
                    layout_before: TextureLayout::Undefined,
                    layout_after: TextureLayout::ColorAttachmentOptimal,
                    flags: BarrierFlags::NONE,
                }),
                Barrier::Texture(TextureBarrier {
                    texture: depth,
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
    let encoder = device
        .begin_render_pass(
            list,
            RenderPassBeginInfo {
                framebuffer,
                render_area: Rect2D {
                    x: 0,
                    y: 0,
                    width: 32,
                    height: 32,
                },
                clear_colors: vec![ClearColorValue::Float([0.0; 4])],
                clear_depth_stencil: Some(ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                }),
            },
        )
        .unwrap();
    encoder.next_subpass().unwrap();
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(depth_view).unwrap();
    device.destroy_texture_view(color_view).unwrap();
    device.destroy_texture(depth).unwrap();
    device.destroy_texture(color).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_queue(queue).unwrap();
}
