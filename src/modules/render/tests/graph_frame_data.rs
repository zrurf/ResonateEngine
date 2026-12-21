use resonate_render::graph::{
    DependencyReason, FrameDataDesc, GraphError, PassDesc, PassId, PassKind, RenderGraph,
    ResourceDesc, ResourceKind, ResourceLifetime,
};

fn camera_desc() -> FrameDataDesc {
    FrameDataDesc::new("frame.camera", "test.CameraData", 64, 16).with_layout_version(3)
}

#[test]
fn frame_data_plan_orders_producers_consumers_and_lays_out_aligned_slots() {
    let mut graph = RenderGraph::new();
    let camera = graph.create_frame_data(camera_desc()).unwrap();
    let exposure = graph
        .create_frame_data(FrameDataDesc::new("frame.exposure", "test.Exposure", 4, 4))
        .unwrap();
    let optional = graph
        .create_frame_data(FrameDataDesc::new("frame.optional", "test.DebugFlags", 8, 8).optional())
        .unwrap();
    let defaulted = graph
        .create_frame_data(
            FrameDataDesc::new("post.color", "test.ColorParams", 16, 32)
                .with_default(vec![7u8; 16]),
        )
        .unwrap();
    let unused = graph
        .create_frame_data(FrameDataDesc::new("unused.key", "test.Unused", 4, 4))
        .unwrap();

    let post = graph
        .add_pass(
            PassDesc::new("post", PassKind::Graphics)
                .consume_frame_data(camera)
                .consume_frame_data(exposure)
                .consume_frame_data(optional)
                .consume_frame_data(defaulted)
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
    let extractor = graph
        .add_pass(PassDesc::new("extract", PassKind::Compute).produce_frame_data(camera))
        .unwrap();
    let unused_pass = graph
        .add_pass(PassDesc::new("unused", PassKind::Compute).produce_frame_data(unused))
        .unwrap();
    assert_ne!(unused_pass, post);

    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[extractor, lighting, post]);
    assert!(
        plan.dependencies()
            .contains(&resonate_render::graph::DependencyEdge {
                from: extractor,
                to: lighting,
                reason: DependencyReason::FrameData { key: camera },
            })
    );
    assert!(
        plan.dependencies()
            .contains(&resonate_render::graph::DependencyEdge {
                from: extractor,
                to: post,
                reason: DependencyReason::FrameData { key: camera },
            })
    );
    assert!(
        plan.dependencies()
            .contains(&resonate_render::graph::DependencyEdge {
                from: lighting,
                to: post,
                reason: DependencyReason::FrameData { key: exposure },
            })
    );

    let frame_data = plan.frame_data();
    assert_eq!(frame_data.prepare_passes(), &[extractor, lighting]);
    assert_eq!(frame_data.buffer_size(), 128);
    assert_eq!(frame_data.slots().len(), 4);
    assert!(frame_data.slot(unused).is_none());
    assert_eq!(frame_data.slots()[0].key, camera);
    assert_eq!(frame_data.slots()[0].offset, 0);
    assert_eq!(frame_data.slots()[0].size, 64);
    assert_eq!(frame_data.slots()[0].layout_version, 3);
    assert_eq!(frame_data.slots()[0].producer, Some(extractor));
    assert_eq!(frame_data.slots()[0].consumers, vec![lighting, post]);
    assert!(!frame_data.slots()[0].uses_default);
    assert_eq!(frame_data.slots()[1].key, exposure);
    assert_eq!(frame_data.slots()[1].offset, 64);
    assert_eq!(frame_data.slots()[1].producer, Some(lighting));
    assert_eq!(frame_data.slots()[1].consumers, vec![post]);
    assert_eq!(frame_data.slots()[2].key, optional);
    assert_eq!(frame_data.slots()[2].offset, 72);
    assert_eq!(frame_data.slots()[2].producer, None);
    assert!(frame_data.slots()[2].uses_default);
    assert_eq!(frame_data.slots()[2].default_value, None);
    assert_eq!(frame_data.slots()[3].key, defaulted);
    assert_eq!(frame_data.slots()[3].offset, 96);
    assert_eq!(frame_data.slots()[3].producer, None);
    assert!(frame_data.slots()[3].uses_default);
    assert_eq!(frame_data.slots()[3].default_value, Some(vec![7u8; 16]));

    let dump = graph.dump_plan(&plan);
    assert!(dump.contains("frame_data: 4\n"));
    assert!(dump.contains("frame_data_buffer_bytes: 128\n"));
    assert!(dump.contains("frame_data_prepare: [extract#2, lighting#1]\n"));
    assert!(
        dump.contains(
            "key frame.camera#0 type=test.CameraData version=3 offset=0 size=64 align=16"
        )
    );
    assert!(dump.contains("producer=extract#2 consumers=[lighting#1, post#0]"));
}

#[test]
fn frame_data_validation_rejects_bad_keys_duplicates_and_missing_producers() {
    let mut graph = RenderGraph::new();
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("", "T", 4, 4)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", " ", 4, 4)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", "T", 4, 4).with_layout_version(0)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", "T", 0, 4)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", "T", 4, 3)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", "T", 4, 4).with_default(vec![1, 2])),
        Err(GraphError::InvalidFrameData(_))
    ));
    let key = graph
        .create_frame_data(FrameDataDesc::new("key.a", "T", 4, 4))
        .unwrap();
    assert!(matches!(
        graph.create_frame_data(FrameDataDesc::new("key.a", "Other", 8, 8)),
        Err(GraphError::InvalidFrameData(_))
    ));
    assert_eq!(graph.frame_data_id("key.a"), Some(key));
    assert_eq!(graph.frame_data_desc(key).unwrap().size, 4);

    assert!(matches!(
        graph.add_pass(
            PassDesc::new("unknown", PassKind::Compute)
                .produce_frame_data(resonate_render::graph::FrameDataId(99))
        ),
        Err(GraphError::UnknownFrameData(_))
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("produce-twice", PassKind::Compute)
                .produce_frame_data(key)
                .produce_frame_data(key)
        ),
        Err(GraphError::InvalidPass(_))
    ));
    assert!(matches!(
        graph.add_pass(
            PassDesc::new("produce-consume", PassKind::Compute)
                .produce_frame_data(key)
                .consume_frame_data(key)
        ),
        Err(GraphError::InvalidPass(_))
    ));

    let mut duplicate = RenderGraph::new();
    let dup_key = duplicate
        .create_frame_data(FrameDataDesc::new("dup", "T", 4, 4))
        .unwrap();
    let first = duplicate
        .add_pass(
            PassDesc::new("first", PassKind::Compute)
                .produce_frame_data(dup_key)
                .side_effect(),
        )
        .unwrap();
    let second = duplicate
        .add_pass(
            PassDesc::new("second", PassKind::Compute)
                .produce_frame_data(dup_key)
                .side_effect(),
        )
        .unwrap();
    assert_eq!(
        duplicate.compile(),
        Err(GraphError::DuplicateFrameDataProducer {
            key: dup_key,
            first,
            second,
        })
    );

    let mut missing = RenderGraph::new();
    let required = missing
        .create_frame_data(FrameDataDesc::new("required", "T", 4, 4))
        .unwrap();
    let consumer = missing
        .add_pass(
            PassDesc::new("consumer", PassKind::Compute)
                .consume_frame_data(required)
                .side_effect(),
        )
        .unwrap();
    assert_eq!(
        missing.compile(),
        Err(GraphError::MissingFrameDataProducer {
            pass: consumer,
            key: required,
        })
    );
    let mut fallback_graph = RenderGraph::new();
    let optional_key = fallback_graph
        .create_frame_data(FrameDataDesc::new("optional", "T", 4, 4).optional())
        .unwrap();
    let defaulted_key = fallback_graph
        .create_frame_data(
            FrameDataDesc::new("defaulted", "T", 4, 4).with_default(vec![1, 2, 3, 4]),
        )
        .unwrap();
    let fallback_pass = fallback_graph
        .add_pass(
            PassDesc::new("fallback", PassKind::Compute)
                .consume_frame_data(optional_key)
                .consume_frame_data(defaulted_key)
                .side_effect(),
        )
        .unwrap();
    let plan = fallback_graph.compile().unwrap();
    assert_eq!(plan.passes(), &[fallback_pass]);
    assert_eq!(plan.frame_data().buffer_size(), 8);
    assert_eq!(plan.frame_data().slot(optional_key).unwrap().offset, 0);
    assert_eq!(plan.frame_data().slot(defaulted_key).unwrap().offset, 4);
    assert_eq!(
        plan.frame_data().slot(defaulted_key).unwrap().default_value,
        Some(vec![1, 2, 3, 4])
    );
    assert_eq!(plan.frame_data().prepare_passes(), &[] as &[PassId]);

    // An unkept consumer does not report a missing producer.
    let mut culled = RenderGraph::new();
    let output = culled
        .create_resource(ResourceDesc::new(
            "out",
            ResourceKind::Texture2D,
            ResourceLifetime::External,
        ))
        .unwrap();
    let root = culled
        .add_pass(
            PassDesc::new("root", PassKind::Graphics)
                .write(output)
                .side_effect(),
        )
        .unwrap();
    let unproduced = culled
        .create_frame_data(FrameDataDesc::new("unproduced", "T", 4, 4))
        .unwrap();
    culled
        .add_pass(PassDesc::new("dead", PassKind::Compute).consume_frame_data(unproduced))
        .unwrap();
    let plan = culled.compile().unwrap();
    assert_eq!(plan.passes(), &[root]);
    assert!(plan.frame_data().is_empty());
}
