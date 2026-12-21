use resonate_rhi::{
    DefragmentationOptions, DefragmentationStats, DefragmentationStrategy, DeviceDesc, Instance,
    MemoryBudgetPolicy, MemoryHeapBudget, MemoryPressureLevel, RhiError,
};

fn make_device() -> resonate_rhi::Device {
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

fn heap_budget(heap_index: u32, usage_bytes: u64, budget_bytes: u64) -> MemoryHeapBudget {
    MemoryHeapBudget {
        heap_index,
        block_count: 1,
        allocation_count: 1,
        block_bytes: budget_bytes,
        allocation_bytes: usage_bytes,
        usage_bytes,
        budget_bytes,
    }
}

#[test]
fn memory_budget_policy_validates_thresholds() {
    let device = make_device();
    let invalid_policies = [
        MemoryBudgetPolicy {
            moderate_ratio: 0.0,
            ..Default::default()
        },
        MemoryBudgetPolicy {
            moderate_ratio: 0.9,
            high_ratio: 0.8,
            ..Default::default()
        },
        MemoryBudgetPolicy {
            critical_ratio: 0.8,
            ..Default::default()
        },
        MemoryBudgetPolicy {
            high_ratio: f32::NAN,
            ..Default::default()
        },
        MemoryBudgetPolicy {
            critical_ratio: 1.1,
            ..Default::default()
        },
        MemoryBudgetPolicy {
            hysteresis_ratio: -0.01,
            ..Default::default()
        },
    ];
    for policy in invalid_policies {
        assert!(matches!(
            policy.validate(),
            Err(RhiError::InvalidArgument(_))
        ));
        assert!(matches!(
            device.memory_pressure_status(&policy),
            Err(RhiError::InvalidArgument(_))
        ));
        assert!(matches!(
            device.memory_budget_monitor(policy),
            Err(RhiError::InvalidArgument(_))
        ));
    }
}

#[test]
fn memory_budget_policy_classifies_worst_heap_and_reservation() {
    let policy = MemoryBudgetPolicy::default();
    assert!(policy.validate().is_ok());

    let idle = policy.evaluate(&[]);
    assert_eq!(idle.level, MemoryPressureLevel::None);
    assert_eq!(idle.heap_index, None);
    assert!(idle.heaps.is_empty());

    let budgets = [
        heap_budget(0, 100, 1_000),
        heap_budget(1, 800, 1_000),
        heap_budget(2, 990, 1_000),
    ];
    let status = policy.evaluate(&budgets);
    assert_eq!(status.level, MemoryPressureLevel::Critical);
    assert_eq!(status.heap_index, Some(2));
    assert_eq!(status.usage_bytes, 990);
    assert_eq!(status.budget_bytes, 1_000);
    assert_eq!(status.headroom_bytes, 10);
    assert_eq!(status.heaps.len(), 3);
    assert_eq!(status.heaps[0].level, MemoryPressureLevel::None);
    assert_eq!(status.heaps[1].level, MemoryPressureLevel::Moderate);
    assert_eq!(status.heaps[2].level, MemoryPressureLevel::Critical);

    let reserved = MemoryBudgetPolicy {
        reservation_bytes: 950,
        ..Default::default()
    };
    let reserved_status = reserved.evaluate(&[heap_budget(0, 100, 1_000)]);
    assert_eq!(reserved_status.level, MemoryPressureLevel::High);
    assert_eq!(reserved_status.headroom_bytes, 900);

    let zero_budget_usage = policy.evaluate(&[heap_budget(0, 1, 0)]);
    assert_eq!(zero_budget_usage.level, MemoryPressureLevel::Critical);
    assert_eq!(zero_budget_usage.utilization, 1.0);
}

#[test]
fn memory_budget_policy_hysteresis_holds_and_releases_levels() {
    let policy = MemoryBudgetPolicy {
        moderate_ratio: 0.70,
        high_ratio: 0.85,
        critical_ratio: 0.95,
        reservation_bytes: 0,
        hysteresis_ratio: 0.05,
    };
    assert!(policy.validate().is_ok());

    // Raw Moderate (0.82) held at High until utilization falls below
    // high - hysteresis (0.80).
    let held =
        policy.evaluate_with_hysteresis(&[heap_budget(0, 820, 1_000)], MemoryPressureLevel::High);
    assert_eq!(held.level, MemoryPressureLevel::High);
    let released =
        policy.evaluate_with_hysteresis(&[heap_budget(0, 790, 1_000)], MemoryPressureLevel::High);
    assert_eq!(released.level, MemoryPressureLevel::Moderate);

    // Raw High (0.91) held at Critical until below critical - hysteresis (0.90).
    let critical_held = policy
        .evaluate_with_hysteresis(&[heap_budget(0, 910, 1_000)], MemoryPressureLevel::Critical);
    assert_eq!(critical_held.level, MemoryPressureLevel::Critical);
    let critical_released = policy
        .evaluate_with_hysteresis(&[heap_budget(0, 890, 1_000)], MemoryPressureLevel::Critical);
    assert_eq!(critical_released.level, MemoryPressureLevel::High);

    // Upward transitions are immediate.
    let escalated =
        policy.evaluate_with_hysteresis(&[heap_budget(0, 990, 1_000)], MemoryPressureLevel::None);
    assert_eq!(escalated.level, MemoryPressureLevel::Critical);
}

#[test]
fn memory_manager_defragmentation_and_pressure_monitor_on_null_backend() {
    let device = make_device();
    let manager = device.memory_manager();

    assert!(matches!(
        device.defragment_memory(DefragmentationOptions {
            max_passes: 0,
            ..Default::default()
        }),
        Err(RhiError::InvalidArgument(_))
    ));
    let stats = manager
        .defragment(DefragmentationOptions {
            strategy: DefragmentationStrategy::Fast,
            max_bytes_per_pass: 1024,
            max_allocations_per_pass: 2,
            max_passes: 4,
        })
        .unwrap();
    assert_eq!(stats, DefragmentationStats::default());

    let policy = MemoryBudgetPolicy::default();
    let status = manager.pressure_status(&policy).unwrap();
    assert_eq!(status.level, MemoryPressureLevel::None);
    assert!(status.heaps.is_empty());

    let mut monitor = manager.budget_monitor(policy).unwrap();
    let first = monitor.poll().unwrap();
    assert_eq!(first.previous_level, MemoryPressureLevel::None);
    assert_eq!(first.status.level, MemoryPressureLevel::None);
    assert!(!first.level_changed);
    assert_eq!(monitor.status().level, MemoryPressureLevel::None);

    let updated = MemoryBudgetPolicy {
        moderate_ratio: 0.5,
        ..policy
    };
    monitor.set_policy(updated).unwrap();
    assert_eq!(monitor.policy(), updated);
}
