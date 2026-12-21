use resonate_rhi::{
    AccessFlags, Barrier, BufferBarrier, BufferDesc, BufferState, BufferUsage, CommandPoolDesc,
    DeviceDesc, Instance, MemoryKind, PipelineStage, PipelineStatisticFlags, QueryPoolDesc,
    QueryType, QueueKind, RhiError,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_timestamp_queries_reset_and_debug_labels() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan query test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan query test: no Vulkan physical devices");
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

    let statistics = device
        .create_query_pool(
            QueryPoolDesc::new(QueryType::PipelineStatistics, 1).with_pipeline_statistics(
                PipelineStatisticFlags::VERTEX_SHADER_INVOCATIONS
                    | PipelineStatisticFlags::FRAGMENT_SHADER_INVOCATIONS,
            ),
        )
        .unwrap();
    assert!(vulkan.raw_query_pool(statistics).is_some());
    assert_eq!(
        device
            .query_pool_statistics_results(statistics, 0, 1)
            .unwrap(),
        vec![None]
    );

    let timestamps = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 2,
            ..Default::default()
        })
        .unwrap();
    assert!(vulkan.raw_query_pool(timestamps).is_some());
    assert_eq!(
        device.query_pool_results(timestamps, 0, 2).unwrap(),
        vec![None, None]
    );

    let occlusion = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Occlusion,
            count: 1,
            ..Default::default()
        })
        .unwrap();
    assert!(vulkan.raw_query_pool(occlusion).is_some());
    assert_eq!(
        device.query_pool_results(occlusion, 0, 1).unwrap(),
        vec![None]
    );

    let scratch = device
        .create_buffer(BufferDesc {
            size: 256,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::DeviceLocal,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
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
        transfer
            .write_timestamp(timestamps, 0, PipelineStage::TRANSFER)
            .unwrap();
        transfer.begin_debug_label("vulkan-query-test").unwrap();
        transfer.insert_debug_label("buffer-fill").unwrap();
        transfer.fill_buffer(scratch, 0, 128, 0x1234_5678).unwrap();
        transfer
            .barrier(&[Barrier::Buffer(BufferBarrier {
                buffer: scratch,
                offset: 0,
                size: None,
                sync_before: PipelineStage::TRANSFER,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::TRANSFER_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
            })])
            .unwrap();
        transfer
            .write_timestamp(timestamps, 1, PipelineStage::TRANSFER)
            .unwrap();
        transfer.end_debug_label().unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();

    let results = device.query_pool_results(timestamps, 0, 2).unwrap();
    let (start, end) = match results.as_slice() {
        [Some(start), Some(end)] => (*start, *end),
        other => panic!("expected two available timestamps, got {other:?}"),
    };
    assert!(end >= start);
    assert!(end > 0);

    device.reset_query_pool(timestamps, 0, 1).unwrap();
    assert_eq!(
        device.query_pool_results(timestamps, 0, 2).unwrap(),
        vec![None, Some(end)]
    );
    device.reset_query_pool(timestamps, 0, 2).unwrap();
    assert_eq!(
        device.query_pool_results(timestamps, 0, 2).unwrap(),
        vec![None, None]
    );

    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(scratch).unwrap();
    device.destroy_query_pool(timestamps).unwrap();
    assert!(vulkan.raw_query_pool(timestamps).is_none());
    device.destroy_query_pool(occlusion).unwrap();
    device.destroy_queue(queue).unwrap();
}
