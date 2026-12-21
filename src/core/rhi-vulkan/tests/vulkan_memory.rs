use resonate_rhi::{
    AccessFlags, BufferDesc, BufferState, BufferUsage, DeviceDesc, MemoryKind, PipelineStage,
    RhiError, TextureDesc, TextureDimension, TextureFormat, TextureLayout, TextureState,
    TextureUsage,
};

#[test]
fn vulkan_memory_info_reports_heaps_budget_and_allocation_updates() {
    let instance = match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping Vulkan memory test: no Vulkan loader available");
            return;
        }
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan memory test: no Vulkan physical devices");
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
    let vulkan = resonate_rhi_vulkan::vulkan_device(&device).unwrap();
    let initial = device.memory_info().unwrap();
    assert_eq!(initial.allocation_count, 0);
    assert_eq!(initial.allocated_bytes, 0);
    assert_eq!(initial.mapped_bytes, 0);
    assert!(!initial.heaps.is_empty());
    assert!(
        initial
            .heaps
            .iter()
            .any(|heap| heap.device_local && heap.size_bytes > 0)
    );
    for heap in &initial.heaps {
        assert_eq!(heap.budget_bytes.is_some(), heap.usage_bytes.is_some());
    }
    if vulkan.memory_budget_supported() {
        assert!(
            initial
                .heaps
                .iter()
                .any(|heap| heap.budget_bytes.is_some() && heap.usage_bytes.is_some()),
            "VK_EXT_memory_budget enabled but no heap budget was reported"
        );
    }

    let buffer = device
        .create_buffer(BufferDesc {
            size: 4096,
            usage: BufferUsage::UNIFORM | BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let created = device.memory_info().unwrap();
    assert_eq!(created.allocation_count, 1);
    assert!(created.allocated_bytes >= 4096);
    assert_eq!(created.mapped_bytes, 0);

    {
        let mapping = device.map_buffer(buffer, 0, 4096).unwrap();
        assert_eq!(mapping.len(), 4096);
        let mapped = device.memory_info().unwrap();
        assert_eq!(mapped.mapped_bytes, created.allocated_bytes);
    }
    assert_eq!(device.memory_info().unwrap().mapped_bytes, 0);

    let texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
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
    let with_texture = device.memory_info().unwrap();
    assert_eq!(with_texture.allocation_count, 2);
    assert!(with_texture.allocated_bytes > created.allocated_bytes);

    device.destroy_texture(texture).unwrap();
    device.destroy_buffer(buffer).unwrap();
    let final_info = device.memory_info().unwrap();
    assert_eq!(final_info.allocation_count, 0);
    assert_eq!(final_info.allocated_bytes, 0);
    assert_eq!(final_info.mapped_bytes, 0);
}
