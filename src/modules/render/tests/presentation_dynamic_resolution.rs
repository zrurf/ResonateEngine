use std::time::Duration;

use resonate_render::presentation::{
    DynamicResolutionConfig, DynamicResolutionController, DynamicResolutionError, ResolutionReason,
};

#[test]
fn dynamic_resolution_config_and_feedback_are_validated() {
    let config = DynamicResolutionConfig::default();
    let mut controller = DynamicResolutionController::new(config).unwrap();
    assert_eq!(controller.scale(), config.max_scale);
    assert_eq!(
        controller.update(
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::ZERO
        ),
        Err(DynamicResolutionError::InvalidTargetFrameTime)
    );

    let invalid_min = DynamicResolutionConfig {
        min_scale: 0.0,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_min),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    let invalid_range = DynamicResolutionConfig {
        min_scale: 0.8,
        max_scale: 0.5,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_range),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    let invalid_steps = DynamicResolutionConfig {
        step_down: 0.0,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_steps),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    let invalid_thresholds = DynamicResolutionConfig {
        down_threshold: 0.8,
        up_threshold: 0.85,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_thresholds),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    let invalid_window = DynamicResolutionConfig {
        up_window_frames: 0,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_window),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    let invalid_percentile = DynamicResolutionConfig {
        percentile: 1.5,
        ..config
    };
    assert!(matches!(
        DynamicResolutionController::new(invalid_percentile),
        Err(DynamicResolutionError::InvalidConfig(_))
    ));
    assert!(matches!(
        DynamicResolutionController::with_initial_scale(config, 1.5),
        Err(DynamicResolutionError::InvalidScale { .. })
    ));
    assert!(controller.reset(0.1).is_err());
}

#[test]
fn dynamic_resolution_scales_down_fast_and_upscales_with_cooldown() {
    let config = DynamicResolutionConfig {
        min_scale: 0.25,
        max_scale: 1.0,
        step_down: 0.2,
        step_up: 0.1,
        down_threshold: 1.1,
        up_threshold: 0.8,
        down_window_frames: 3,
        up_window_frames: 3,
        percentile: 0.5,
        up_cooldown_frames: 4,
    };
    let target = Duration::from_millis(10);
    let mut controller = DynamicResolutionController::new(config).unwrap();
    let first = controller
        .update(Duration::from_millis(25), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(first.reason, ResolutionReason::InsufficientSamples);
    assert_eq!(first.scale, 1.0);
    assert!(!first.changed());
    let second = controller
        .update(Duration::from_millis(25), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(second.reason, ResolutionReason::InsufficientSamples);
    let third = controller
        .update(Duration::from_millis(25), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(third.reason, ResolutionReason::ScaleDown);
    assert!(third.changed());
    assert!(third.scale < 1.0);
    assert!(third.gpu_ratio > 2.0);

    let mut saw_cooldown = false;
    let mut saw_upscale = false;
    for _ in 0..12 {
        let before = controller.scale();
        let decision = controller
            .update(Duration::from_millis(5), Duration::from_millis(1), target)
            .unwrap();
        if decision.reason == ResolutionReason::Cooldown {
            saw_cooldown = true;
            assert_eq!(decision.scale, before);
            assert!(!decision.changed());
        }
        if decision.reason == ResolutionReason::ScaleUp {
            saw_upscale = true;
            assert!(decision.changed());
            assert!(decision.scale > before);
            break;
        }
    }
    assert!(saw_cooldown);
    assert!(saw_upscale);
}

#[test]
fn dynamic_resolution_detects_cpu_bound_and_enforces_scale_bounds() {
    let config = DynamicResolutionConfig {
        min_scale: 0.5,
        max_scale: 1.0,
        step_down: 0.2,
        step_up: 0.1,
        down_threshold: 1.1,
        up_threshold: 0.8,
        down_window_frames: 2,
        up_window_frames: 2,
        percentile: 1.0,
        up_cooldown_frames: 0,
    };
    let target = Duration::from_millis(10);

    let mut cpu_bound = DynamicResolutionController::new(config).unwrap();
    cpu_bound
        .update(Duration::from_millis(15), Duration::from_millis(20), target)
        .unwrap();
    let decision = cpu_bound
        .update(Duration::from_millis(15), Duration::from_millis(20), target)
        .unwrap();
    assert_eq!(decision.reason, ResolutionReason::CpuBound);
    assert_eq!(decision.scale, 1.0);
    assert!(decision.cpu_ratio >= decision.gpu_ratio);

    let mut gpu_bound = DynamicResolutionController::new(config).unwrap();
    gpu_bound
        .update(Duration::from_millis(20), Duration::from_millis(1), target)
        .unwrap();
    let decision = gpu_bound
        .update(Duration::from_millis(20), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(decision.reason, ResolutionReason::ScaleDown);
    assert_eq!(decision.scale, 0.8);

    let mut at_min = DynamicResolutionController::with_initial_scale(config, 0.5).unwrap();
    at_min
        .update(Duration::from_millis(20), Duration::from_millis(1), target)
        .unwrap();
    let decision = at_min
        .update(Duration::from_millis(20), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(decision.reason, ResolutionReason::AtMinScale);
    assert_eq!(decision.scale, 0.5);

    let mut at_max = DynamicResolutionController::new(config).unwrap();
    at_max
        .update(Duration::from_millis(5), Duration::from_millis(1), target)
        .unwrap();
    let decision = at_max
        .update(Duration::from_millis(5), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(decision.reason, ResolutionReason::AtMaxScale);
    assert_eq!(decision.scale, 1.0);

    let mut within = DynamicResolutionController::new(config).unwrap();
    within
        .update(Duration::from_millis(10), Duration::from_millis(1), target)
        .unwrap();
    let decision = within
        .update(Duration::from_millis(10), Duration::from_millis(1), target)
        .unwrap();
    assert_eq!(decision.reason, ResolutionReason::WithinThreshold);
    assert_eq!(decision.scale, 1.0);
}

#[test]
fn dynamic_resolution_quantile_ignores_single_spike() {
    let config = DynamicResolutionConfig {
        down_window_frames: 10,
        up_window_frames: 10,
        percentile: 0.9,
        down_threshold: 1.1,
        up_threshold: 0.8,
        ..DynamicResolutionConfig::default()
    };
    let target = Duration::from_millis(10);
    let mut controller = DynamicResolutionController::new(config).unwrap();
    for _ in 0..9 {
        controller
            .update(Duration::from_millis(5), Duration::from_millis(1), target)
            .unwrap();
    }
    let spike = controller
        .update(Duration::from_millis(50), Duration::from_millis(1), target)
        .unwrap();
    assert_ne!(spike.reason, ResolutionReason::ScaleDown);
    assert_eq!(spike.scale, 1.0);
    assert!(spike.gpu_ratio < 1.0);

    let mut sustained = DynamicResolutionController::new(config).unwrap();
    let mut last = None;
    for _ in 0..10 {
        last = Some(
            sustained
                .update(Duration::from_millis(50), Duration::from_millis(1), target)
                .unwrap(),
        );
    }
    let decision = last.unwrap();
    assert_eq!(decision.reason, ResolutionReason::ScaleDown);
    assert!(decision.scale < 1.0);
}
