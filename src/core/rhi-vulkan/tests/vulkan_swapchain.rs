use resonate_rhi::{BackendKind, DeviceDesc, Instance, RhiError};

#[cfg(windows)]
use resonate_platform::{WindowDesc, WindowsPlatform};
#[cfg(windows)]
use resonate_rhi::{
    AccessFlags, AcquireResult, AlphaMode, AttachmentLoadOp, AttachmentStoreOp, Barrier,
    BarrierFlags, ClearColorValue, ColorAttachmentDesc, CommandPoolDesc, FenceSignal,
    FramebufferAttachment, FramebufferDesc, PipelineStage, PresentInfo, PresentMode, PresentResult,
    PresentWaitResult, PresentationSubmit, QueueKind, Rect2D, RenderPassBeginInfo, RenderPassDesc,
    SubmitInfo, SubresourceRange, SurfaceDesc, SwapchainDesc, TextureBarrier, TextureFormat,
    TextureLayout, TextureUsage, TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_surface_swapchain_acquire_present_and_recreate() {
    #[cfg(not(windows))]
    {
        eprintln!("skipping Vulkan surface test: only Windows surface creation is implemented");
    }
    #[cfg(windows)]
    run_windows_swapchain();
}

#[cfg(windows)]
fn run_windows_swapchain() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan surface test: no Vulkan loader available");
        return;
    };
    assert_eq!(instance.backend(), BackendKind::Vulkan);
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan surface test: no Vulkan physical devices");
        return;
    }
    let vulkan_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    if !vulkan_instance.surface_supported() {
        eprintln!("skipping Vulkan surface test: surface extensions are unavailable");
        return;
    }

    let platform =
        WindowsPlatform::create_window(WindowDesc::new("Resonate Vulkan Surface Test", 128, 96))
            .expect("create a hidden Win32 window for Vulkan presentation");
    let (client_width, client_height) = platform.client_size();
    assert!(client_width > 0 && client_height > 0);

    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let vulkan = resonate_rhi_vulkan::vulkan_device(&device).unwrap();
    if !vulkan.swapchain_supported() {
        eprintln!("skipping Vulkan swapchain test: VK_KHR_swapchain is unavailable");
        return;
    }

    assert!(matches!(
        device.create_surface(SurfaceDesc::new(0, client_width, client_height)),
        Err(RhiError::InvalidArgument(_))
    ));
    let surface = device
        .create_surface(SurfaceDesc::new(
            platform.raw_handle() as usize,
            client_width,
            client_height,
        ))
        .unwrap();
    assert!(vulkan.raw_surface(surface).is_some());

    let caps = device.surface_caps(surface).unwrap();
    assert!(caps.width > 0 && caps.height > 0);
    assert!(!caps.formats.is_empty());
    assert!(!caps.color_spaces.is_empty());
    assert!(caps.present_modes.contains(&PresentMode::Fifo));
    assert!(!caps.alpha_modes.is_empty());
    assert!(
        caps.supported_usage
            .contains(TextureUsage::COLOR_ATTACHMENT)
    );
    assert!(caps.supported_usage.contains(TextureUsage::PRESENT));
    assert!(caps.min_image_count >= 1);
    assert!(caps.max_image_count >= caps.min_image_count);

    let format = if caps.formats.contains(&TextureFormat::Bgra8UnormSrgb) {
        TextureFormat::Bgra8UnormSrgb
    } else {
        caps.formats[0]
    };
    let color_space = caps.color_spaces[0];
    let present_mode = if caps.present_modes.contains(&PresentMode::Fifo) {
        PresentMode::Fifo
    } else {
        caps.present_modes[0]
    };
    let alpha_mode = if caps.alpha_modes.contains(&AlphaMode::Opaque) {
        AlphaMode::Opaque
    } else {
        caps.alpha_modes[0]
    };
    let image_count = caps.min_image_count.max(2).min(caps.max_image_count);
    let swapchain_desc = SwapchainDesc::new(surface)
        .with_format(format)
        .with_color_space(color_space)
        .with_present_mode(present_mode)
        .with_image_count(image_count)
        .with_alpha_mode(alpha_mode);
    let swapchain = device.create_swapchain(swapchain_desc.clone()).unwrap();
    assert!(vulkan.raw_swapchain(swapchain).is_some());
    let info = device.swapchain_info(swapchain).unwrap();
    assert_eq!(info.format, format);
    assert_eq!(info.present_mode, present_mode);
    assert_eq!(info.alpha_mode, alpha_mode);
    assert_eq!(info.width, caps.width.max(1));
    assert_eq!(info.height, caps.height.max(1));
    assert_eq!(info.image_count, image_count);
    let images = device.swapchain_images(swapchain).unwrap();
    assert_eq!(images.len(), image_count as usize);
    for &image in &images {
        let texture = device.texture_desc(image).unwrap();
        assert_eq!(texture.format, format);
        assert_eq!((texture.width, texture.height), (info.width, info.height));
        assert!(vulkan.raw_image(image).is_some());
        assert!(vulkan.raw_image_memory(image).is_none());
    }

    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let render_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format,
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
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();

    let presentation = device.caps().presentation;
    let render_and_present =
        |expected_index: Option<u32>, present_id: Option<u64>, use_present_fence: bool| {
            let acquired = device.acquire_next_image(swapchain).unwrap();
            let (image_index, texture, _suboptimal) = match acquired {
                AcquireResult::Acquired {
                    image_index,
                    texture,
                    suboptimal,
                } => (image_index, texture, suboptimal),
                AcquireResult::OutOfDate => panic!("swapchain unexpectedly out of date"),
            };
            if let Some(expected) = expected_index {
                assert_eq!(image_index, expected);
            }
            assert_eq!(
                device.swapchain_current_image(swapchain).unwrap(),
                Some(image_index)
            );
            let view = device
                .create_texture_view(TextureViewDesc {
                    texture,
                    view_type: TextureViewType::D2,
                    format: None,
                    aspect: resonate_rhi::TextureAspect::Color,
                    base_mip_level: 0,
                    mip_level_count: 1,
                    base_array_layer: 0,
                    array_layer_count: 1,
                })
                .unwrap();
            let framebuffer = device
                .create_framebuffer(FramebufferDesc {
                    render_pass,
                    width: info.width,
                    height: info.height,
                    layers: 1,
                    color_attachments: vec![FramebufferAttachment {
                        view,
                        resolve_view: None,
                    }],
                    depth_stencil: None,
                    input_attachments: Vec::new(),
                })
                .unwrap();
            let list = device.create_command_list(pool).unwrap();
            device.begin_command_list(list).unwrap();
            {
                let transfer = device.begin_transfer_encoder(list).unwrap();
                transfer
                    .barrier(&[Barrier::Texture(TextureBarrier {
                        texture,
                        range: SubresourceRange::new(0, 1, 0, 1),
                        sync_before: PipelineStage::ALL_COMMANDS,
                        sync_after: PipelineStage::RENDER_TARGET,
                        access_before: AccessFlags::NONE,
                        access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
                        layout_before: TextureLayout::PresentSrc,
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
                                width: info.width,
                                height: info.height,
                            },
                            clear_colors: vec![ClearColorValue::Float([0.1, 0.2, 0.3, 1.0])],
                            clear_depth_stencil: None,
                        },
                    )
                    .unwrap();
                encoder.end().unwrap();
            }
            {
                let transfer = device.begin_transfer_encoder(list).unwrap();
                transfer
                    .barrier(&[Barrier::Texture(TextureBarrier {
                        texture,
                        range: SubresourceRange::new(0, 1, 0, 1),
                        sync_before: PipelineStage::RENDER_TARGET,
                        sync_after: PipelineStage::ALL_COMMANDS,
                        access_before: AccessFlags::COLOR_ATTACHMENT_WRITE,
                        access_after: AccessFlags::NONE,
                        layout_before: TextureLayout::ColorAttachmentOptimal,
                        layout_after: TextureLayout::PresentSrc,
                        flags: BarrierFlags::NONE,
                    })])
                    .unwrap();
                transfer.end().unwrap();
            }
            device.end_command_list(list).unwrap();
            let fence = device.create_fence().unwrap();
            device
                .submit_with_info(SubmitInfo {
                    queue,
                    command_lists: vec![list],
                    waits: Vec::new(),
                    signal: Some(FenceSignal { fence, value: 1 }),
                    presentation: Some(PresentationSubmit {
                        swapchain,
                        wait_for_acquire: true,
                        signal_present_ready: true,
                    }),
                })
                .unwrap();
            let present_fence = if use_present_fence {
                Some(device.create_fence().unwrap())
            } else {
                None
            };
            let result = device
                .present_with_info(
                    queue,
                    swapchain,
                    image_index,
                    PresentInfo {
                        present_id,
                        fence: present_fence,
                    },
                )
                .unwrap();
            assert!(
                matches!(result, PresentResult::Presented | PresentResult::Suboptimal),
                "unexpected present result: {result:?}"
            );
            assert_eq!(device.swapchain_current_image(swapchain).unwrap(), None);
            if let Some(present_fence) = present_fence {
                device.wait_fence(present_fence, 1).unwrap();
                device.destroy_fence(present_fence).unwrap();
            }
            device.wait_fence(fence, 1).unwrap();
            device.destroy_fence(fence).unwrap();
            device.destroy_command_list(list).unwrap();
            device.destroy_framebuffer(framebuffer).unwrap();
            device.destroy_texture_view(view).unwrap();
            image_index
        };

    let first_id = presentation.present_id.then_some(1);
    let first_index = render_and_present(None, first_id, presentation.present_fence);
    if presentation.present_wait {
        assert_eq!(
            device
                .wait_for_present(swapchain, 1, 5_000_000_000)
                .unwrap(),
            PresentWaitResult::Signaled
        );
    }
    let second_id = presentation.present_id.then_some(2);
    let second_index = render_and_present(None, second_id, presentation.present_fence);
    assert!(first_index < image_count);
    assert!(second_index < image_count);

    device
        .resize_surface(surface, info.width, info.height)
        .unwrap();
    assert_eq!(
        device.acquire_next_image(swapchain).unwrap(),
        AcquireResult::OutOfDate
    );
    let recreated = device
        .recreate_swapchain(swapchain, swapchain_desc.clone())
        .unwrap();
    assert_eq!(recreated.format, format);
    assert_eq!(recreated.image_count, image_count);
    for &image in &images {
        assert_eq!(
            device.texture_desc(image),
            Err(RhiError::InvalidHandle("texture"))
        );
        assert!(vulkan.raw_image(image).is_none());
    }
    let new_images = device.swapchain_images(swapchain).unwrap();
    assert_eq!(new_images.len(), image_count as usize);
    for &image in &new_images {
        assert!(vulkan.raw_image(image).is_some());
        assert!(vulkan.raw_image_memory(image).is_none());
    }
    render_and_present(
        None,
        presentation.present_id.then_some(1),
        presentation.present_fence,
    );

    device.destroy_command_pool(pool).unwrap();
    device.destroy_render_pass(render_pass).unwrap();
    device.destroy_swapchain(swapchain).unwrap();
    assert!(vulkan.raw_swapchain(swapchain).is_none());
    for &image in &new_images {
        assert!(vulkan.raw_image(image).is_none());
    }
    if caps.present_modes.contains(&PresentMode::FifoRelaxed) {
        let relaxed = device
            .create_swapchain(
                SwapchainDesc::new(surface)
                    .with_format(format)
                    .with_color_space(color_space)
                    .with_present_mode(PresentMode::FifoRelaxed)
                    .with_image_count(image_count)
                    .with_alpha_mode(alpha_mode),
            )
            .unwrap();
        assert_eq!(
            device.swapchain_info(relaxed).unwrap().present_mode,
            PresentMode::FifoRelaxed
        );
        device.destroy_swapchain(relaxed).unwrap();
    }
    device.destroy_surface(surface).unwrap();
    assert!(vulkan.raw_surface(surface).is_none());
    device.destroy_queue(queue).unwrap();
}
