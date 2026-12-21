use resonate_rhi::{
    AccessFlags, Barrier, BufferBarrier, BufferDesc, BufferState, BufferUsage, CommandPoolDesc,
    DeviceDesc, Instance, MemoryKind, PipelineStage, QueueKind, RhiError,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

fn buffer_desc(size: u64, usage: BufferUsage, memory: MemoryKind) -> BufferDesc {
    BufferDesc {
        size,
        usage,
        memory,
        initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
    }
}

fn transfer_barrier(
    buffer: resonate_rhi::BufferHandle,
    access_before: AccessFlags,
    access_after: AccessFlags,
) -> Barrier {
    Barrier::Buffer(BufferBarrier {
        buffer,
        offset: 0,
        size: None,
        sync_before: PipelineStage::TRANSFER,
        sync_after: PipelineStage::TRANSFER,
        access_before,
        access_after,
    })
}

#[test]
fn vulkan_mapped_upload_device_copy_and_readback_round_trip() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan mapping test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan mapping test: no Vulkan physical devices");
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

    let upload = device
        .create_buffer(buffer_desc(256, BufferUsage::COPY_SRC, MemoryKind::Upload))
        .unwrap();
    let device_local = device
        .create_buffer(buffer_desc(
            256,
            BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            MemoryKind::DeviceLocal,
        ))
        .unwrap();
    let readback = device
        .create_buffer(buffer_desc(
            256,
            BufferUsage::COPY_DST,
            MemoryKind::Readback,
        ))
        .unwrap();

    assert!(matches!(
        device.map_buffer(device_local, 0, 16),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.map_buffer(upload, 240, 32),
        Err(RhiError::InvalidArgument(_))
    ));

    let expected: Vec<u8> = (0..128u8).map(|value| value.wrapping_mul(7)).collect();
    {
        let mut mapping = device.map_buffer(upload, 32, 128).unwrap();
        assert_eq!(vulkan.buffer_is_mapped(upload), Some(true));
        assert_eq!(mapping.offset(), 32);
        assert_eq!(mapping.len(), 128);
        mapping.copy_from_slice(&expected);
        mapping.flush_range(0, 128).unwrap();
        assert!(matches!(
            device.map_buffer(upload, 0, 8),
            Err(RhiError::ResourceInUse(_))
        ));
        assert!(matches!(
            device.destroy_buffer(upload),
            Err(RhiError::ResourceInUse(_))
        ));
        assert!(matches!(
            mapping.flush_range(120, 16),
            Err(RhiError::InvalidArgument(_))
        ));
    }
    assert_eq!(vulkan.buffer_is_mapped(upload), Some(false));

    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    {
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer.copy_buffer(upload, device_local, 32, 128).unwrap();
        transfer
            .barrier(&[transfer_barrier(
                device_local,
                AccessFlags::TRANSFER_WRITE,
                AccessFlags::TRANSFER_READ,
            )])
            .unwrap();
        transfer
            .copy_buffer(device_local, readback, 32, 128)
            .unwrap();
        transfer
            .barrier(&[transfer_barrier(
                readback,
                AccessFlags::TRANSFER_WRITE,
                AccessFlags::TRANSFER_WRITE,
            )])
            .unwrap();
        transfer.fill_buffer(readback, 0, 32, 0x1122_3344).unwrap();
        transfer
            .fill_buffer(readback, 224, 32, 0xAABB_CCDD)
            .unwrap();
        transfer
            .barrier(&[transfer_barrier(
                readback,
                AccessFlags::TRANSFER_WRITE,
                AccessFlags::TRANSFER_READ,
            )])
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();

    {
        let mapping = device.map_buffer(readback, 0, 256).unwrap();
        assert_eq!(vulkan.buffer_is_mapped(readback), Some(true));
        mapping.invalidate().unwrap();
        assert_eq!(&mapping[32..160], expected.as_slice());
        for offset in (0..32).step_by(4) {
            let word = u32::from_le_bytes(mapping[offset..offset + 4].try_into().unwrap());
            assert_eq!(word, 0x1122_3344);
        }
        for offset in (224..256).step_by(4) {
            let word = u32::from_le_bytes(mapping[offset..offset + 4].try_into().unwrap());
            assert_eq!(word, 0xAABB_CCDD);
        }
        assert!(matches!(
            device.destroy_buffer(readback),
            Err(RhiError::ResourceInUse(_))
        ));
    }
    assert_eq!(vulkan.buffer_is_mapped(readback), Some(false));

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(readback).unwrap();
    device.destroy_buffer(device_local).unwrap();
    device.destroy_buffer(upload).unwrap();
    device.destroy_queue(queue).unwrap();
}
