use resonate_rhi::{
    AccessFlags, BindingDesc, BindingLayoutDesc, BindingResource, BindingSetWrite, BindingType,
    BufferDesc, BufferState, BufferUsage, DeviceDesc, Instance, MemoryKind, PipelineStage,
    RhiError, SamplerDesc, ShaderStageFlags, TextureAspect, TextureDesc, TextureDimension,
    TextureFormat, TextureLayout, TextureState, TextureUsage, TextureViewDesc, TextureViewType,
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

#[test]
fn bindless_binding_layout_validation_and_sparse_updates() {
    let device = make_device();
    let caps = device.caps();
    assert!(caps.features.bindless);
    assert!(caps.bindless.max_sampled_images > 0);
    assert!(caps.bindless.max_samplers > 0);
    assert!(caps.bindless.max_storage_buffers > 0);
    assert_eq!(
        caps.bindless.capacity_for(BindingType::SampledTexture),
        caps.bindless.max_sampled_images
    );

    let sampled_texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 16,
            height: 16,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let sampled_view = device
        .create_texture_view(TextureViewDesc {
            texture: sampled_texture,
            view_type: TextureViewType::D2,
            format: None,
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    let sampler = device.create_sampler(SamplerDesc::default()).unwrap();
    let storage_buffer = device
        .create_buffer(BufferDesc {
            size: 256,
            usage: BufferUsage::STORAGE | BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();

    // Capacity overflow is rejected before reaching the backend.
    assert!(matches!(
        device.create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(
                    0,
                    0,
                    BindingType::SampledTexture,
                    ShaderStageFlags::FRAGMENT
                )
                .with_count(caps.bindless.max_sampled_images + 1)
                .with_partially_bound(true)
            )
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    // Dynamic offsets and partial binding are mutually exclusive.
    assert!(matches!(
        device.create_binding_layout(
            BindingLayoutDesc::new().with_binding(
                BindingDesc::new(0, 0, BindingType::UniformBuffer, ShaderStageFlags::FRAGMENT)
                    .with_dynamic_offset(true)
                    .with_partially_bound(true)
            )
        ),
        Err(RhiError::InvalidArgument(_))
    ));

    let layout = device
        .create_binding_layout(
            BindingLayoutDesc::new()
                .with_binding(
                    BindingDesc::new(
                        0,
                        0,
                        BindingType::SampledTexture,
                        ShaderStageFlags::FRAGMENT,
                    )
                    .with_count(8)
                    .with_partially_bound(true),
                )
                .with_binding(
                    BindingDesc::new(0, 1, BindingType::Sampler, ShaderStageFlags::FRAGMENT)
                        .with_count(8)
                        .with_partially_bound(true),
                )
                .with_binding(
                    BindingDesc::new(0, 2, BindingType::StorageBuffer, ShaderStageFlags::COMPUTE)
                        .with_count(8)
                        .with_partially_bound(true),
                ),
        )
        .unwrap();
    let desc = device.binding_layout_desc(layout).unwrap();
    assert!(desc.bindings.iter().all(|binding| binding.partially_bound));
    assert_eq!(desc.bindings[0].count, 8);

    let binding_set = device.create_binding_set(layout).unwrap();
    device
        .update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                0,
                1,
                BindingResource::TextureView(sampled_view),
            )],
        )
        .unwrap();
    device
        .update_binding_set(
            binding_set,
            &[
                BindingSetWrite::new(0, 0, 6, BindingResource::TextureView(sampled_view)),
                BindingSetWrite::new(0, 1, 3, BindingResource::Sampler(sampler)),
                BindingSetWrite::new(
                    0,
                    2,
                    7,
                    BindingResource::Buffer {
                        buffer: storage_buffer,
                        offset: 0,
                        size: 256,
                    },
                ),
            ],
        )
        .unwrap();
    assert_eq!(device.binding_set_writes(binding_set).unwrap().len(), 4);

    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[
                BindingSetWrite::new(0, 0, 2, BindingResource::TextureView(sampled_view)),
                BindingSetWrite::new(0, 0, 2, BindingResource::TextureView(sampled_view)),
            ]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                0,
                8,
                BindingResource::TextureView(sampled_view)
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                2,
                0,
                BindingResource::TextureView(sampled_view)
            )]
        ),
        Err(RhiError::InvalidArgument(_))
    ));

    assert!(matches!(
        device.destroy_texture_view(sampled_view),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_sampler(sampler),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_buffer(storage_buffer),
        Err(RhiError::ResourceInUse(_))
    ));

    device.destroy_binding_set(binding_set).unwrap();
    device.destroy_binding_layout(layout).unwrap();
    device.destroy_buffer(storage_buffer).unwrap();
    device.destroy_sampler(sampler).unwrap();
    device.destroy_texture_view(sampled_view).unwrap();
    device.destroy_texture(sampled_texture).unwrap();
}
