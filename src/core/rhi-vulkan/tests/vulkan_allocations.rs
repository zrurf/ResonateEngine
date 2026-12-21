use resonate_rhi::{
    AccessFlags, AllocationDesc, BufferDesc, BufferState, BufferUsage, DeviceDesc, Instance,
    MemoryKind, PipelineStage, RhiError, TextureDesc, TextureDimension, TextureFormat,
    TextureLayout, TextureState, TextureUsage,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_explicit_allocations_bind_buffers_and_textures() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan allocation test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan allocation test: no Vulkan physical devices");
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
    let manager = device.memory_manager();

    let initial = manager.statistics().unwrap();
    let upload_allocation = manager
        .create_allocation(AllocationDesc::new(4096, MemoryKind::Upload).with_alignment(256))
        .unwrap();
    let info = manager.allocation_info(upload_allocation).unwrap();
    assert_eq!(info.size, 4096);
    assert_eq!(info.alignment, 256);
    assert_eq!(info.memory, MemoryKind::Upload);
    assert!(!info.dedicated);
    assert_eq!(manager.statistics().unwrap().allocation_count, 1);

    {
        let mut mapping = manager.map_allocation(upload_allocation, 0, 4096).unwrap();
        mapping[0..4].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        mapping.flush().unwrap();
    }
    let buffer = device
        .create_buffer_with_allocation(
            BufferDesc {
                size: 4096,
                usage: BufferUsage::UNIFORM | BufferUsage::COPY_DST,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            },
            upload_allocation,
        )
        .unwrap();
    // Binding to the explicit allocation does not allocate new VMA memory.
    assert_eq!(manager.statistics().unwrap().allocation_count, 1);
    {
        let mapping = device.map_buffer(buffer, 0, 4).unwrap();
        assert_eq!(&mapping[..], &[0xde, 0xad, 0xbe, 0xef]);
    }
    assert!(matches!(
        manager.destroy_allocation(upload_allocation),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_buffer(buffer).unwrap();
    manager.destroy_allocation(upload_allocation).unwrap();

    let device_allocation = manager
        .create_allocation(
            AllocationDesc::new(1024 * 1024, MemoryKind::DeviceLocal)
                .with_alignment(4096)
                .with_dedicated(true),
        )
        .unwrap();
    assert!(
        manager
            .allocation_info(device_allocation)
            .unwrap()
            .dedicated
    );
    let texture = device
        .create_texture_with_allocation(
            TextureDesc {
                dimension: TextureDimension::D2,
                width: 64,
                height: 64,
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
            },
            device_allocation,
        )
        .unwrap();
    assert!(matches!(
        manager.destroy_allocation(device_allocation),
        Err(RhiError::ResourceInUse(_))
    ));
    device.destroy_texture(texture).unwrap();
    manager.destroy_allocation(device_allocation).unwrap();

    let final_stats = manager.statistics().unwrap();
    assert_eq!(final_stats.allocation_count, initial.allocation_count);
    assert_eq!(final_stats.allocation_bytes, initial.allocation_bytes);
}
