use resonate_rhi::{
    AccessFlags, BufferDesc, BufferState, BufferUsage, Device, DeviceDesc, Instance, InstanceDesc,
    MemoryKind, PipelineStage, RhiError,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance.create_device(0, DeviceDesc::default()).unwrap()
}

fn buffer_desc(size: u64, memory: MemoryKind) -> BufferDesc {
    BufferDesc {
        size,
        usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
        memory,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

#[test]
fn host_visible_buffer_mapping_round_trips_and_validates_ranges() {
    let device = device();
    let upload = device
        .create_buffer(buffer_desc(128, MemoryKind::Upload))
        .unwrap();
    let readback = device
        .create_buffer(buffer_desc(128, MemoryKind::Readback))
        .unwrap();
    let device_local = device
        .create_buffer(buffer_desc(128, MemoryKind::DeviceLocal))
        .unwrap();

    assert!(matches!(
        device.map_buffer(device_local, 0, 4),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.map_buffer(upload, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.map_buffer(upload, 120, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.map_buffer(upload, u64::MAX, 2),
        Err(RhiError::InvalidArgument(_))
    ));

    {
        let mut mapping = device.map_buffer(upload, 16, 64).unwrap();
        assert_eq!(mapping.handle(), upload);
        assert_eq!(mapping.offset(), 16);
        assert_eq!(mapping.len(), 64);
        assert!(!mapping.is_empty());
        assert!(mapping.iter().all(|&byte| byte == 0));
        for (index, byte) in mapping.iter_mut().enumerate() {
            *byte = (index as u8).wrapping_mul(3).wrapping_add(1);
        }
        assert!(matches!(
            device.map_buffer(upload, 0, 8),
            Err(RhiError::ResourceInUse(_))
        ));
        assert!(matches!(
            device.destroy_buffer(upload),
            Err(RhiError::ResourceInUse(_))
        ));
        assert!(mapping.flush_range(4, 16).is_ok());
        assert!(mapping.flush().is_ok());
        assert!(mapping.invalidate_range(0, 64).is_ok());
        assert!(matches!(
            mapping.flush_range(60, 8),
            Err(RhiError::InvalidArgument(_))
        ));
        assert!(matches!(
            mapping.invalidate_range(0, 0),
            Err(RhiError::InvalidArgument(_))
        ));
    }

    let mapping = device.map_buffer(upload, 16, 64).unwrap();
    for (index, byte) in mapping.iter().enumerate() {
        assert_eq!(*byte, (index as u8).wrapping_mul(3).wrapping_add(1));
    }
    drop(mapping);

    {
        let mut mapping = device.map_buffer(readback, 0, 32).unwrap();
        mapping.copy_from_slice(&[0x5Au8; 32]);
        mapping.flush().unwrap();
    }
    let mapping = device.map_buffer(readback, 0, 32).unwrap();
    assert_eq!(&mapping[..], &[0x5Au8; 32]);
    drop(mapping);

    device.destroy_buffer(upload).unwrap();
    device.destroy_buffer(readback).unwrap();
    device.destroy_buffer(device_local).unwrap();
}
