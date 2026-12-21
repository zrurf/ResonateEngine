use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, ColorAttachmentDesc, CommandPoolDesc,
    DepthStencilAttachmentDesc, DepthStencilResolveMode, DeviceDesc, FramebufferAttachment,
    FramebufferDesc, InputAttachmentDesc, Instance, MemoryKind, PipelineStage, Rect2D,
    RenderPassBeginInfo, RenderPassDesc, SubpassAttachmentBindings, TextureAspect, TextureDesc,
    TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage, TextureViewDesc,
    TextureViewType,
};

fn make_device() -> resonate_rhi::Device {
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

fn make_view(
    device: &resonate_rhi::Device,
    format: TextureFormat,
    usage: TextureUsage,
    aspect: TextureAspect,
    layout: TextureLayout,
) -> (resonate_rhi::TextureHandle, resonate_rhi::TextureViewHandle) {
    let texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 16,
            height: 16,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format,
            usage,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(PipelineStage::NONE, AccessFlags::NONE, layout),
        })
        .unwrap();
    let view = device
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
        .unwrap();
    (texture, view)
}

#[test]
fn standalone_depth_input_attachment_records_render_pass() {
    let device = make_device();
    let (_color, color_view) = make_view(
        &device,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT,
        TextureAspect::Color,
        TextureLayout::ColorAttachmentOptimal,
    );
    let (_depth, depth_view) = make_view(
        &device,
        TextureFormat::D32Float,
        TextureUsage::INPUT_ATTACHMENT,
        TextureAspect::Depth,
        TextureLayout::DepthStencilReadOnlyOptimal,
    );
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
            width: 16,
            height: 16,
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
    device.begin_command_list(list).unwrap();
    device
        .begin_render_pass(
            list,
            RenderPassBeginInfo {
                framebuffer,
                render_area: Rect2D {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16,
                },
                clear_colors: vec![resonate_rhi::ClearColorValue::Float([0.0; 4])],
                clear_depth_stencil: None,
            },
        )
        .unwrap()
        .end()
        .unwrap();
    device.end_command_list(list).unwrap();
    device.submit(queue, &[list], None).unwrap();
}

#[test]
fn depth_attachment_can_be_read_as_input_in_later_subpass() {
    let device = make_device();
    let (_color, color_view) = make_view(
        &device,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT,
        TextureAspect::Color,
        TextureLayout::ColorAttachmentOptimal,
    );
    let (_depth, depth_view) = make_view(
        &device,
        TextureFormat::D32Float,
        TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::INPUT_ATTACHMENT,
        TextureAspect::Depth,
        TextureLayout::DepthStencilAttachmentOptimal,
    );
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
            subpass_dependencies: Vec::new(),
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
            width: 16,
            height: 16,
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
    device.begin_command_list(list).unwrap();
    let encoder = device
        .begin_render_pass(
            list,
            RenderPassBeginInfo {
                framebuffer,
                render_area: Rect2D {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16,
                },
                clear_colors: vec![resonate_rhi::ClearColorValue::Float([0.0; 4])],
                clear_depth_stencil: Some(resonate_rhi::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                }),
            },
        )
        .unwrap();
    encoder.next_subpass().unwrap();
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    device.submit(queue, &[list], None).unwrap();
}
