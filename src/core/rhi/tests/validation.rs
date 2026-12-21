use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, ClearColorValue,
    ColorAttachmentDesc, CommandPoolDesc, Device, DeviceDesc, FramebufferAttachment,
    FramebufferDesc, InputAttachmentDesc, Instance, InstanceDesc, MemoryKind, PipelineStage,
    Rect2D, RenderPassBeginInfo, RenderPassDesc, ResolveAttachmentDesc, RhiError, SubresourceRange,
    TextureBarrier, TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState,
    TextureUsage, TextureViewDesc, TextureViewType,
};

fn make_device(enable_validation: bool) -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance
        .create_device(0, DeviceDesc { enable_validation })
        .unwrap()
}

fn texture_desc(mip_levels: u32, layers: u32) -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 64,
        height: 64,
        depth_or_layers: layers,
        mip_levels,
        sample_count: 1,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsage::COLOR_ATTACHMENT
            | TextureUsage::SAMPLED
            | TextureUsage::COPY_SRC
            | TextureUsage::COPY_DST,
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
    base_mip_level: u32,
    mip_level_count: u32,
    base_array_layer: u32,
    array_layer_count: u32,
    before: TextureLayout,
    after: TextureLayout,
) -> Barrier {
    Barrier::Texture(TextureBarrier {
        texture,
        range: SubresourceRange::new(
            base_mip_level,
            mip_level_count,
            base_array_layer,
            array_layer_count,
        ),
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
fn validation_tracks_texture_subresource_layouts_atomically() {
    let device = make_device(true);
    assert!(device.validation_enabled());
    let texture = device.create_texture(texture_desc(2, 2)).unwrap();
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
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                2,
                0,
                2,
                TextureLayout::Undefined,
                TextureLayout::TransferDstOptimal,
            )],
        )
        .unwrap();
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                1,
                TextureLayout::TransferDstOptimal,
                TextureLayout::ShaderReadOnlyOptimal,
            )],
        )
        .unwrap();

    assert!(matches!(
        device.command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                2,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::TransferSrcOptimal,
            )]
        ),
        Err(RhiError::InvalidResourceState(_))
    ));
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                1,
                1,
                TextureLayout::TransferDstOptimal,
                TextureLayout::ShaderReadOnlyOptimal,
            )],
        )
        .unwrap();
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                2,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::TransferSrcOptimal,
            )],
        )
        .unwrap();
    assert!(matches!(
        device.command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                2,
                0,
                2,
                TextureLayout::TransferDstOptimal,
                TextureLayout::ColorAttachmentOptimal,
            )]
        ),
        Err(RhiError::InvalidResourceState(_))
    ));
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                1,
                1,
                0,
                2,
                TextureLayout::TransferDstOptimal,
                TextureLayout::ColorAttachmentOptimal,
            )],
        )
        .unwrap();
    assert_eq!(device.command_list_barriers(list).unwrap().len(), 5);

    // A failing barrier batch must not apply earlier barriers in the same batch.
    assert!(matches!(
        device.command_barrier(
            list,
            &[
                texture_barrier(
                    texture,
                    1,
                    1,
                    0,
                    1,
                    TextureLayout::ColorAttachmentOptimal,
                    TextureLayout::ShaderReadOnlyOptimal,
                ),
                texture_barrier(
                    texture,
                    1,
                    1,
                    1,
                    1,
                    TextureLayout::TransferDstOptimal,
                    TextureLayout::ColorAttachmentOptimal,
                ),
            ]
        ),
        Err(RhiError::InvalidResourceState(_))
    ));
    assert_eq!(device.command_list_barriers(list).unwrap().len(), 5);
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                1,
                1,
                0,
                1,
                TextureLayout::ColorAttachmentOptimal,
                TextureLayout::ShaderReadOnlyOptimal,
            )],
        )
        .unwrap();
    assert_eq!(device.command_list_barriers(list).unwrap().len(), 6);

    // Without validation enabled, the null backend does not track layouts.
    let unvalidated = make_device(false);
    let texture = unvalidated.create_texture(texture_desc(1, 1)).unwrap();
    let pool = unvalidated
        .create_command_pool(CommandPoolDesc {
            queue: resonate_rhi::QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = unvalidated.create_command_list(pool).unwrap();
    unvalidated.begin_command_list(list).unwrap();
    unvalidated
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                1,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::TransferDstOptimal,
            )],
        )
        .unwrap();
}

#[test]
fn validation_checks_render_pass_attachment_layouts() {
    let device = make_device(true);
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
    let texture = device.create_texture(texture_desc(1, 1)).unwrap();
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
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: resonate_rhi::QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    let begin_info = RenderPassBeginInfo {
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

    assert!(matches!(
        device.begin_render_pass(list, begin_info.clone()),
        Err(RhiError::InvalidResourceState(_))
    ));
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                1,
                TextureLayout::Undefined,
                TextureLayout::ColorAttachmentOptimal,
            )],
        )
        .unwrap();
    device
        .begin_render_pass(list, begin_info.clone())
        .unwrap()
        .end()
        .unwrap();
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                1,
                TextureLayout::ColorAttachmentOptimal,
                TextureLayout::ShaderReadOnlyOptimal,
            )],
        )
        .unwrap();
    assert!(matches!(
        device.begin_render_pass(list, begin_info.clone()),
        Err(RhiError::InvalidResourceState(_))
    ));
    device
        .command_barrier(
            list,
            &[texture_barrier(
                texture,
                0,
                1,
                0,
                1,
                TextureLayout::ShaderReadOnlyOptimal,
                TextureLayout::ColorAttachmentOptimal,
            )],
        )
        .unwrap();
    device
        .begin_render_pass(list, begin_info)
        .unwrap()
        .end()
        .unwrap();
    device.end_command_list(list).unwrap();
}

#[test]
fn input_attachments_validate_usage_layout_and_view_references() {
    let device = make_device(true);
    let color_texture = device
        .create_texture(TextureDesc {
            initial_state: TextureState::new(
                PipelineStage::RENDER_TARGET,
                AccessFlags::COLOR_ATTACHMENT_WRITE,
                TextureLayout::ColorAttachmentOptimal,
            ),
            ..texture_desc(1, 1)
        })
        .unwrap();
    let input_texture = device
        .create_texture(TextureDesc {
            usage: TextureUsage::INPUT_ATTACHMENT | TextureUsage::SAMPLED,
            initial_state: TextureState::new(
                PipelineStage::FRAGMENT_SHADER,
                AccessFlags::SHADER_SAMPLED_READ,
                TextureLayout::ShaderReadOnlyOptimal,
            ),
            ..texture_desc(1, 1)
        })
        .unwrap();
    let color_view = device
        .create_texture_view(TextureViewDesc {
            texture: color_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: resonate_rhi::TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    let input_view = device
        .create_texture_view(TextureViewDesc {
            texture: input_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: resonate_rhi::TextureAspect::Color,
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
            input_attachments: vec![InputAttachmentDesc {
                format: TextureFormat::Rgba8Unorm,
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
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: vec![FramebufferAttachment {
                view: input_view,
                resolve_view: None,
            }],
        })
        .unwrap();
    assert!(matches!(
        device.destroy_texture_view(input_view),
        Err(RhiError::ResourceInUse(_))
    ));
    let sampled_only = device
        .create_texture(TextureDesc {
            usage: TextureUsage::SAMPLED,
            ..texture_desc(1, 1)
        })
        .unwrap();
    let sampled_view = device
        .create_texture_view(TextureViewDesc {
            texture: sampled_only,
            view_type: TextureViewType::D2,
            format: None,
            aspect: resonate_rhi::TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: vec![FramebufferAttachment {
                view: sampled_view,
                resolve_view: None,
            }],
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: color_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    let depth_input_pass = device
        .create_render_pass(RenderPassDesc {
            color_attachments: Vec::new(),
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
    device.destroy_render_pass(depth_input_pass).unwrap();

    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: resonate_rhi::QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    let info = RenderPassBeginInfo {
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
    device
        .begin_render_pass(list, info.clone())
        .unwrap()
        .end()
        .unwrap();
    device.end_command_list(list).unwrap();
}

#[test]
fn resolve_attachments_require_matching_multisampled_color_targets_and_views() {
    let device = make_device(true);
    let color_pass =
        |sample_count: u8, format: TextureFormat, resolve: Vec<ResolveAttachmentDesc>| {
            device.create_render_pass(RenderPassDesc {
                color_attachments: vec![ColorAttachmentDesc {
                    format,
                    sample_count,
                    load_op: AttachmentLoadOp::Clear,
                    store_op: AttachmentStoreOp::Store,
                }],
                depth_stencil: None,
                input_attachments: Vec::new(),
                resolve_attachments: resolve,
                subpass_count: 1,
                subpass_dependencies: Vec::new(),
                subpass_attachments: Vec::new(),
            })
        };
    let valid_resolve = vec![ResolveAttachmentDesc {
        color_attachment: 0,
        format: TextureFormat::Rgba8Unorm,
    }];
    assert!(color_pass(4, TextureFormat::Rgba8Unorm, Vec::new()).is_ok());
    assert!(matches!(
        color_pass(
            4,
            TextureFormat::Rgba8Unorm,
            vec![ResolveAttachmentDesc {
                color_attachment: 1,
                format: TextureFormat::Rgba8Unorm,
            }]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        color_pass(
            4,
            TextureFormat::Rgba8Unorm,
            vec![
                ResolveAttachmentDesc {
                    color_attachment: 0,
                    format: TextureFormat::Rgba8Unorm,
                },
                ResolveAttachmentDesc {
                    color_attachment: 0,
                    format: TextureFormat::Rgba8Unorm,
                },
            ]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        color_pass(1, TextureFormat::Rgba8Unorm, valid_resolve.clone()),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        color_pass(
            4,
            TextureFormat::Rgba8Unorm,
            vec![ResolveAttachmentDesc {
                color_attachment: 0,
                format: TextureFormat::Bgra8Unorm,
            }]
        ),
        Err(RhiError::InvalidArgument(_))
    ));

    let msaa_texture = device
        .create_texture(TextureDesc {
            sample_count: 4,
            ..texture_desc(1, 1)
        })
        .unwrap();
    let resolve_texture = device
        .create_texture(TextureDesc {
            sample_count: 1,
            ..texture_desc(1, 1)
        })
        .unwrap();
    let view = |texture| {
        device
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
            .unwrap()
    };
    let msaa_view = view(msaa_texture);
    let resolve_view = view(resolve_texture);
    let pass = color_pass(4, TextureFormat::Rgba8Unorm, valid_resolve).unwrap();
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass: pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: msaa_view,
                resolve_view: None,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass: pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: msaa_view,
                resolve_view: Some(resolve_view),
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        })
        .unwrap();
    let pass_without_resolve = color_pass(4, TextureFormat::Rgba8Unorm, Vec::new()).unwrap();
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass: pass_without_resolve,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: vec![FramebufferAttachment {
                view: msaa_view,
                resolve_view: Some(resolve_view),
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));

    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_render_pass(pass).unwrap();
    device.destroy_render_pass(pass_without_resolve).unwrap();
    device.destroy_texture_view(resolve_view).unwrap();
    device.destroy_texture_view(msaa_view).unwrap();
    device.destroy_texture(resolve_texture).unwrap();
    device.destroy_texture(msaa_texture).unwrap();
}

#[test]
fn depth_resolve_validation_requires_multisampled_depth_and_matching_resolve_view() {
    use resonate_rhi::{
        DepthStencilAttachmentDesc, DepthStencilResolveMode, SubpassAttachmentBindings,
        TextureAspect,
    };

    let device = make_device(true);
    let depth_pass = |sample_count: u8,
                      resolve_format: Option<TextureFormat>,
                      depth_mode: DepthStencilResolveMode,
                      subpass_attachments: Vec<SubpassAttachmentBindings>| {
        device.create_render_pass(RenderPassDesc {
            color_attachments: Vec::new(),
            depth_stencil: Some(DepthStencilAttachmentDesc {
                format: TextureFormat::D32Float,
                sample_count,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
                stencil_load_op: None,
                stencil_store_op: None,
                resolve_format,
                depth_resolve_mode: depth_mode,
                stencil_resolve_mode: DepthStencilResolveMode::SampleZero,
            }),
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments,
        })
    };
    assert!(
        depth_pass(
            4,
            Some(TextureFormat::D32Float),
            DepthStencilResolveMode::Average,
            Vec::new()
        )
        .is_ok()
    );
    assert!(matches!(
        depth_pass(
            1,
            Some(TextureFormat::D32Float),
            DepthStencilResolveMode::Average,
            Vec::new()
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        depth_pass(
            4,
            Some(TextureFormat::D24UnormS8Uint),
            DepthStencilResolveMode::Average,
            Vec::new()
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        depth_pass(
            4,
            Some(TextureFormat::D32Float),
            DepthStencilResolveMode::Average,
            vec![SubpassAttachmentBindings {
                color_attachments: Vec::new(),
                depth_stencil: true,
                input_attachments: Vec::new(),
                resolve_attachments: false,
                preserve_attachments: Vec::new(),
            }]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        depth_pass(
            4,
            Some(TextureFormat::D32Float),
            DepthStencilResolveMode::Average,
            vec![SubpassAttachmentBindings {
                color_attachments: Vec::new(),
                depth_stencil: false,
                input_attachments: Vec::new(),
                resolve_attachments: true,
                preserve_attachments: Vec::new(),
            }]
        ),
        Err(RhiError::InvalidArgument(_))
    ));

    let depth_pass = depth_pass(
        4,
        Some(TextureFormat::D32Float),
        DepthStencilResolveMode::Average,
        Vec::new(),
    )
    .unwrap();
    let depth_texture = |sample_count| {
        device
            .create_texture(TextureDesc {
                format: TextureFormat::D32Float,
                sample_count,
                usage: TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::SAMPLED,
                ..texture_desc(1, 1)
            })
            .unwrap()
    };
    let msaa = depth_texture(4);
    let resolve = depth_texture(1);
    let color = device.create_texture(texture_desc(1, 1)).unwrap();
    let depth_view = |texture, aspect| {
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
    };
    let msaa_view = depth_view(msaa, TextureAspect::Depth);
    let resolve_view = depth_view(resolve, TextureAspect::Depth);
    let invalid_resolve_view = depth_view(color, TextureAspect::Color);
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass: depth_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: Vec::new(),
            depth_stencil: Some(FramebufferAttachment {
                view: msaa_view,
                resolve_view: None,
            }),
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_framebuffer(FramebufferDesc {
            render_pass: depth_pass,
            width: 64,
            height: 64,
            layers: 1,
            color_attachments: Vec::new(),
            depth_stencil: Some(FramebufferAttachment {
                view: msaa_view,
                resolve_view: Some(invalid_resolve_view),
            }),
            input_attachments: Vec::new(),
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass: depth_pass,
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
    device.destroy_framebuffer(framebuffer).unwrap();
    device.destroy_texture_view(invalid_resolve_view).unwrap();
    device.destroy_texture_view(resolve_view).unwrap();
    device.destroy_texture_view(msaa_view).unwrap();
    device.destroy_texture(color).unwrap();
    device.destroy_texture(resolve).unwrap();
    device.destroy_texture(msaa).unwrap();
    device.destroy_render_pass(depth_pass).unwrap();
}
