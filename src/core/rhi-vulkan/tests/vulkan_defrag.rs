use resonate_rhi::{
    AccessFlags, AllocationDesc, BindingDesc, BindingLayoutDesc, BindingResource, BindingSetWrite,
    BindingType, BufferDesc, BufferState, BufferUsage, DefragmentationOptions,
    DefragmentationStrategy, DeviceDesc, Instance, MemoryBudgetPolicy, MemoryKind,
    MemoryPressureLevel, PipelineStage, RhiError, ShaderStageFlags,
};

fn vulkan_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance() {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

#[test]
fn vulkan_defragmentation_compacts_blocks_and_preserves_data() {
    let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping Vulkan defragmentation test: no Vulkan loader available");
            return;
        }
        Err(error) => panic!("unexpected Vulkan defragmentation instance error: {error}"),
    };
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan defragmentation test: no Vulkan physical devices");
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
    let manager = device.memory_manager();
    let initial_stats = manager.statistics().unwrap();
    let initial_blocks = initial_stats.block_count;

    const CHUNK: u64 = 4 * 1024 * 1024;
    let mut first_block = None;
    let mut fillers = Vec::new();
    for _ in 0..512 {
        let blocks = manager.statistics().unwrap().block_count;
        if first_block.is_some_and(|first| blocks > first) {
            break;
        }
        fillers.push(
            manager
                .create_allocation(
                    AllocationDesc::new(CHUNK, MemoryKind::Upload).with_alignment(256),
                )
                .unwrap(),
        );
        if first_block.is_none() {
            first_block = Some(manager.statistics().unwrap().block_count);
        }
    }
    let blocks_before = manager.statistics().unwrap().block_count;
    assert!(
        first_block.is_some_and(|first| blocks_before > first) && fillers.len() >= 3,
        "failed to force VMA to allocate a second block (fillers={}, blocks={})",
        fillers.len(),
        blocks_before
    );

    let target = device
        .create_buffer(BufferDesc {
            size: CHUNK,
            usage: BufferUsage::UNIFORM | BufferUsage::COPY_SRC | BufferUsage::COPY_DST,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    {
        let mut mapping = device.map_buffer(target, 0, 16).unwrap();
        mapping[..4].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        mapping.flush().unwrap();
    }

    let last_filler = fillers.pop().unwrap();
    {
        let mut mapping = manager.map_allocation(last_filler, 0, 16).unwrap();
        mapping[..4].copy_from_slice(&[0x55, 0x66, 0x77, 0x88]);
        mapping.flush().unwrap();
    }
    let hole_a = fillers.remove(0);
    let hole_b = fillers.remove(0);
    manager.destroy_allocation(hole_a).unwrap();
    manager.destroy_allocation(hole_b).unwrap();
    assert_eq!(manager.statistics().unwrap().block_count, blocks_before);

    let binding_layout = device
        .create_binding_layout(BindingLayoutDesc::new().with_binding(BindingDesc::new(
            0,
            0,
            BindingType::UniformBuffer,
            ShaderStageFlags::VERTEX | ShaderStageFlags::FRAGMENT,
        )))
        .unwrap();
    let binding_set = device.create_binding_set(binding_layout).unwrap();
    device
        .update_binding_set(
            binding_set,
            &[BindingSetWrite::new(
                0,
                0,
                0,
                BindingResource::Buffer {
                    buffer: target,
                    offset: 0,
                    size: 16,
                },
            )],
        )
        .unwrap();
    let vulkan = resonate_rhi_vulkan::vulkan_device(&device).unwrap();
    let raw_before = vulkan.raw_buffer(target).unwrap();

    let stats = manager
        .defragment(DefragmentationOptions {
            strategy: DefragmentationStrategy::Balanced,
            max_bytes_per_pass: 0,
            max_allocations_per_pass: 0,
            max_passes: 8,
        })
        .unwrap();
    assert!(
        stats.allocations_moved >= 2,
        "expected compaction moves, got {stats:?}"
    );
    assert!(
        stats.bytes_moved >= 2 * CHUNK,
        "unexpected bytes moved: {stats:?}"
    );
    let blocks_after = manager.statistics().unwrap().block_count;
    assert!(
        blocks_after <= blocks_before,
        "unexpected block growth: before={blocks_before}, after={blocks_after}"
    );
    let raw_after = vulkan.raw_buffer(target).unwrap();
    assert_ne!(raw_before, raw_after);

    {
        let mapping = device.map_buffer(target, 0, 16).unwrap();
        assert_eq!(&mapping[..4], &[0x11, 0x22, 0x33, 0x44]);
    }
    {
        let mapping = manager.map_allocation(last_filler, 0, 16).unwrap();
        assert_eq!(&mapping[..4], &[0x55, 0x66, 0x77, 0x88]);
    }

    device.destroy_binding_set(binding_set).unwrap();
    device.destroy_binding_layout(binding_layout).unwrap();
    device.destroy_buffer(target).unwrap();
    manager.destroy_allocation(last_filler).unwrap();
    // VMA keeps at most one empty block as a cache after compaction; freeing
    // another allocation reuses that hysteresis and releases the cached block.
    let extra = fillers.pop().unwrap();
    manager.destroy_allocation(extra).unwrap();
    assert!(
        manager.statistics().unwrap().block_count < blocks_before,
        "compacted empty block was not released after another free"
    );
    for filler in fillers {
        manager.destroy_allocation(filler).unwrap();
    }
    let final_stats = manager.statistics().unwrap();
    assert_eq!(final_stats.allocation_count, initial_stats.allocation_count);
    // VMA retains one empty block as cache; no additional blocks remain.
    assert!(final_stats.block_count <= initial_blocks + 1);
    if let Some(report) = backend_instance.validation_report() {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors during defragmentation: {:?}",
            report.last_message()
        );
    }
}

#[test]
fn vulkan_memory_pressure_status_tracks_real_heap_budgets() {
    let Some(instance) = vulkan_instance() else {
        eprintln!("skipping Vulkan memory pressure test: no Vulkan loader available");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping Vulkan memory pressure test: no Vulkan physical devices");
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
    let manager = device.memory_manager();
    let policy = MemoryBudgetPolicy {
        moderate_ratio: 0.5,
        high_ratio: 0.75,
        critical_ratio: 0.9,
        reservation_bytes: 0,
        hysteresis_ratio: 0.05,
    };
    let budgets = manager.heap_budgets().unwrap();
    assert!(!budgets.is_empty());
    let expected = policy.evaluate(&budgets);
    let status = manager.pressure_status(&policy).unwrap();
    assert_eq!(status.heaps.len(), budgets.len());
    assert_eq!(status.level, expected.level);
    assert_eq!(status.heap_index, expected.heap_index);

    let mut monitor = manager.budget_monitor(policy).unwrap();
    let first = monitor.poll().unwrap();
    assert_eq!(first.status.level, expected.level);
    assert_eq!(first.previous_level, MemoryPressureLevel::None);
    assert_eq!(
        first.level_changed,
        expected.level != MemoryPressureLevel::None
    );

    let tiny = MemoryBudgetPolicy {
        moderate_ratio: 1e-12,
        high_ratio: 1e-12,
        critical_ratio: 1e-12,
        reservation_bytes: 0,
        hysteresis_ratio: 0.0,
    };
    let allocation = manager
        .create_allocation(AllocationDesc::new(4 * 1024 * 1024, MemoryKind::Upload))
        .unwrap();
    let pressured = manager.pressure_status(&tiny).unwrap();
    assert_eq!(pressured.level, MemoryPressureLevel::Critical);
    assert!(pressured.heap_index.is_some());
    assert!(pressured.usage_bytes > 0);
    assert!(pressured.budget_bytes > 0);
    manager.destroy_allocation(allocation).unwrap();
}
