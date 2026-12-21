use resonate_rhi::{
    AccessFlags, DeviceDesc, Instance, MemoryKind, PipelineStage, RhiError, TextureAspect,
    TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState, TextureUsage,
    TextureViewDesc, TextureViewType,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_texture_view_can_reinterpret_color_format() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan view format test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan view format test: no Vulkan physical devices");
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
            width: 16,
            height: 16,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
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
            format: Some(TextureFormat::Rgba8UnormSrgb),
            aspect: TextureAspect::Color,
            base_mip_level: 0,
            mip_level_count: 1,
            base_array_layer: 0,
            array_layer_count: 1,
        })
        .unwrap();
    assert!(
        resonate_rhi_vulkan::vulkan_device(&device)
            .unwrap()
            .raw_image_view(view)
            .is_some()
    );
    device.destroy_texture_view(view).unwrap();
    device.destroy_texture(texture).unwrap();
}
