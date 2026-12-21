use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, BindingLayoutDesc, ClearColorValue,
    ColorAttachmentDesc, ColorTargetState, CommandPoolDesc, Device, DeviceDesc,
    FramebufferAttachment, FramebufferDesc, GraphicsPipelineDesc, Instance, InstanceDesc,
    MemoryKind, PipelineLayoutDesc, PipelineStage, PrimitiveState, QueueKind, RecordedCommand,
    Rect2D, RenderPassBeginInfo, RenderPassDesc, RhiError, ShaderModuleDesc, ShaderStage,
    SubpassDependencyDesc, SubpassDependencyEndpoint, SubpassDependencyRegion, TextureAspect,
    TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage,
    TextureViewDesc, TextureViewType, Viewport,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap()
}

fn render_pass(subpass_count: u32, dependencies: Vec<SubpassDependencyDesc>) -> RenderPassDesc {
    RenderPassDesc {
        color_attachments: vec![ColorAttachmentDesc {
            format: TextureFormat::Rgba8Unorm,
            sample_count: 1,
            load_op: AttachmentLoadOp::Clear,
            store_op: AttachmentStoreOp::Store,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
        resolve_attachments: Vec::new(),
        subpass_count,
        subpass_dependencies: dependencies,
        subpass_attachments: Vec::new(),
    }
}

#[test]
fn subpass_descriptors_validate_dependencies_regions_and_pipeline_subpass() {
    let device = device();
    assert!(matches!(
        device.create_render_pass(render_pass(0, Vec::new())),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_render_pass(render_pass(
            2,
            vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::External,
                dst_subpass: SubpassDependencyEndpoint::Subpass(2),
                src_stage: PipelineStage::ALL_COMMANDS,
                dst_stage: PipelineStage::RENDER_TARGET,
                src_access: AccessFlags::NONE,
                dst_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                region: None,
            }]
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_render_pass(render_pass(
            2,
            vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::Subpass(0),
                dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                src_stage: PipelineStage::RENDER_TARGET,
                dst_stage: PipelineStage::FRAGMENT_SHADER,
                src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                dst_access: AccessFlags::SHADER_SAMPLED_READ,
                region: Some(SubpassDependencyRegion {
                    attachment: 1,
                    aspect: TextureAspect::Color,
                }),
            }]
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_render_pass(render_pass(
            2,
            vec![SubpassDependencyDesc {
                src_subpass: SubpassDependencyEndpoint::Subpass(0),
                dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                src_stage: PipelineStage::RENDER_TARGET,
                dst_stage: PipelineStage::FRAGMENT_SHADER,
                src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                dst_access: AccessFlags::SHADER_SAMPLED_READ,
                region: Some(SubpassDependencyRegion {
                    attachment: 0,
                    aspect: TextureAspect::Depth,
                }),
            }]
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    let pass = device
        .create_render_pass(render_pass(
            2,
            vec![
                SubpassDependencyDesc {
                    src_subpass: SubpassDependencyEndpoint::External,
                    dst_subpass: SubpassDependencyEndpoint::Subpass(0),
                    src_stage: PipelineStage::ALL_COMMANDS,
                    dst_stage: PipelineStage::RENDER_TARGET,
                    src_access: AccessFlags::NONE,
                    dst_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                    region: None,
                },
                SubpassDependencyDesc {
                    src_subpass: SubpassDependencyEndpoint::Subpass(0),
                    dst_subpass: SubpassDependencyEndpoint::Subpass(1),
                    src_stage: PipelineStage::RENDER_TARGET,
                    dst_stage: PipelineStage::FRAGMENT_SHADER,
                    src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                    dst_access: AccessFlags::SHADER_SAMPLED_READ,
                    region: Some(SubpassDependencyRegion {
                        attachment: 0,
                        aspect: TextureAspect::Color,
                    }),
                },
            ],
        ))
        .unwrap();
    assert_eq!(device.render_pass_desc(pass).unwrap().subpass_count, 2);
    assert_eq!(
        device
            .render_pass_desc(pass)
            .unwrap()
            .subpass_dependencies
            .len(),
        2
    );

    let vertex = device
        .create_shader_module(ShaderModuleDesc::new(
            "vs_main",
            ShaderStage::Vertex,
            vec![1],
        ))
        .unwrap();
    let fragment = device
        .create_shader_module(ShaderModuleDesc::new(
            "fs_main",
            ShaderStage::Fragment,
            vec![2],
        ))
        .unwrap();
    let binding_layout = device
        .create_binding_layout(BindingLayoutDesc::new())
        .unwrap();
    let pipeline_layout = device
        .create_pipeline_layout(PipelineLayoutDesc {
            binding_layout,
            push_constant_ranges: Vec::new(),
        })
        .unwrap();
    let mut desc = GraphicsPipelineDesc::new(pipeline_layout, vertex, pass);
    desc.fragment_shader = Some(fragment);
    desc.primitive = PrimitiveState::default();
    desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba8Unorm)];
    desc.subpass = 1;
    desc.viewport = Some(Viewport {
        x: 0.0,
        y: 0.0,
        width: 64.0,
        height: 64.0,
        min_depth: 0.0,
        max_depth: 1.0,
    });
    desc.scissor = Some(Rect2D {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    });
    let pipeline = device.create_graphics_pipeline(desc.clone()).unwrap();
    let stored = device.graphics_pipeline_desc(pipeline).unwrap();
    assert_eq!(stored.subpass, 1);
    desc.subpass = 2;
    assert!(matches!(
        device.create_graphics_pipeline(desc),
        Err(RhiError::InvalidArgument(_))
    ));
}

#[test]
fn render_pass_encoder_next_subpass_enforces_subpass_count() {
    let device = device();
    let pass = device
        .create_render_pass(render_pass(2, Vec::new()))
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
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::RENDER_TARGET,
                AccessFlags::COLOR_ATTACHMENT_WRITE,
                TextureLayout::ColorAttachmentOptimal,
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
    let framebuffer = device
        .create_framebuffer(FramebufferDesc {
            render_pass: pass,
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
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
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
                    width: 32,
                    height: 32,
                },
                clear_colors: vec![ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])],
                clear_depth_stencil: None,
            },
        )
        .unwrap();
    encoder.next_subpass().unwrap();
    assert!(matches!(
        encoder.next_subpass(),
        Err(RhiError::InvalidArgument(_))
    ));
    encoder.end().unwrap();
    device.end_command_list(list).unwrap();
    let commands = device.command_list_commands(list).unwrap();
    assert!(commands.contains(&RecordedCommand::NextSubpass(1)));
}

#[test]
fn explicit_subpass_attachment_bindings_validate_and_expand() {
    let device = device();
    let pass = device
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
                dst_stage: PipelineStage::FRAGMENT_SHADER,
                src_access: AccessFlags::COLOR_ATTACHMENT_WRITE,
                dst_access: AccessFlags::INPUT_ATTACHMENT_READ,
                region: Some(SubpassDependencyRegion {
                    attachment: 0,
                    aspect: TextureAspect::Color,
                }),
            }],
            subpass_attachments: vec![
                resonate_rhi::SubpassAttachmentBindings {
                    color_attachments: vec![0],
                    depth_stencil: false,
                    input_attachments: Vec::new(),
                    resolve_attachments: false,
                    preserve_attachments: Vec::new(),
                },
                resonate_rhi::SubpassAttachmentBindings {
                    color_attachments: Vec::new(),
                    depth_stencil: false,
                    input_attachments: vec![0],
                    resolve_attachments: false,
                    preserve_attachments: Vec::new(),
                },
            ],
        })
        .unwrap();
    let desc = device.render_pass_desc(pass).unwrap();
    let first = desc.effective_subpass_bindings(0).unwrap();
    assert_eq!(first.color_attachments, vec![0]);
    assert!(first.input_attachments.is_empty());
    let second = desc.effective_subpass_bindings(1).unwrap();
    assert!(second.color_attachments.is_empty());
    assert_eq!(second.input_attachments, vec![0]);
    assert!(desc.effective_subpass_bindings(2).is_none());

    let shared = render_pass(2, Vec::new());
    let shared = device.create_render_pass(shared).unwrap();
    let shared_desc = device.render_pass_desc(shared).unwrap();
    assert_eq!(
        shared_desc
            .effective_subpass_bindings(1)
            .unwrap()
            .color_attachments,
        vec![0]
    );

    let mismatched_binding_count = RenderPassDesc {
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
        subpass_dependencies: Vec::new(),
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: vec![0],
            depth_stencil: false,
            input_attachments: Vec::new(),
            resolve_attachments: false,
            preserve_attachments: Vec::new(),
        }],
    };
    assert!(matches!(
        device.create_render_pass(mismatched_binding_count),
        Err(RhiError::InvalidArgument(_))
    ));

    let feedback_binding = RenderPassDesc {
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
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: vec![0],
            depth_stencil: false,
            input_attachments: vec![0],
            resolve_attachments: false,
            preserve_attachments: Vec::new(),
        }],
    };
    assert!(matches!(
        device.create_render_pass(feedback_binding),
        Err(RhiError::InvalidArgument(_))
    ));

    let out_of_range_input = RenderPassDesc {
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
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: Vec::new(),
            depth_stencil: false,
            input_attachments: vec![1],
            resolve_attachments: false,
            preserve_attachments: Vec::new(),
        }],
    };
    assert!(matches!(
        device.create_render_pass(out_of_range_input),
        Err(RhiError::InvalidArgument(_))
    ));

    let depth_as_input = RenderPassDesc {
        color_attachments: vec![ColorAttachmentDesc {
            format: TextureFormat::Rgba8Unorm,
            sample_count: 1,
            load_op: AttachmentLoadOp::Clear,
            store_op: AttachmentStoreOp::Store,
        }],
        depth_stencil: Some(resonate_rhi::DepthStencilAttachmentDesc {
            format: TextureFormat::D32Float,
            sample_count: 1,
            load_op: AttachmentLoadOp::Clear,
            store_op: AttachmentStoreOp::Store,
            stencil_load_op: None,
            stencil_store_op: None,
            resolve_format: None,
            depth_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
            stencil_resolve_mode: resonate_rhi::DepthStencilResolveMode::SampleZero,
        }),
        input_attachments: Vec::new(),
        resolve_attachments: Vec::new(),
        subpass_count: 1,
        subpass_dependencies: Vec::new(),
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: vec![0],
            depth_stencil: true,
            input_attachments: vec![1],
            resolve_attachments: false,
            preserve_attachments: Vec::new(),
        }],
    };
    assert!(matches!(
        device.create_render_pass(depth_as_input),
        Err(RhiError::InvalidArgument(_))
    ));

    let inactive_resolve = RenderPassDesc {
        color_attachments: vec![ColorAttachmentDesc {
            format: TextureFormat::Rgba8Unorm,
            sample_count: 4,
            load_op: AttachmentLoadOp::Clear,
            store_op: AttachmentStoreOp::Store,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
        resolve_attachments: vec![resonate_rhi::ResolveAttachmentDesc {
            color_attachment: 0,
            format: TextureFormat::Rgba8Unorm,
        }],
        subpass_count: 1,
        subpass_dependencies: Vec::new(),
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: vec![0],
            depth_stencil: false,
            input_attachments: Vec::new(),
            resolve_attachments: false,
            preserve_attachments: Vec::new(),
        }],
    };
    assert!(matches!(
        device.create_render_pass(inactive_resolve),
        Err(RhiError::InvalidArgument(_))
    ));
}

#[test]
fn explicit_subpass_preserve_attachments_cannot_overlap_references() {
    let device = device();
    let pass = RenderPassDesc {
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
        subpass_attachments: vec![resonate_rhi::SubpassAttachmentBindings {
            color_attachments: vec![0],
            depth_stencil: false,
            input_attachments: Vec::new(),
            resolve_attachments: false,
            preserve_attachments: vec![0],
        }],
    };
    assert!(matches!(
        device.create_render_pass(pass),
        Err(RhiError::InvalidArgument(_))
    ));
}
