use resonate_rhi::{
    CommandPoolDesc, Device, DeviceDesc, Instance, InstanceDesc, PipelineStage,
    PipelineStatisticFlags, QueryPoolDesc, QueryType, QueueKind, RecordedCommand, RhiError,
};

fn device() -> Device {
    let instance = Instance::new(InstanceDesc::default()).unwrap();
    instance.create_device(0, DeviceDesc::default()).unwrap()
}

#[test]
fn query_pools_timestamps_queries_and_debug_labels() {
    let device = device();
    assert!(matches!(
        device.create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 0,
            ..Default::default()
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 1_000_001,
            ..Default::default()
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_query_pool(QueryPoolDesc::new(QueryType::PipelineStatistics, 1)),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 1,
            pipeline_statistics: PipelineStatisticFlags::ALL,
        }),
        Err(RhiError::InvalidArgument(_))
    ));

    let timestamps = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 3,
            ..Default::default()
        })
        .unwrap();
    let occlusion = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Occlusion,
            count: 1,
            ..Default::default()
        })
        .unwrap();
    let statistics = device
        .create_query_pool(
            QueryPoolDesc::new(QueryType::PipelineStatistics, 2).with_pipeline_statistics(
                PipelineStatisticFlags::VERTEX_SHADER_INVOCATIONS
                    | PipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
            ),
        )
        .unwrap();
    assert_eq!(
        device.query_pool_desc(timestamps).unwrap(),
        QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 3,
            ..Default::default()
        }
    );
    assert_eq!(
        device
            .query_pool_desc(statistics)
            .unwrap()
            .pipeline_statistics,
        PipelineStatisticFlags::VERTEX_SHADER_INVOCATIONS
            | PipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS
    );
    assert_eq!(
        device.query_pool_results(timestamps, 0, 3).unwrap(),
        vec![None, None, None]
    );
    assert!(matches!(
        device.query_pool_results(statistics, 0, 2),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.query_pool_statistics_results(timestamps, 0, 1),
        Err(RhiError::InvalidArgument(_))
    ));
    assert_eq!(
        device
            .query_pool_statistics_results(statistics, 0, 2)
            .unwrap(),
        vec![None, None]
    );
    assert!(matches!(
        device.query_pool_results(timestamps, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.query_pool_results(timestamps, 2, 2),
        Err(RhiError::InvalidArgument(_))
    ));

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

    let transfer = device.begin_transfer_encoder(list).unwrap();
    transfer
        .write_timestamp(timestamps, 0, PipelineStage::TRANSFER)
        .unwrap();
    assert!(matches!(
        transfer.write_timestamp(timestamps, 3, PipelineStage::TRANSFER),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        transfer.write_timestamp(occlusion, 0, PipelineStage::TRANSFER),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        transfer.write_timestamp(timestamps, 1, PipelineStage::NONE),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        transfer.begin_debug_label(""),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        transfer.end_debug_label(),
        Err(RhiError::InvalidArgument(_))
    ));
    transfer.insert_debug_label("transfer-copy").unwrap();
    transfer.begin_debug_label("outer").unwrap();
    transfer.begin_debug_label("inner").unwrap();
    transfer.end_debug_label().unwrap();
    transfer.end_debug_label().unwrap();
    assert!(matches!(
        transfer.end_debug_label(),
        Err(RhiError::InvalidArgument(_))
    ));
    transfer.end().unwrap();

    let compute = device.begin_compute_encoder(list).unwrap();
    compute
        .write_timestamp(timestamps, 1, PipelineStage::COMPUTE_SHADER)
        .unwrap();
    assert!(matches!(
        compute.write_timestamp(occlusion, 0, PipelineStage::COMPUTE_SHADER),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.begin_query(occlusion, 0).unwrap();
    assert!(matches!(
        compute.begin_query(occlusion, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        compute.begin_query(timestamps, 1),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        compute.begin_query(statistics, 2),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.begin_query(statistics, 1).unwrap();
    compute.end_query(occlusion, 0).unwrap();
    compute.end_query(statistics, 1).unwrap();
    assert!(matches!(
        compute.end_query(occlusion, 0),
        Err(RhiError::InvalidArgument(_))
    ));
    compute.insert_debug_label("compute-dispatch").unwrap();
    compute.end().unwrap();
    device.end_command_list(list).unwrap();

    assert_eq!(
        device.query_pool_results(timestamps, 0, 3).unwrap(),
        vec![None, None, None]
    );
    assert_eq!(
        device.query_pool_results(occlusion, 0, 1).unwrap(),
        vec![None]
    );
    assert!(matches!(
        device.destroy_query_pool(timestamps),
        Err(RhiError::ResourceInUse(_))
    ));

    device.submit(queue, &[list], None).unwrap();
    assert_eq!(
        device.query_pool_results(timestamps, 0, 3).unwrap(),
        vec![Some(1), Some(2), None]
    );
    assert_eq!(
        device.query_pool_results(occlusion, 0, 1).unwrap(),
        vec![Some(0)]
    );
    assert_eq!(
        device
            .query_pool_statistics_results(statistics, 0, 2)
            .unwrap(),
        vec![None, Some(vec![0, 0])]
    );

    let commands = device.command_list_commands(list).unwrap();
    assert!(commands.contains(&RecordedCommand::WriteTimestamp {
        pool: timestamps,
        query: 0,
        stage: PipelineStage::TRANSFER,
    }));
    assert!(commands.contains(&RecordedCommand::WriteTimestamp {
        pool: timestamps,
        query: 1,
        stage: PipelineStage::COMPUTE_SHADER,
    }));
    assert!(commands.contains(&RecordedCommand::BeginQuery {
        pool: occlusion,
        query: 0,
    }));
    assert!(commands.contains(&RecordedCommand::EndQuery {
        pool: occlusion,
        query: 0,
    }));
    assert!(commands.contains(&RecordedCommand::BeginQuery {
        pool: statistics,
        query: 1,
    }));
    assert!(commands.contains(&RecordedCommand::InsertDebugLabel(
        "transfer-copy".to_string()
    )));
    assert!(commands.contains(&RecordedCommand::BeginDebugLabel("outer".to_string())));
    assert!(commands.contains(&RecordedCommand::BeginDebugLabel("inner".to_string())));
    assert!(commands.contains(&RecordedCommand::InsertDebugLabel(
        "compute-dispatch".to_string()
    )));
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, RecordedCommand::EndDebugLabel))
            .count(),
        2
    );

    device.reset_query_pool(timestamps, 0, 2).unwrap();
    assert_eq!(
        device.query_pool_results(timestamps, 0, 3).unwrap(),
        vec![None, None, None]
    );
    assert!(matches!(
        device.reset_query_pool(timestamps, 2, 2),
        Err(RhiError::InvalidArgument(_))
    ));
    assert!(matches!(
        device.reset_query_pool(timestamps, 0, 0),
        Err(RhiError::InvalidArgument(_))
    ));

    device.reset_command_pool(pool).unwrap();
    assert!(device.command_list_commands(list).unwrap().is_empty());
    device.destroy_query_pool(timestamps).unwrap();
    assert!(matches!(
        device.query_pool_results(timestamps, 0, 1),
        Err(RhiError::InvalidHandle("query pool"))
    ));
    device.destroy_query_pool(occlusion).unwrap();
    device.destroy_query_pool(statistics).unwrap();
}
