use resonate_render::graph::{
    FrameDataDesc, FrameDataError, FrameDataStorage, PassDesc, PassKind, RenderGraph,
};

fn sample_graph() -> (
    RenderGraph,
    resonate_render::graph::FrameDataId,
    resonate_render::graph::FrameDataId,
    resonate_render::graph::FrameDataId,
    resonate_render::graph::FrameDataId,
    resonate_render::graph::PassId,
    resonate_render::graph::PassId,
    resonate_render::graph::PassId,
) {
    let mut graph = RenderGraph::new();
    let camera = graph
        .create_frame_data(FrameDataDesc::new("frame.camera", "test.Camera", 64, 16))
        .unwrap();
    let exposure = graph
        .create_frame_data(FrameDataDesc::new("frame.exposure", "test.Exposure", 4, 4))
        .unwrap();
    let fallback = graph
        .create_frame_data(
            FrameDataDesc::new("post.color", "test.Color", 16, 32).with_default(vec![9u8; 16]),
        )
        .unwrap();
    let optional = graph
        .create_frame_data(FrameDataDesc::new("debug.flags", "test.Flags", 8, 8).optional())
        .unwrap();
    let post = graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .consume_frame_data(camera)
                .consume_frame_data(exposure)
                .consume_frame_data(fallback)
                .consume_frame_data(optional)
                .side_effect(),
        )
        .unwrap();
    let lighting = graph
        .add_pass(
            PassDesc::new("lighting", PassKind::Compute)
                .produce_frame_data(exposure)
                .consume_frame_data(camera)
                .side_effect(),
        )
        .unwrap();
    let extract = graph
        .add_pass(PassDesc::new("extract", PassKind::Compute).produce_frame_data(camera))
        .unwrap();
    (
        graph, camera, exposure, fallback, optional, post, lighting, extract,
    )
}

#[test]
fn frame_data_storage_aligns_slots_enforces_prepare_order_and_freeze() {
    let (graph, camera, exposure, fallback, optional, _post, lighting, extract) = sample_graph();
    let plan = graph.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    assert_eq!(storage.len(), 4);
    assert_eq!(storage.buffer_size(), 128);
    assert_eq!(storage.remaining_prepare_passes(), 2);
    assert!(!storage.is_frozen());

    // Optional and defaulted keys are readable before any prepare pass.
    assert_eq!(storage.read(optional).unwrap(), &[0u8; 8]);
    assert_eq!(storage.read(fallback).unwrap(), &[9u8; 16]);
    assert_eq!(storage.read(camera).unwrap(), &[0u8; 64][..]);
    assert_eq!(storage.read(camera).unwrap().as_ptr() as usize % 16, 0);
    assert_eq!(storage.read(exposure).unwrap().as_ptr() as usize % 4, 0);
    assert_eq!(storage.read(fallback).unwrap().as_ptr() as usize % 32, 0);
    assert_eq!(
        storage.read(resonate_render::graph::FrameDataId(99)),
        Err(FrameDataError::UnknownKey(
            resonate_render::graph::FrameDataId(99)
        ))
    );

    assert_eq!(
        storage.begin_pass(lighting),
        Err(FrameDataError::UnexpectedPass {
            expected: Some(extract),
            actual: lighting,
        })
    );
    storage.begin_pass(extract).unwrap();
    assert_eq!(storage.active_pass(), Some(extract));
    assert_eq!(
        storage.begin_pass(extract),
        Err(FrameDataError::ActivePass(extract))
    );
    let camera_value = vec![3u8; 64];
    storage.write(camera, &camera_value).unwrap();
    assert_eq!(
        storage.write(camera, &[0u8; 8]),
        Err(FrameDataError::SizeMismatch {
            key: camera,
            expected: 64,
            actual: 8,
        })
    );
    assert_eq!(
        storage.write(exposure, &[1, 2, 3, 4]),
        Err(FrameDataError::NotProducer {
            pass: extract,
            key: exposure,
        })
    );
    assert_eq!(
        storage.write(resonate_render::graph::FrameDataId(99), &[]),
        Err(FrameDataError::UnknownKey(
            resonate_render::graph::FrameDataId(99)
        ))
    );
    assert_eq!(
        storage.freeze(),
        Err(FrameDataError::ActivePassOnFreeze(extract))
    );
    storage.end_pass().unwrap();
    assert_eq!(storage.prepared_passes(), 1);
    assert_eq!(storage.end_pass(), Err(FrameDataError::NoActivePass));
    assert_eq!(
        storage.freeze(),
        Err(FrameDataError::PendingPreparePass(lighting))
    );
    assert_eq!(
        storage.begin_pass(extract),
        Err(FrameDataError::UnexpectedPass {
            expected: Some(lighting),
            actual: extract,
        })
    );

    storage.begin_pass(lighting).unwrap();
    storage.write(exposure, &[1, 2, 3, 4]).unwrap();
    assert_eq!(
        storage.write(camera, &camera_value),
        Err(FrameDataError::NotProducer {
            pass: lighting,
            key: camera,
        })
    );
    storage.end_pass().unwrap();
    storage.freeze().unwrap();
    assert!(storage.is_frozen());
    assert!(storage.freeze().is_ok());
    assert_eq!(storage.begin_pass(extract), Err(FrameDataError::Frozen));
    assert_eq!(
        storage.write(exposure, &[1, 2, 3, 4]),
        Err(FrameDataError::Frozen)
    );
    assert_eq!(storage.read(camera).unwrap(), camera_value.as_slice());
    assert_eq!(storage.read(exposure).unwrap(), &[1, 2, 3, 4]);

    storage.reset();
    assert!(!storage.is_frozen());
    assert_eq!(storage.prepared_passes(), 0);
    assert_eq!(storage.read(camera).unwrap(), &[0u8; 64][..]);
    assert_eq!(storage.read(exposure).unwrap(), &[0u8; 4][..]);
    assert_eq!(storage.read(fallback).unwrap(), &[9u8; 16]);
    storage.begin_pass(extract).unwrap();
    storage.end_pass().unwrap();
    assert_eq!(storage.remaining_prepare_passes(), 1);
}

#[test]
fn frame_data_storage_handles_default_only_and_empty_plans() {
    let mut graph = RenderGraph::new();
    let color = graph
        .create_frame_data(
            FrameDataDesc::new("post.color", "test.Color", 16, 16)
                .with_default((0..16).collect::<Vec<u8>>()),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .consume_frame_data(color)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    assert_eq!(
        storage.read(color).unwrap(),
        &(0..16).collect::<Vec<u8>>()[..]
    );
    assert_eq!(storage.remaining_prepare_passes(), 0);
    storage.freeze().unwrap();
    assert_eq!(
        storage.write(color, &[0u8; 16]),
        Err(FrameDataError::Frozen)
    );
    storage.reset();
    assert_eq!(
        storage.write(color, &[0u8; 16]),
        Err(FrameDataError::NoActivePass)
    );

    let mut empty = RenderGraph::new();
    empty
        .add_pass(PassDesc::new("work", PassKind::Compute).side_effect())
        .unwrap();
    let plan = empty.compile().unwrap();
    let mut storage = FrameDataStorage::new(plan.frame_data()).unwrap();
    assert!(storage.is_empty());
    assert_eq!(storage.buffer_size(), 0);
    storage.freeze().unwrap();
    storage.reset();
    assert_eq!(storage.remaining_prepare_passes(), 0);
}
