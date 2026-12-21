use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, ColorAttachmentDesc, DeviceDesc,
    FramebufferAttachment, FramebufferDesc, Instance, MemoryKind, PipelineStage, RenderPassDesc,
    RhiError, TextureAspect, TextureDesc, TextureDimension, TextureFormat, TextureLayout,
    TextureState, TextureUsage, TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_memoryless_transient_attachment_creation_and_framebuffer_rules() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan memoryless test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan memoryless test: no Vulkan physical devices");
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
    if !device.caps().features.memoryless_attachments {
        eprintln!("skipping Vulkan memoryless test: adapter has no lazily allocated memory type");
        return;
    }
    let texture = device
        .create_texture(TextureDesc {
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
                PipelineStage::TRANSFER,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let desc = device.texture_desc(texture).unwrap();
    assert_eq!(desc.memory, MemoryKind::Lazy);
    assert!(desc.usage.contains(TextureUsage::TRANSIENT_ATTACHMENT));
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
    let create_pass = |load_op, store_op| {
        device
            .create_render_pass(RenderPassDesc {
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
            })
            .unwrap()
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
    let load_pass = create_pass(AttachmentLoadOp::Load, AttachmentStoreOp::DontCare);
    assert!(matches!(
        device.create_framebuffer(framebuffer_for(load_pass)),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_render_pass(load_pass).unwrap();

    let store_pass = create_pass(AttachmentLoadOp::Clear, AttachmentStoreOp::Store);
    assert!(matches!(
        device.create_framebuffer(framebuffer_for(store_pass)),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_render_pass(store_pass).unwrap();

    let transient_pass = create_pass(AttachmentLoadOp::Clear, AttachmentStoreOp::DontCare);
    let created = device
        .create_framebuffer(framebuffer_for(transient_pass))
        .unwrap();
    device.destroy_framebuffer(created).unwrap();
    device.destroy_render_pass(transient_pass).unwrap();
    device.destroy_texture_view(view).unwrap();
    device.destroy_texture(texture).unwrap();
}
