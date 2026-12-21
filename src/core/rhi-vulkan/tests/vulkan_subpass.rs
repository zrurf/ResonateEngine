use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, ClearColorValue,
    ColorAttachmentDesc, CommandPoolDesc, DeviceDesc, FramebufferAttachment, FramebufferDesc,
    Instance, MemoryKind, PipelineStage, QueueKind, Rect2D, RenderPassBeginInfo, RenderPassDesc,
    RhiError, SubpassAttachmentBindings, SubpassDependencyDesc, SubpassDependencyEndpoint,
    SubpassDependencyRegion, SubresourceRange, TextureAspect, TextureBarrier, TextureDesc,
    TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage, TextureViewDesc,
    TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_render_pass_transitions_color_attachment_to_input_between_subpasses() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan subpass test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan subpass test: no Vulkan physical devices");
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
    let texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::INPUT_ATTACHMENT,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::TRANSFER,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let view = device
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
        .unwrap();
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::DontCare,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 2,
            subpass_dependencies: vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::Subpass(0),
                dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                src_stage: PipelineStage::RENDER_TARGET,
                dst_stage: PipelineStage::FRAGMENT_SHADER,
                src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                dst_access: AccessFlags::INPUT_ATTACHMENT_READ,
                region: Some(SubpassDependencyRegion {
                    attachment: 0,
                    aspect: TextureAspect::Color,
                }),
            }],
            subpass_attachments: vec![
                SubpassAttachmentBindings {
                    color_attachments: vec![0],
                    depth_stencil: false,
                    input_attachments: Vec::new(),
                    resolve_attachments: false,
                    preserve_attachments: Vec::new(),
                },
                SubpassAttachmentBindings {
                    color_attachments: Vec::new(),
                    depth_stencil: false,
                    input_attachments: vec![0],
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
                view,
                resolve_view: None,
            }],
            depth_stencil: None,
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
    let transfer = device.begin_transfer_encoder(list).unwrap();
    transfer
        .barrier(&[Barrier::Texture(TextureBarrier {
            texture,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::TRANSFER,
            sync_after: PipelineStage::RENDER_TARGET,
            access_before: AccessFlags::NONE,
            access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
            layout_before: TextureLayout::Undefined,
            layout_after: TextureLayout::ColorAttachmentOptimal,
            flags: BarrierFlags::NONE,
        })])
        .unwrap();
    transfer.end().unwrap();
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
                clear_colors: vec![ClearColorValue::Float([0.25, 0.5, 0.75, 1.0])],
                clear_depth_stencil: None,
            },
        )
        .unwrap();
    encoder.next_subpass().unwrap();
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_fence(fence).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_texture_view(view).unwrap();
    device.destroy_texture(texture).unwrap();
    device.destroy_queue(queue).unwrap();
}
