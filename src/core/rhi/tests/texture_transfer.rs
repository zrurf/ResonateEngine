use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    ClearColorValue, ClearDepthStencilValue, CommandPoolDesc, Device, DeviceDesc, Instance,
    MemoryKind, PipelineStage, QueueKind, RhiError, SubresourceRange, TextureBarrier, TextureClear,
    TextureClearValue, TextureCopy, TextureDesc, TextureDimension, TextureExtent, TextureFormat,
    TextureLayout, TextureOrigin, TextureResolve, TextureState, TextureSubresourceRegion,
    TextureUsage,
};

fn make_device() -> Device {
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

fn texture_desc() -> TextureDesc {
    TextureDesc {
        dimension: TextureDimension::D2,
        width: 64,
        height: 64,
        depth_or_layers: 1,
        mip_levels: 1,
        sample_count: 1,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsage::COPY_SRC | TextureUsage::COPY_DST | TextureUsage::COLOR_ATTACHMENT,
        memory: MemoryKind::DeviceLocal,
        initial_state: TextureState::new(
            PipelineStage::TRANSFER,
            AccessFlags::TRANSFER_WRITE,
            TextureLayout::TransferDstOptimal,
        ),
    }
}

fn texture_barrier(
    texture: resonate_rhi::TextureHandle,
    mip: u32,
    layer: u32,
    before: TextureLayout,
    after: TextureLayout,
) -> Barrier {
    Barrier::Texture(TextureBarrier {
        texture,
        range: SubresourceRange::new(mip, 1, layer, 1),
        sync_before: PipelineStage::TRANSFER,
        sync_after: PipelineStage::TRANSFER,
        access_before: AccessFlags::TRANSFER_READ,
        access_after: AccessFlags::TRANSFER_WRITE,
        layout_before: before,
        layout_after: after,
        flags: BarrierFlags::NONE,
    })
}

fn region(
    texture: resonate_rhi::TextureHandle,
    mip_level: u32,
    array_layer: u32,
    origin: TextureOrigin,
    extent: TextureExtent,
) -> TextureSubresourceRegion {
    TextureSubresourceRegion {
        texture,
        mip_level,
        array_layer,
        origin,
        extent,
    }
}

fn buffer_copy(
    buffer: resonate_rhi::BufferHandle,
    texture: TextureSubresourceRegion,
) -> BufferTextureCopy {
    BufferTextureCopy {
        buffer,
        buffer_offset: 0,
        bytes_per_row: 32,
        rows_per_image: 4,
        texture,
    }
}

#[test]
fn buffer_texture_copies_validate_usage_layout_and_buffer_layout() {
    let device = make_device();
    let buffer = device
        .create_buffer(BufferDesc {
            size: 4096,
            usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let mut desc = texture_desc();
    desc.width = 16;
    desc.height = 16;
    desc.depth_or_layers = 2;
    desc.mip_levels = 2;
    desc.initial_state.layout = TextureLayout::Undefined;
    let texture = device.create_texture(desc).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();

    let encoder = device.begin_transfer_encoder(list).unwrap();
    let mut copy = buffer_copy(
        buffer,
        region(
            texture,
            0,
            1,
            TextureOrigin::new(2, 4, 0),
            TextureExtent::new(8, 4, 1),
        ),
    );
    copy.buffer_offset = 16;
    let result = encoder.copy_buffer_to_texture(copy);
    assert!(
        matches!(result, Err(RhiError::InvalidResourceState(_))),
        "{result:?}"
    );
    assert!(
        device.validation_enabled(),
        "test device must enable validation"
    );
    encoder
        .barrier(&[texture_barrier(
            texture,
            0,
            1,
            TextureLayout::Undefined,
            TextureLayout::TransferDstOptimal,
        )])
        .unwrap();
    encoder.copy_buffer_to_texture(copy).unwrap();

    let mut bad_row = copy;
    bad_row.bytes_per_row = 31;
    assert!(matches!(
        encoder.copy_buffer_to_texture(bad_row),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad_rows = copy;
    bad_rows.rows_per_image = 3;
    assert!(matches!(
        encoder.copy_buffer_to_texture(bad_rows),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut out_of_bounds = copy;
    out_of_bounds.bytes_per_row = 64;
    out_of_bounds.buffer_offset = 4000;
    assert!(matches!(
        encoder.copy_buffer_to_texture(out_of_bounds),
        Err(RhiError::CopyOutOfBounds {
            offset: 4000,
            end: 4224,
            size: 4096
        })
    ));
    let mut bad_mip = copy;
    bad_mip.texture.mip_level = 2;
    assert!(matches!(
        encoder.copy_buffer_to_texture(bad_mip),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad_layer = copy;
    bad_layer.texture.array_layer = 2;
    assert!(matches!(
        encoder.copy_buffer_to_texture(bad_layer),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut bad_region = copy;
    bad_region.texture.origin.x = 9;
    assert!(matches!(
        encoder.copy_buffer_to_texture(bad_region),
        Err(RhiError::InvalidArgument(_))
    ));

    let readback = buffer_copy(
        buffer,
        region(
            texture,
            1,
            0,
            TextureOrigin::ZERO,
            TextureExtent::new(4, 2, 1),
        ),
    );
    assert!(matches!(
        encoder.copy_texture_to_buffer(readback),
        Err(RhiError::InvalidResourceState(_))
    ));
    encoder
        .barrier(&[texture_barrier(
            texture,
            1,
            0,
            TextureLayout::Undefined,
            TextureLayout::TransferSrcOptimal,
        )])
        .unwrap();
    encoder.copy_texture_to_buffer(readback).unwrap();
    encoder.end().unwrap();

    assert_eq!(
        device.command_list_buffer_to_texture_copies(list).unwrap(),
        vec![copy]
    );
    assert_eq!(
        device.command_list_texture_to_buffer_copies(list).unwrap(),
        vec![readback]
    );

    let copy_only_dst = device
        .create_buffer(BufferDesc {
            size: 256,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let mut no_copy_dst = texture_desc();
    no_copy_dst.width = 8;
    no_copy_dst.height = 8;
    no_copy_dst.usage = TextureUsage::COPY_SRC;
    let no_copy_dst = device.create_texture(no_copy_dst).unwrap();
    let encoder = device.begin_transfer_encoder(list).unwrap();
    assert!(matches!(
        encoder.copy_buffer_to_texture(buffer_copy(copy_only_dst, copy.texture)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encoder.copy_buffer_to_texture(buffer_copy(
            buffer,
            region(
                no_copy_dst,
                0,
                0,
                TextureOrigin::ZERO,
                TextureExtent::new(8, 8, 1)
            )
        )),
        Err(RhiError::InvalidArgument(_))
    ));
    encoder.end().unwrap();

    let compute = device.begin_compute_encoder(list).unwrap();
    assert_eq!(
        device.command_copy_buffer_to_texture(list, copy),
        Err(RhiError::InvalidCommandForEncoder {
            encoder: "compute",
            command: "copy_buffer_to_texture"
        })
    );
    compute.end().unwrap();
}

#[test]
fn texture_copy_resolve_and_clear_enforce_contracts_and_layouts() {
    let device = make_device();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();

    let mut src_desc = texture_desc();
    src_desc.depth_or_layers = 2;
    src_desc.mip_levels = 2;
    src_desc.initial_state.layout = TextureLayout::TransferSrcOptimal;
    let src = device.create_texture(src_desc).unwrap();
    let mut dst_desc = texture_desc();
    dst_desc.width = 32;
    dst_desc.height = 32;
    let dst = device.create_texture(dst_desc).unwrap();

    let copy = TextureCopy {
        src: region(
            src,
            1,
            1,
            TextureOrigin::new(4, 4, 0),
            TextureExtent::new(16, 8, 1),
        ),
        dst: region(dst, 0, 0, TextureOrigin::ZERO, TextureExtent::new(16, 8, 1)),
    };
    let encoder = device.begin_transfer_encoder(list).unwrap();
    encoder.copy_texture(copy).unwrap();

    let mut mismatch = copy;
    mismatch.dst.extent = TextureExtent::new(16, 4, 1);
    assert!(matches!(
        encoder.copy_texture(mismatch),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut out_of_bounds = copy;
    out_of_bounds.dst.origin.x = 24;
    assert!(matches!(
        encoder.copy_texture(out_of_bounds),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut self_copy = copy;
    self_copy.dst.texture = src;
    self_copy.dst.mip_level = 0;
    self_copy.dst.array_layer = 0;
    assert!(matches!(
        encoder.copy_texture(self_copy),
        Err(RhiError::InvalidArgument(_))
    ));

    let clear = TextureClear {
        region: region(
            dst,
            0,
            0,
            TextureOrigin::new(2, 2, 0),
            TextureExtent::new(4, 4, 1),
        ),
        value: TextureClearValue::Color(ClearColorValue::Float([0.25, 0.5, 0.75, 1.0])),
    };
    encoder.clear_texture(clear).unwrap();
    let wrong_type = TextureClear {
        value: TextureClearValue::Color(ClearColorValue::Uint([1, 2, 3, 4])),
        ..clear
    };
    assert!(matches!(
        encoder.clear_texture(wrong_type),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut wrong_bounds = clear;
    wrong_bounds.region.origin.x = 30;
    assert!(matches!(
        encoder.clear_texture(wrong_bounds),
        Err(RhiError::InvalidArgument(_))
    ));

    let mut depth_desc = texture_desc();
    depth_desc.width = 8;
    depth_desc.height = 8;
    depth_desc.format = TextureFormat::D32Float;
    depth_desc.usage = TextureUsage::COPY_DST | TextureUsage::DEPTH_STENCIL_ATTACHMENT;
    let depth = device.create_texture(depth_desc).unwrap();
    let depth_clear = TextureClear {
        region: region(
            depth,
            0,
            0,
            TextureOrigin::ZERO,
            TextureExtent::new(8, 8, 1),
        ),
        value: TextureClearValue::DepthStencil(ClearDepthStencilValue {
            depth: 1.0,
            stencil: 0,
        }),
    };
    encoder.clear_texture(depth_clear).unwrap();
    assert!(matches!(
        encoder.clear_texture(TextureClear {
            value: TextureClearValue::Color(ClearColorValue::Float([0.0; 4])),
            ..depth_clear
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        encoder.clear_texture(TextureClear {
            region: region(dst, 0, 0, TextureOrigin::ZERO, TextureExtent::new(8, 8, 1),),
            value: TextureClearValue::DepthStencil(ClearDepthStencilValue {
                depth: 1.0,
                stencil: 0,
            }),
        }),
        Err(RhiError::InvalidArgument(_))
    ));

    let mut msaa_desc = texture_desc();
    msaa_desc.width = 32;
    msaa_desc.height = 32;
    msaa_desc.sample_count = 4;
    msaa_desc.usage = TextureUsage::COLOR_ATTACHMENT;
    msaa_desc.initial_state.layout = TextureLayout::TransferSrcOptimal;
    let msaa = device.create_texture(msaa_desc).unwrap();
    let resolve = TextureResolve {
        src: region(
            msaa,
            0,
            0,
            TextureOrigin::ZERO,
            TextureExtent::new(32, 32, 1),
        ),
        dst: region(
            dst,
            0,
            0,
            TextureOrigin::ZERO,
            TextureExtent::new(32, 32, 1),
        ),
    };
    encoder.resolve_texture(resolve).unwrap();
    let mut partial = resolve;
    partial.src.extent = TextureExtent::new(16, 32, 1);
    partial.dst.extent = TextureExtent::new(16, 32, 1);
    assert!(matches!(
        encoder.resolve_texture(partial),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut single_sample = resolve;
    single_sample.src = region(
        src,
        0,
        0,
        TextureOrigin::ZERO,
        TextureExtent::new(64, 64, 1),
    );
    single_sample.dst.extent = TextureExtent::new(64, 64, 1);
    assert!(matches!(
        encoder.resolve_texture(single_sample),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut mismatched_format_desc = texture_desc();
    mismatched_format_desc.width = 32;
    mismatched_format_desc.height = 32;
    mismatched_format_desc.format = TextureFormat::Rgba16Float;
    let mismatched_format = device.create_texture(mismatched_format_desc).unwrap();
    let mismatched = TextureResolve {
        dst: region(
            mismatched_format,
            0,
            0,
            TextureOrigin::ZERO,
            TextureExtent::new(32, 32, 1),
        ),
        ..resolve
    };
    assert!(matches!(
        encoder.resolve_texture(mismatched),
        Err(RhiError::InvalidArgument(_))
    ));
    encoder.end().unwrap();

    assert_eq!(
        device.command_list_texture_copies(list).unwrap(),
        vec![copy]
    );
    assert_eq!(
        device.command_list_texture_resolves(list).unwrap(),
        vec![resolve]
    );
    assert_eq!(
        device.command_list_texture_clears(list).unwrap(),
        vec![clear, depth_clear]
    );

    let mut undefined_desc = texture_desc();
    undefined_desc.width = 4;
    undefined_desc.height = 4;
    undefined_desc.initial_state.layout = TextureLayout::Undefined;
    let undefined = device.create_texture(undefined_desc).unwrap();
    let encoder = device.begin_transfer_encoder(list).unwrap();
    assert!(matches!(
        encoder.clear_texture(TextureClear {
            region: region(
                undefined,
                0,
                0,
                TextureOrigin::ZERO,
                TextureExtent::new(4, 4, 1)
            ),
            value: TextureClearValue::Color(ClearColorValue::Float([0.0; 4])),
        }),
        Err(RhiError::InvalidResourceState(_))
    ));
    encoder.end().unwrap();
}

#[test]
fn transfer_regions_validate_3d_depth_and_array_layers() {
    let device = make_device();
    let buffer = device
        .create_buffer(BufferDesc {
            size: 4096,
            usage: BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let mut volume_desc = texture_desc();
    volume_desc.dimension = TextureDimension::D3;
    volume_desc.width = 8;
    volume_desc.height = 8;
    volume_desc.depth_or_layers = 4;
    volume_desc.mip_levels = 2;
    let volume = device.create_texture(volume_desc).unwrap();
    let mut array_desc = texture_desc();
    array_desc.width = 8;
    array_desc.height = 8;
    array_desc.depth_or_layers = 3;
    let array = device.create_texture(array_desc).unwrap();
    let mut line_desc = texture_desc();
    line_desc.dimension = TextureDimension::D1;
    line_desc.width = 16;
    line_desc.height = 1;
    line_desc.mip_levels = 2;
    let line = device.create_texture(line_desc).unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    let encoder = device.begin_transfer_encoder(list).unwrap();

    let volume_copy = BufferTextureCopy {
        buffer,
        buffer_offset: 0,
        bytes_per_row: 32,
        rows_per_image: 8,
        texture: region(
            volume,
            1,
            0,
            TextureOrigin::new(0, 0, 0),
            TextureExtent::new(4, 4, 2),
        ),
    };
    encoder.copy_buffer_to_texture(volume_copy).unwrap();
    let mut out_of_depth = volume_copy;
    out_of_depth.texture.origin.z = 1;
    assert!(matches!(
        encoder.copy_buffer_to_texture(out_of_depth),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut volume_layer = volume_copy;
    volume_layer.texture.array_layer = 1;
    assert!(matches!(
        encoder.copy_buffer_to_texture(volume_layer),
        Err(RhiError::InvalidArgument(_))
    ));

    let array_copy = BufferTextureCopy {
        buffer,
        buffer_offset: 0,
        bytes_per_row: 32,
        rows_per_image: 8,
        texture: region(
            array,
            0,
            2,
            TextureOrigin::ZERO,
            TextureExtent::new(8, 8, 1),
        ),
    };
    encoder.copy_buffer_to_texture(array_copy).unwrap();
    let mut out_of_layers = array_copy;
    out_of_layers.texture.array_layer = 3;
    assert!(matches!(
        encoder.copy_buffer_to_texture(out_of_layers),
        Err(RhiError::InvalidArgument(_))
    ));
    let mut wrong_depth = array_copy;
    wrong_depth.texture.extent.depth = 2;
    assert!(matches!(
        encoder.copy_buffer_to_texture(wrong_depth),
        Err(RhiError::InvalidArgument(_))
    ));

    let line_copy = BufferTextureCopy {
        buffer,
        buffer_offset: 0,
        bytes_per_row: 32,
        rows_per_image: 1,
        texture: region(line, 1, 0, TextureOrigin::ZERO, TextureExtent::new(8, 1, 1)),
    };
    encoder.copy_buffer_to_texture(line_copy).unwrap();
    let mut wrong_height = line_copy;
    wrong_height.texture.extent.height = 2;
    assert!(matches!(
        encoder.copy_buffer_to_texture(wrong_height),
        Err(RhiError::InvalidArgument(_))
    ));
    let end = encoder.end();
    assert!(end.is_ok());
}
