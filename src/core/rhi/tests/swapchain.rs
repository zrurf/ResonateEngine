use resonate_rhi::{
    AccessFlags, AcquireResult, AlphaMode, Barrier, BarrierFlags, ColorSpace, CommandPoolDesc,
    Device, DeviceDesc, Instance, MemoryKind, PipelineStage, PresentInfo, PresentMode,
    PresentResult, QueueKind, RhiError, SubresourceRange, SurfaceDesc, SurfaceHandle,
    SwapchainDesc, TextureAspect, TextureBarrier, TextureFormat, TextureLayout, TextureUsage,
    TextureViewDesc, TextureViewType,
};

fn make_device() -> Device {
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

#[test]
fn surface_and_swapchain_validate_requested_config_and_fall_back() {
    let device = make_device();
    assert!(matches!(
        device.create_surface(SurfaceDesc::new(0x1000, 0, 360)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_surface(SurfaceDesc::new(0x1000, 5000, 360)),
        Err(RhiError::InvalidArgument(_))
    ));
    let surface = device
        .create_surface(SurfaceDesc::new(0x1000, 640, 360))
        .unwrap();
    assert_eq!(
        device.surface_desc(surface).unwrap(),
        SurfaceDesc::new(0x1000, 640, 360)
    );
    let caps = device.surface_caps(surface).unwrap();
    assert_eq!((caps.width, caps.height), (640, 360));
    assert!(caps.formats.contains(&TextureFormat::Bgra8UnormSrgb));
    assert!(!caps.formats.contains(&TextureFormat::Rgba16Float));
    assert_eq!(caps.present_modes, vec![PresentMode::Fifo]);
    assert_eq!(caps.alpha_modes, vec![AlphaMode::Opaque]);
    assert!(
        caps.supported_usage
            .contains(TextureUsage::COLOR_ATTACHMENT)
    );
    assert!(caps.supported_usage.contains(TextureUsage::PRESENT));
    assert!(!caps.supported_usage.contains(TextureUsage::STORAGE));
    assert_eq!((caps.min_image_count, caps.max_image_count), (2, 3));
    assert!(!caps.supports_hdr);
    assert!(!caps.supports_tearing);

    let desc = SwapchainDesc::new(surface)
        .with_format(TextureFormat::Rgba8Unorm)
        .with_color_space(ColorSpace::Hdr10St2084)
        .with_image_count(1)
        .with_present_mode(PresentMode::Mailbox)
        .with_alpha_mode(AlphaMode::Premultiplied);
    let swapchain = device.create_swapchain(desc.clone()).unwrap();
    assert_eq!(device.swapchain_desc(swapchain).unwrap(), desc);
    let info = device.swapchain_info(swapchain).unwrap();
    assert_eq!((info.width, info.height), (640, 360));
    assert_eq!(info.format, TextureFormat::Rgba8Unorm);
    assert_eq!(info.color_space, ColorSpace::SrgbNonLinear);
    assert_eq!(info.image_count, 2);
    assert_eq!(info.present_mode, PresentMode::Fifo);
    assert_eq!(info.alpha_mode, AlphaMode::Opaque);
    assert!(!info.tearing_supported);
    assert!(!info.hdr_supported);
    assert!(info.fallback_applied);
    let images = device.swapchain_images(swapchain).unwrap();
    assert_eq!(images.len(), 2);
    for &image in &images {
        let texture = device.texture_desc(image).unwrap();
        assert_eq!((texture.width, texture.height), (640, 360));
        assert_eq!(texture.format, TextureFormat::Rgba8Unorm);
        assert_eq!(texture.mip_levels, 1);
        assert_eq!(texture.sample_count, 1);
        assert!(texture.usage.contains(TextureUsage::COLOR_ATTACHMENT));
        assert!(texture.usage.contains(TextureUsage::PRESENT));
        // Acquiring is not required for descriptor inspection.
        assert_eq!(texture.initial_state.layout, TextureLayout::PresentSrc);
        assert_eq!(texture.memory, MemoryKind::DeviceLocal);
    }

    assert!(matches!(
        device.create_swapchain(SwapchainDesc::new(surface).with_format(TextureFormat::D32Float)),
        Err(RhiError::UnsupportedSwapchainFormat(
            TextureFormat::D32Float
        ))
    ));
    assert!(matches!(
        device.create_swapchain(
            SwapchainDesc::new(surface).with_usage(TextureUsage::COLOR_ATTACHMENT)
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_swapchain(SwapchainDesc::new(surface).with_usage(TextureUsage::PRESENT)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_swapchain(SwapchainDesc::new(surface).with_usage(
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::PRESENT | TextureUsage::STORAGE
        )),
        Err(RhiError::UnsupportedSwapchainUsage(_))
    ));
    assert_eq!(
        device.destroy_surface(surface),
        Err(RhiError::ResourceInUse(
            "surface still has active swapchains"
        ))
    );
    device.destroy_swapchain(swapchain).unwrap();
    for &image in &images {
        assert_eq!(
            device.texture_desc(image),
            Err(RhiError::InvalidHandle("texture"))
        );
    }
    device.destroy_surface(surface).unwrap();
    assert_eq!(
        device.surface_desc(surface),
        Err(RhiError::InvalidHandle("surface"))
    );
}

#[test]
fn swapchain_acquire_present_out_of_date_recreate_and_view_protection() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x2000, 320, 200))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface))
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let compute_queue = device.create_queue(QueueKind::Compute).unwrap();
    let images = device.swapchain_images(swapchain).unwrap();
    assert_eq!(device.swapchain_current_image(swapchain).unwrap(), None);
    assert!(matches!(
        device.present(queue, swapchain, 0),
        Err(RhiError::InvalidArgument(_))
    ));

    let first = device.acquire_next_image(swapchain).unwrap();
    assert_eq!(
        first,
        AcquireResult::Acquired {
            image_index: 0,
            texture: images[0],
            suboptimal: false,
        }
    );
    assert_eq!(device.swapchain_current_image(swapchain).unwrap(), Some(0));
    assert!(matches!(
        device.acquire_next_image(swapchain),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.present(compute_queue, swapchain, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.present(queue, swapchain, 1),
        Err(RhiError::InvalidArgument(_))
    ));
    assert_eq!(
        device.present(queue, swapchain, 0).unwrap(),
        PresentResult::Presented
    );
    assert_eq!(device.swapchain_current_image(swapchain).unwrap(), None);
    let second = device.acquire_next_image(swapchain).unwrap();
    assert_eq!(
        second,
        AcquireResult::Acquired {
            image_index: 1,
            texture: images[1],
            suboptimal: false,
        }
    );
    assert_eq!(
        device.present(queue, swapchain, 1).unwrap(),
        PresentResult::Presented
    );
    let third = device.acquire_next_image(swapchain).unwrap();
    assert!(matches!(
        third,
        AcquireResult::Acquired { image_index: 0, .. }
    ));
    assert_eq!(
        device.present(queue, swapchain, 0).unwrap(),
        PresentResult::Presented
    );

    device.invalidate_swapchain(swapchain).unwrap();
    assert_eq!(
        device.acquire_next_image(swapchain).unwrap(),
        AcquireResult::OutOfDate
    );
    assert_eq!(
        device.present(queue, swapchain, 0).unwrap(),
        PresentResult::OutOfDate
    );

    let new_desc = SwapchainDesc::new(surface)
        .with_format(TextureFormat::Bgra8Unorm)
        .with_image_count(3)
        .with_present_mode(PresentMode::Immediate);
    let info = device
        .recreate_swapchain(swapchain, new_desc.clone())
        .unwrap();
    assert_eq!(info.format, TextureFormat::Bgra8Unorm);
    assert_eq!(info.image_count, 3);
    assert_eq!(info.present_mode, PresentMode::Fifo);
    assert!(info.fallback_applied);
    for &image in &images {
        assert_eq!(
            device.texture_desc(image),
            Err(RhiError::InvalidHandle("texture"))
        );
    }
    let new_images = device.swapchain_images(swapchain).unwrap();
    assert_eq!(new_images.len(), 3);
    let acquired = device.acquire_next_image(swapchain).unwrap();
    let image_index = match acquired {
        AcquireResult::Acquired {
            image_index,
            texture,
            ..
        } => {
            assert_eq!(texture, new_images[0]);
            image_index
        }
        AcquireResult::OutOfDate => panic!("recreated swapchain must be acquirable"),
    };
    assert_eq!(
        device.present(queue, swapchain, image_index).unwrap(),
        PresentResult::Presented
    );

    let view = device
        .create_texture_view(TextureViewDesc {
            texture: new_images[0],
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    assert_eq!(
        device.recreate_swapchain(swapchain, new_desc.clone()),
        Err(RhiError::ResourceInUse(
            "swapchain image still has texture views"
        ))
    );
    assert_eq!(
        device.destroy_swapchain(swapchain),
        Err(RhiError::ResourceInUse(
            "swapchain image still has texture views"
        ))
    );
    device.destroy_texture_view(view).unwrap();
    device
        .recreate_swapchain(swapchain, SwapchainDesc::new(surface))
        .unwrap();
    assert!(matches!(
        device.create_swapchain(SwapchainDesc::new(SurfaceHandle::INVALID)),
        Err(RhiError::InvalidHandle("surface"))
    ));
    assert!(matches!(
        device.recreate_swapchain(swapchain, SwapchainDesc::new(SurfaceHandle::INVALID)),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
}

#[test]
fn surface_resize_marks_existing_swapchains_out_of_date_and_recreates_extent() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x3000, 320, 200))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface))
        .unwrap();
    let acquired = device.acquire_next_image(swapchain).unwrap();
    assert!(matches!(acquired, AcquireResult::Acquired { .. }));
    assert!(matches!(
        device.resize_surface(surface, 0, 200),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.resize_surface(surface, 5000, 200),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.resize_surface(SurfaceHandle::INVALID, 640, 360),
        Err(RhiError::InvalidHandle("surface"))
    ));
    assert_eq!(
        device.surface_desc(surface).unwrap(),
        SurfaceDesc::new(0x3000, 320, 200)
    );

    device.resize_surface(surface, 800, 600).unwrap();
    assert_eq!(
        device.surface_desc(surface).unwrap(),
        SurfaceDesc::new(0x3000, 800, 600)
    );
    assert_eq!(device.surface_caps(surface).unwrap().width, 800);
    assert_eq!(device.swapchain_current_image(swapchain).unwrap(), None);
    assert_eq!(
        device.acquire_next_image(swapchain).unwrap(),
        AcquireResult::OutOfDate
    );
    let info = device
        .recreate_swapchain(swapchain, SwapchainDesc::new(surface))
        .unwrap();
    assert_eq!((info.width, info.height), (800, 600));
    let images = device.swapchain_images(swapchain).unwrap();
    for &image in &images {
        let texture = device.texture_desc(image).unwrap();
        assert_eq!((texture.width, texture.height), (800, 600));
    }
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
}

#[test]
fn present_requires_acquired_image_to_return_to_present_src_layout() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x4000, 256, 128))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface))
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let acquired = device.acquire_next_image(swapchain).unwrap();
    let (image_index, texture) = match acquired {
        AcquireResult::Acquired {
            image_index,
            texture,
            ..
        } => (image_index, texture),
        AcquireResult::OutOfDate => panic!("new swapchain must be acquirable"),
    };
    let barrier = |before: TextureLayout, after: TextureLayout| {
        Barrier::Texture(TextureBarrier {
            texture,
            range: SubresourceRange::new(0, 1, 0, 1),
            sync_before: PipelineStage::ALL_COMMANDS,
            sync_after: PipelineStage::ALL_COMMANDS,
            access_before: AccessFlags::NONE,
            access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
            layout_before: before,
            layout_after: after,
            flags: BarrierFlags::NONE,
        })
    };

    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    device
        .command_barrier(
            list,
            &[barrier(
                TextureLayout::PresentSrc,
                TextureLayout::ColorAttachmentOptimal,
            )],
        )
        .unwrap();
    device.end_command_list(list).unwrap();
    device.submit(queue, &[list], None).unwrap();
    assert!(matches!(
        device.present(queue, swapchain, image_index),
        Err(RhiError::InvalidResourceState(_))
    ));
    assert_eq!(
        device.swapchain_current_image(swapchain).unwrap(),
        Some(image_index)
    );

    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    device
        .command_barrier(
            list,
            &[barrier(
                TextureLayout::ColorAttachmentOptimal,
                TextureLayout::PresentSrc,
            )],
        )
        .unwrap();
    device.end_command_list(list).unwrap();
    device.submit(queue, &[list], None).unwrap();
    assert_eq!(
        device.present(queue, swapchain, image_index).unwrap(),
        PresentResult::Presented
    );
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
}

#[test]
fn submission_presentation_sync_validates_swapchain_and_queue() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x3000, 320, 200))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface))
        .unwrap();
    let graphics = device.create_queue(QueueKind::Graphics).unwrap();
    let compute = device.create_queue(QueueKind::Compute).unwrap();
    let graphics_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let graphics_list = device.create_command_list(graphics_pool).unwrap();
    device.begin_command_list(graphics_list).unwrap();
    device.end_command_list(graphics_list).unwrap();
    let compute_pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Compute,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let compute_list = device.create_command_list(compute_pool).unwrap();
    device.begin_command_list(compute_list).unwrap();
    device.end_command_list(compute_list).unwrap();

    let submit = |queue, list, presentation| {
        device.submit_with_info(resonate_rhi::SubmitInfo {
            queue,
            command_lists: vec![list],
            waits: Vec::new(),
            signal: None,
            presentation: Some(presentation),
        })
    };
    assert!(matches!(
        submit(
            graphics,
            graphics_list,
            resonate_rhi::PresentationSubmit {
                swapchain,
                wait_for_acquire: true,
                signal_present_ready: true,
            }
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.acquire_next_image(swapchain).unwrap(),
        AcquireResult::Acquired { .. }
    ));
    assert!(matches!(
        submit(
            compute,
            compute_list,
            resonate_rhi::PresentationSubmit {
                swapchain,
                wait_for_acquire: true,
                signal_present_ready: true,
            }
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        submit(
            graphics,
            graphics_list,
            resonate_rhi::PresentationSubmit {
                swapchain,
                wait_for_acquire: false,
                signal_present_ready: false,
            }
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    submit(
        graphics,
        graphics_list,
        resonate_rhi::PresentationSubmit {
            swapchain,
            wait_for_acquire: true,
            signal_present_ready: true,
        },
    )
    .unwrap();
    assert_eq!(
        device.present(graphics, swapchain, 0),
        Ok(PresentResult::Presented)
    );
    device.destroy_command_list(compute_list).unwrap();
    device.destroy_command_pool(compute_pool).unwrap();
    device.destroy_command_list(graphics_list).unwrap();
    device.destroy_command_pool(graphics_pool).unwrap();
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
}

#[test]
fn inherit_alpha_mode_roundtrips_and_falls_back_on_null_backend() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x1000, 320, 180))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface).with_alpha_mode(AlphaMode::Inherit))
        .unwrap();
    let info = device.swapchain_info(swapchain).unwrap();
    assert_eq!(info.alpha_mode, AlphaMode::Opaque);
    assert!(info.fallback_applied);
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
}

#[test]
fn present_metadata_and_wait_require_backend_capabilities() {
    let device = make_device();
    let surface = device
        .create_surface(SurfaceDesc::new(0x3000, 320, 200))
        .unwrap();
    let swapchain = device
        .create_swapchain(SwapchainDesc::new(surface))
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let fence = device.create_fence().unwrap();
    device.acquire_next_image(swapchain).unwrap();

    assert!(matches!(
        device.present_with_info(
            queue,
            swapchain,
            0,
            PresentInfo {
                present_id: Some(1),
                fence: None,
            }
        ),
        Err(RhiError::UnsupportedFeature {
            feature: "swapchain present id"
        })
    ));
    assert!(matches!(
        device.present_with_info(
            queue,
            swapchain,
            0,
            PresentInfo {
                present_id: None,
                fence: Some(fence),
            }
        ),
        Err(RhiError::UnsupportedFeature {
            feature: "swapchain present fence"
        })
    ));
    assert!(matches!(
        device.wait_for_present(swapchain, 1, 0),
        Err(RhiError::UnsupportedFeature {
            feature: "swapchain present wait"
        })
    ));
    assert_eq!(
        device.present_with_info(queue, swapchain, 0, PresentInfo::default()),
        Ok(PresentResult::Presented)
    );
    device.destroy_fence(fence).unwrap();
    device.destroy_swapchain(swapchain).unwrap();
    device.destroy_surface(surface).unwrap();
    device.destroy_queue(queue).unwrap();
}
