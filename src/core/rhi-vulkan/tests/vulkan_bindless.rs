use resonate_rhi::{
    AccessFlags, BindingDesc, BindingLayoutDesc, BindingResource, BindingSetWrite, BindingType,
    BufferDesc, BufferState, BufferUsage, DeviceDesc, MemoryKind, PipelineStage, RhiError,
    SamplerDesc, ShaderStageFlags, TextureAspect, TextureDesc, TextureDimension, TextureFormat,
    TextureLayout, TextureState, TextureUsage, TextureViewDesc, TextureViewType,
};

#[test]
fn vulkan_bindless_descriptor_indexing_and_fallback_contract() {
    let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping Vulkan bindless test: no Vulkan loader available");
            return;
        }
        Err(error) => panic!("unexpected Vulkan bindless instance error: {error}"),
    };
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan bindless test: no Vulkan physical devices");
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
    if !caps.features.bindless {
        // Fallback contract: sparse descriptor arrays must be rejected when
        // descriptor indexing is unavailable, while fixed bindings still work.
        assert_eq!(caps.bindless, resonate_rhi::BindlessCaps::NONE);
        assert!(matches!(
            device.create_binding_layout(
                BindingLayoutDesc::new().with_binding(
                    BindingDesc::new(
                        0,
                        0,
                        BindingType::SampledTexture,
                        ShaderStageFlags::FRAGMENT
                    )
                    .with_count(4)
                    .with_partially_bound(true)
                )
            ),
            Err(RhiError::UnsupportedFeature { .. })
        ));
        if let Some(report) = backend_instance.validation_report() {
            assert_eq!(report.error_count(), 0);
        }
        return;
    }

    assert!(caps.bindless.max_sampled_images > 0);
    assert!(caps.bindless.max_samplers > 0);
    assert!(caps.bindless.max_storage_buffers > 0);

    let sampled_count = caps.bindless.max_sampled_images.min(8);
    let sampler_count = caps.bindless.max_samplers.min(8);
    let storage_buffer_count = caps.bindless.max_storage_buffers.min(8);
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
                    .with_count(sampled_count)
                    .with_partially_bound(true),
                )
                .with_binding(
                    BindingDesc::new(0, 1, BindingType::Sampler, ShaderStageFlags::FRAGMENT)
                        .with_count(sampler_count)
                        .with_partially_bound(true),
                )
                .with_binding(
                    BindingDesc::new(0, 2, BindingType::StorageBuffer, ShaderStageFlags::COMPUTE)
                        .with_count(storage_buffer_count)
                        .with_partially_bound(true),
                ),
        )
        .unwrap();
    let binding_set = device.create_binding_set(layout).unwrap();
    if sampled_count > 0 && sampler_count > 1 && storage_buffer_count > 0 {
        let texture = device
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
        let sampler = device.create_sampler(SamplerDesc::default()).unwrap();
        let buffer = device
            .create_buffer(BufferDesc {
                size: 256,
                usage: BufferUsage::STORAGE | BufferUsage::COPY_DST,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            })
            .unwrap();
        device
            .update_binding_set(
                binding_set,
                &[
                    BindingSetWrite::new(
                        0,
                        0,
                        sampled_count - 1,
                        BindingResource::TextureView(view),
                    ),
                    BindingSetWrite::new(
                        0,
                        1,
                        sampler_count - 1,
                        BindingResource::Sampler(sampler),
                    ),
                    BindingSetWrite::new(
                        0,
                        2,
                        storage_buffer_count - 1,
                        BindingResource::Buffer {
                            buffer,
                            offset: 0,
                            size: 256,
                        },
                    ),
                ],
            )
            .unwrap();
        assert_eq!(device.binding_set_writes(binding_set).unwrap().len(), 3);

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

        device.destroy_binding_set(binding_set).unwrap();
        device.destroy_binding_layout(layout).unwrap();
        device.destroy_buffer(buffer).unwrap();
        device.destroy_sampler(sampler).unwrap();
        device.destroy_texture_view(view).unwrap();
        device.destroy_texture(texture).unwrap();
    } else {
        device.destroy_binding_set(binding_set).unwrap();
        device.destroy_binding_layout(layout).unwrap();
    }
    if let Some(report) = backend_instance.validation_report() {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors for bindless descriptors: {:?}",
            report.last_message()
        );
    }
}
