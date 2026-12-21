use resonate_rhi::{
    AccessFlags, AllocationDesc, BufferDesc, BufferState, BufferUsage, DeviceDesc, Instance,
    MemoryKind, PipelineStage, RhiError,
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
fn memory_manager_tracks_null_allocations_mapping_and_binding() {
    let device = make_device();
    assert!(matches!(
        device.create_allocation(AllocationDesc::new(0, MemoryKind::Upload)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_allocation(AllocationDesc::new(4096, MemoryKind::Upload).with_alignment(300)),
        Err(RhiError::InvalidArgument(_))
    ));
    let invalid_alignment = device
        .create_allocation(AllocationDesc::new(4096, MemoryKind::DeviceLocal).with_alignment(0))
        .unwrap();
    assert_eq!(
        device.allocation_info(invalid_alignment).unwrap().alignment,
        1
    );
    device.destroy_allocation(invalid_alignment).unwrap();

    let allocation = device
        .memory_manager()
        .create_allocation(AllocationDesc::new(4096, MemoryKind::Upload).with_alignment(256))
        .unwrap();
    let info = device.allocation_info(allocation).unwrap();
    assert_eq!(info.size, 4096);
    assert_eq!(info.alignment, 256);
    assert_eq!(info.memory, MemoryKind::Upload);
    assert!(!info.dedicated);
    assert!(!info.mapped);

    {
        let mut mapping = device.map_allocation(allocation, 0, 4096).unwrap();
        assert_eq!(mapping.len(), 4096);
        mapping[0..4].copy_from_slice(&[1, 2, 3, 4]);
        mapping.flush().unwrap();
        assert!(device.allocation_info(allocation).unwrap().mapped);
        assert!(matches!(
            device.destroy_allocation(allocation),
            Err(RhiError::ResourceInUse(_))
        ));
        assert!(matches!(
            device.map_allocation(allocation, 0, 16),
            Err(RhiError::ResourceInUse(_))
        ));
    }
    assert!(!device.allocation_info(allocation).unwrap().mapped);
    {
        let mapping = device.map_allocation(allocation, 0, 16).unwrap();
        assert_eq!(&mapping[0..4], &[1, 2, 3, 4]);
        mapping.invalidate().unwrap();
    }
    assert!(matches!(
        device.map_allocation(allocation, 4096, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device
            .create_allocation(AllocationDesc::new(4096, MemoryKind::DeviceLocal))
            .and_then(|handle| device.map_allocation(handle, 0, 16).map(|_| handle)),
        Err(RhiError::InvalidArgument(_))
    ));

    let buffer = device
        .create_buffer_with_allocation(
            BufferDesc {
                size: 4096,
                usage: BufferUsage::UNIFORM | BufferUsage::COPY_DST,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            },
            allocation,
        )
        .unwrap();
    {
        let mapping = device.map_buffer(buffer, 0, 4).unwrap();
        assert_eq!(&mapping[..], &[1, 2, 3, 4]);
    }
    assert!(matches!(
        device.create_buffer_with_allocation(
            BufferDesc {
                size: 4096,
                usage: BufferUsage::UNIFORM,
                memory: MemoryKind::Upload,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            },
            allocation,
        ),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.destroy_allocation(allocation),
        Err(RhiError::ResourceInUse(_))
    ));
    assert!(matches!(
        device.create_buffer_with_allocation(
            BufferDesc {
                size: 4096,
                usage: BufferUsage::UNIFORM,
                memory: MemoryKind::DeviceLocal,
                initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
            },
            allocation,
        ),
        Err(RhiError::InvalidArgument(_))
    ));
    device.destroy_buffer(buffer).unwrap();
    device.destroy_allocation(allocation).unwrap();
    assert!(matches!(
        device.allocation_info(allocation),
        Err(RhiError::InvalidHandle(_))
    ));
}
