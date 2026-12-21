use resonate_render::graph::{
    FrameDataDesc, FrameDataError, FrameDataId, FrameDataKey, FrameDataStorage, FrameDataValue,
    GraphError, PassDesc, PassKind, RenderGraph,
};

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct CameraData {
    view: [f32; 16],
    viewport: [f32; 4],
}

// SAFETY: `CameraData` is a repr(C) aggregate of floats and arrays of floats,
// has no padding, and every bit pattern is valid.
unsafe impl FrameDataValue for CameraData {}

fn camera_data(seed: f32) -> CameraData {
    CameraData {
        view: std::array::from_fn(|index| seed + index as f32),
        viewport: [0.0, 0.0, 1280.0, 720.0],
    }
}

#[test]
fn typed_frame_data_keys_round_trip_values_and_restore_defaults() {
    let mut graph = RenderGraph::new();
    let camera: FrameDataKey<CameraData> = graph
        .create_frame_data_typed("frame.camera", "test.Camera")
        .unwrap();
    let exposure: FrameDataKey<f32> = graph
        .create_frame_data_typed("frame.exposure", "test.Exposure")
        .unwrap();
    let color_id = graph
        .create_frame_data(
            FrameDataDesc::for_value::<[u32; 2]>("post.color", "test.Color")
                .with_default_value(&[3u32, 9u32])
                .optional(),
        )
        .unwrap();
    let color: FrameDataKey<[u32; 2]> = graph
        .frame_data_key("post.color")
        .expect("matching layout resolves a typed key");
    assert_eq!(color.id(), color_id);
    let flags_id = graph
        .create_frame_data(
            FrameDataDesc::for_value::<[u16; 4]>("debug.flags", "test.Flags").optional(),
        )
        .unwrap();
    let flags: FrameDataKey<[u16; 4]> = graph.frame_data_key("debug.flags").unwrap();
    assert_eq!(flags.id(), flags_id);

    let camera_desc = graph.frame_data_desc(camera.id()).unwrap();
    assert_eq!((camera_desc.size, camera_desc.align), (80, 4));
    let exposure_desc = graph.frame_data_desc(exposure.id()).unwrap();
    assert_eq!((exposure_desc.size, exposure_desc.align), (4, 4));
    assert!(graph.frame_data_key::<[f32; 4]>("frame.camera").is_none());
    assert_eq!(graph.frame_data_key::<u32>("missing"), None);

    let extract = graph
        .add_pass(PassDesc::new("extract", PassKind::Compute).produce_frame_data(camera))
        .unwrap();
    let lighting = graph
        .add_pass(
            PassDesc::new("lighting", PassKind::Compute)
                .produce_frame_data(exposure)
                .consume_frame_data(camera),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .consume_frame_data(exposure)
                .consume_frame_data(color)
                .consume_frame_data(flags)
                .side_effect(),
        )
        .unwrap();

    let plan = graph.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    assert_eq!(storage.read_value(flags).unwrap(), [0u16; 4]);
    assert_eq!(storage.read_value(color).unwrap(), [3, 9]);
    assert_eq!(storage.read_value(camera).unwrap().viewport, [0.0; 4]);

    storage.begin_pass(extract).unwrap();
    let camera_value = camera_data(2.0);
    storage.write_value(camera, &camera_value).unwrap();
    assert_eq!(
        storage.write_value(FrameDataKey::<[f32; 4]>::from_id(camera.id()), &[1.0; 4]),
        Err(FrameDataError::TypeLayoutMismatch {
            key: camera.id(),
            slot_size: 80,
            slot_align: 4,
            value_size: 16,
            value_align: 4,
        })
    );
    assert_eq!(
        storage.read_value(FrameDataKey::<u64>::from_id(exposure.id())),
        Err(FrameDataError::TypeLayoutMismatch {
            key: exposure.id(),
            slot_size: 4,
            slot_align: 4,
            value_size: 8,
            value_align: 8,
        })
    );
    assert_eq!(
        storage.read_value(FrameDataKey::<u32>::from_id(FrameDataId(99))),
        Err(FrameDataError::UnknownKey(FrameDataId(99)))
    );
    storage.end_pass().unwrap();
    assert_eq!(storage.read_value(camera).unwrap(), camera_value);

    storage.begin_pass(lighting).unwrap();
    storage.write_value(exposure, &1.75f32).unwrap();
    storage.end_pass().unwrap();
    storage.freeze().unwrap();
    assert_eq!(storage.read_value(exposure).unwrap(), 1.75);
    assert_eq!(
        storage.write_value(exposure, &2.0f32),
        Err(FrameDataError::Frozen)
    );

    storage.reset();
    assert_eq!(storage.read_value(camera).unwrap().view, [0.0; 16]);
    assert_eq!(storage.read_value(exposure).unwrap(), 0.0);
    assert_eq!(storage.read_value(color).unwrap(), [3, 9]);

    assert!(matches!(
        graph.create_frame_data_typed::<[u8; 0]>("empty.value", "test.Empty"),
        Err(GraphError::InvalidFrameData(_))
    ));
}
