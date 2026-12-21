use resonate_rhi::{
    AccessFlags, BufferDesc, BufferState, BufferUsage, Device, DeviceDesc, Instance, InstanceDesc,
    MemoryKind, PipelineStage, TextureDesc, TextureDimension, TextureFormat, TextureLayout,
    TextureState, TextureUsage,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance.create_device(0, DeviceDesc::default()).unwrap()
}

#[test]
fn memory_info_tracks_null_resources_and_mappings() {
    let device = device();
    let initial = device.memory_info().unwrap();
    assert_eq!(initial.allocation_count, 0);
    assert_eq!(initial.allocated_bytes, 0);
    assert_eq!(initial.mapped_bytes, 0);
    assert!(initial.heaps.is_empty());

    let buffer = device
        .create_buffer(BufferDesc {
            size: 128,
            usage: BufferUsage::UNIFORM,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    {
        let mapping = device.map_buffer(buffer, 0, 128).unwrap();
        assert_eq!(mapping.len(), 128);
        let info = device.memory_info().unwrap();
        assert_eq!(info.allocation_count, 1);
        assert_eq!(info.allocated_bytes, 128);
        assert_eq!(info.mapped_bytes, 128);
    }
    let info = device.memory_info().unwrap();
    assert_eq!(info.mapped_bytes, 0);

    let texture = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let info = device.memory_info().unwrap();
    assert_eq!(info.allocation_count, 2);
    assert_eq!(info.allocated_bytes, 128 + 64 * 64 * 4);

    device.destroy_buffer(buffer).unwrap();
    device.destroy_texture(texture).unwrap();
    let info = device.memory_info().unwrap();
    assert_eq!(info.allocation_count, 0);
    assert_eq!(info.allocated_bytes, 0);
    assert_eq!(info.mapped_bytes, 0);
}
