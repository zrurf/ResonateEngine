use std::time::Duration;

use resonate_render::presentation::{
    AcquireOutcome, DynamicResolutionConfig, FramePacerConfig, FramePoll, PacingMode,
    PendingFrameCompletion, Presenter, PresenterError,
};
use resonate_rhi::{
    ColorSpace, Device, DeviceDesc, FenceHandle, Instance, PresentResult, QueueKind, SurfaceDesc,
    SurfaceHandle, SwapchainDesc, TextureFormat,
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

fn make_swapchain_desc() -> SwapchainDesc {
    SwapchainDesc::new(SurfaceHandle::INVALID)
        .with_format(TextureFormat::Rgba8Unorm)
        .with_image_count(2)
}

fn pacer_config(mode: PacingMode, refresh_millis: u64) -> FramePacerConfig {
    FramePacerConfig {
        mode,
        refresh_interval: Duration::from_millis(refresh_millis),
        target_frame_rate: None,
        max_frames_in_flight: 2,
    }
}

#[test]
fn presenter_coordinates_pacing_acquire_present_and_resize() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let surface_desc = SurfaceDesc::new(0x1000, 640, 360);
    let mut presenter = Presenter::new(
        &device,
        queue,
        surface_desc,
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 10),
        Some(DynamicResolutionConfig::default()),
    )
    .unwrap();
    assert_eq!(presenter.info().width, 640);
    assert_eq!(presenter.info().height, 360);
    assert_eq!(presenter.info().format, TextureFormat::Rgba8Unorm);
    assert_eq!(
        device.surface_desc(presenter.surface()).unwrap(),
        surface_desc
    );
    assert_eq!(presenter.render_scale(), Some(1.0));

    assert!(matches!(
        presenter.acquire_frame(&device),
        Err(PresenterError::NoFramePlan)
    ));
    let plan = match presenter.plan_frame(Duration::ZERO).unwrap() {
        FramePoll::Start(plan) => plan,
        other => panic!("unexpected frame poll {other:?}"),
    };
    assert_eq!(plan.wait, Duration::ZERO);
    assert_eq!(plan.in_flight, 1);
    let first = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(first.image_index, 0);
    assert!(!first.suboptimal);
    assert_eq!(presenter.prepared_frame(), Some(first));
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(1)),
        Err(PresenterError::FramePrepared)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device),
        Err(PresenterError::FramePrepared)
    ));
    assert!(matches!(
        presenter.resize(&device, 800, 450),
        Err(PresenterError::FrameInProgress)
    ));
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
    assert!(matches!(
        presenter.present_frame(&device),
        Err(PresenterError::NoPreparedFrame)
    ));

    let next = match presenter.plan_frame(Duration::from_millis(4)).unwrap() {
        FramePoll::Start(plan) => plan,
        other => panic!("unexpected frame poll {other:?}"),
    };
    assert_eq!(next.wait, Duration::from_millis(6));
    assert_eq!(next.scheduled_at, Duration::from_millis(10));
    let second = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(second.image_index, 1);
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );

    let resized = presenter.resize(&device, 800, 450).unwrap();
    assert_eq!((resized.width, resized.height), (800, 450));
    assert_eq!(presenter.info().width, 800);
    assert!(!presenter.needs_recreate());
    let after_resize = match presenter.plan_frame(Duration::ZERO).unwrap() {
        FramePoll::Start(plan) => plan,
        other => panic!("unexpected frame poll {other:?}"),
    };
    assert_eq!(after_resize.wait, Duration::ZERO);
}

#[test]
fn presenter_handles_out_of_date_recreation_and_queue_validation() {
    let device = make_device();
    let graphics = device.create_queue(QueueKind::Graphics).unwrap();
    let compute = device.create_queue(QueueKind::Compute).unwrap();
    assert!(matches!(
        Presenter::new(
            &device,
            compute,
            SurfaceDesc::new(0x2000, 640, 360),
            make_swapchain_desc(),
            pacer_config(PacingMode::Vsync, 16),
            None,
        ),
        Err(PresenterError::InvalidQueue(QueueKind::Compute))
    ));

    let mut presenter = Presenter::new(
        &device,
        graphics,
        SurfaceDesc::new(0x2000, 640, 360),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    device.invalidate_swapchain(presenter.swapchain()).unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    assert_eq!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::OutOfDate
    );
    assert!(presenter.needs_recreate());
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(1)),
        Err(PresenterError::NeedsRecreate)
    ));
    let recreated = presenter.recreate(&device).unwrap();
    assert_eq!((recreated.width, recreated.height), (640, 360));
    assert!(!presenter.needs_recreate());
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::Acquired(_)
    ));
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
    presenter.mark_needs_recreate();
    assert!(presenter.needs_recreate());
    presenter.recreate(&device).unwrap();
    assert!(!presenter.needs_recreate());
}

#[test]
fn presenter_feeds_dynamic_resolution_controller_from_frame_times() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x3000, 640, 360),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 10),
        Some(DynamicResolutionConfig::default()),
    )
    .unwrap();
    let mut decision = None;
    for _ in 0..5 {
        decision = presenter
            .observe_frame_times(Duration::from_millis(100), Duration::from_millis(5))
            .unwrap();
    }
    let decision = decision.unwrap();
    assert!(decision.changed());
    assert!(decision.scale < 1.0);
    assert_eq!(presenter.render_scale(), Some(decision.scale));
    assert_eq!(
        presenter.resolution_controller().unwrap().scale(),
        decision.scale
    );

    let mut no_resolution = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x4000, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Immediate, 16),
        None,
    )
    .unwrap();
    assert_eq!(
        no_resolution
            .observe_frame_times(Duration::from_millis(50), Duration::from_millis(5))
            .unwrap(),
        None
    );
    assert_eq!(no_resolution.render_scale(), None);
}

#[test]
fn presenter_interval_feedback_respects_frame_rate_cap_and_slow_frames() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x4200, 320, 180),
        make_swapchain_desc(),
        FramePacerConfig {
            // Immediate pacing reports a zero effective interval, so the
            // controller target must come from the 30 fps cap.
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_micros(16_667),
            target_frame_rate: Some(30.0),
            max_frames_in_flight: 2,
        },
        Some(DynamicResolutionConfig {
            min_scale: 0.5,
            max_scale: 1.0,
            ..DynamicResolutionConfig::default()
        }),
    )
    .unwrap();
    // The interval equals the capped period, so the interval proxy must report
    // "on target" instead of treating the cap as a GPU or CPU bound frame.
    let mut decision = None;
    for _ in 0..5 {
        decision = presenter
            .observe_frame_interval(Duration::from_micros(33_333), Duration::from_millis(5))
            .unwrap();
    }
    let decision = decision.unwrap();
    assert_eq!(
        decision.reason,
        resonate_render::presentation::ResolutionReason::WithinThreshold
    );
    assert_eq!(decision.scale, 1.0);
    assert!(!decision.changed());

    // A stretched interval means the GPU cannot keep up with the target.
    let mut decision = None;
    for _ in 0..6 {
        decision = presenter
            .observe_frame_interval(Duration::from_millis(60), Duration::from_millis(5))
            .unwrap();
    }
    let decision = decision.unwrap();
    assert!(decision.changed(), "{decision:?}");
    assert!(decision.scale < 1.0, "{decision:?}");
}

#[test]
fn presenter_scales_against_the_target_frame_rate_not_the_refresh_interval() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x3100, 320, 180),
        make_swapchain_desc(),
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_micros(16_667),
            target_frame_rate: Some(30.0),
            max_frames_in_flight: 2,
        },
        Some(DynamicResolutionConfig {
            min_scale: 0.5,
            max_scale: 1.0,
            ..DynamicResolutionConfig::default()
        }),
    )
    .unwrap();
    // Immediate pacing reports a zero effective interval, so the controller
    // target must come from the 30 fps cap instead of the refresh interval.
    let decision = presenter
        .observe_frame_times(Duration::from_millis(100), Duration::from_millis(5))
        .unwrap()
        .expect("an enabled controller must report a decision");
    assert!(
        (decision.gpu_ratio - 3.0).abs() < 0.1,
        "100 ms on a 33.3 ms target must be a 3x ratio, got {}",
        decision.gpu_ratio
    );
    assert_eq!(presenter.render_scale(), Some(1.0));

    let mut scaled_down = None;
    for _ in 0..8 {
        scaled_down = presenter
            .observe_frame_times(Duration::from_millis(100), Duration::from_millis(5))
            .unwrap();
    }
    let decision = scaled_down.unwrap();
    assert!(
        decision.changed(),
        "sustained over-budget frames must downscale"
    );
    assert!(decision.scale < 1.0 && decision.scale >= 0.5);
    assert_eq!(presenter.render_scale(), Some(decision.scale));
}

#[test]
fn presenter_shutdown_destroys_swapchain_and_surface() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x5000, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::Acquired(_)
    ));
    assert!(matches!(
        presenter.shutdown(&device),
        Err(PresenterError::FrameInProgress)
    ));
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
    presenter.shutdown(&device).unwrap();
    assert_eq!(
        device.swapchain_info(presenter.swapchain()),
        Err(resonate_rhi::RhiError::InvalidHandle("swapchain"))
    );
    assert_eq!(
        device.surface_desc(presenter.surface()),
        Err(resonate_rhi::RhiError::InvalidHandle("surface"))
    );
    presenter.shutdown(&device).unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO),
        Err(PresenterError::Shutdown)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device),
        Err(PresenterError::Shutdown)
    ));
    assert!(matches!(
        presenter.resize(&device, 640, 360),
        Err(PresenterError::Shutdown)
    ));
    assert!(matches!(
        presenter.observe_frame_times(Duration::ZERO, Duration::ZERO),
        Err(PresenterError::Shutdown)
    ));
}

#[test]
fn presenter_waits_for_frame_completion_fences_before_recreate_and_shutdown() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x6000, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    let frame = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    let fence = device.create_fence().unwrap();
    assert!(matches!(
        presenter.present_frame_with_fence(&device, fence, 0),
        Err(PresenterError::InvalidFenceValue { value: 0 })
    ));
    assert!(matches!(
        presenter.present_frame_with_fence(&device, FenceHandle::INVALID, 1),
        Err(PresenterError::Rhi(_))
    ));
    // The failed validation must leave the prepared frame untouched.
    assert_eq!(presenter.prepared_frame(), Some(frame));
    assert_eq!(
        presenter
            .present_frame_with_fence(&device, fence, 1)
            .unwrap(),
        PresentResult::Presented
    );
    assert_eq!(
        presenter.pending_frame_completions(),
        &[PendingFrameCompletion {
            image_index: frame.image_index,
            fence,
            value: 1,
        }]
    );
    // The null backend does not block; the unsignaled completion prevents
    // resize/recreate/shutdown until the queue submission signals the fence.
    assert!(matches!(
        presenter.resize(&device, 640, 360),
        Err(PresenterError::FrameStillInFlight { .. })
    ));
    assert!(matches!(
        presenter.recreate(&device),
        Err(PresenterError::FrameStillInFlight { .. })
    ));
    assert!(matches!(
        presenter.shutdown(&device),
        Err(PresenterError::FrameStillInFlight { .. })
    ));
    assert_eq!(presenter.pending_frame_completions().len(), 1);
    device.submit(queue, &[], Some(fence)).unwrap();
    assert_eq!(presenter.wait_frame_completions(&device).unwrap(), 1);
    assert!(presenter.pending_frame_completions().is_empty());

    // A signaled completion is drained during shutdown.
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(16)).unwrap(),
        FramePoll::Start(_)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::Acquired(_)
    ));
    let second_fence = device.create_fence().unwrap();
    device.submit(queue, &[], Some(second_fence)).unwrap();
    assert_eq!(
        presenter
            .present_frame_with_fence(&device, second_fence, 1)
            .unwrap(),
        PresentResult::Presented
    );
    assert_eq!(presenter.pending_frame_completions().len(), 1);
    presenter.shutdown(&device).unwrap();
    assert!(matches!(
        presenter.wait_frame_completions(&device),
        Err(PresenterError::Shutdown)
    ));
}

#[test]
fn presenter_waits_for_image_completion_before_reacquiring_image() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x7000, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    let first = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(first.image_index, 0);
    let first_fence = device.create_fence().unwrap();
    assert_eq!(
        presenter
            .present_frame_with_fence(&device, first_fence, 1)
            .unwrap(),
        PresentResult::Presented
    );
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(16)).unwrap(),
        FramePoll::Start(_)
    ));
    let second = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(second.image_index, 1);
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
    assert_eq!(presenter.pending_frame_completions().len(), 1);
    assert_eq!(presenter.poll_frame_completions(&device).unwrap(), 0);
    assert_eq!(presenter.pending_frame_completions().len(), 1);

    // The third acquisition would reuse image 0, which is still pending on
    // its GPU completion fence. The pacing slot is released and no RHI image
    // is left acquired.
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(32)).unwrap(),
        FramePoll::Start(_)
    ));
    match presenter.acquire_frame(&device) {
        Err(PresenterError::FrameStillInFlight {
            image_index,
            fence,
            requested,
            completed,
        }) => {
            assert_eq!(image_index, 0);
            assert_eq!(fence, first_fence);
            assert_eq!(requested, 1);
            assert_eq!(completed, 0);
        }
        other => panic!("unexpected acquire result {other:?}"),
    }
    assert_eq!(presenter.prepared_frame(), None);
    assert_eq!(presenter.pacer().in_flight(), 0);
    assert_eq!(
        device
            .swapchain_current_image(presenter.swapchain())
            .unwrap(),
        None
    );
    assert_eq!(presenter.pending_frame_completions().len(), 1);

    device.submit(queue, &[], Some(first_fence)).unwrap();
    assert_eq!(presenter.poll_frame_completions(&device).unwrap(), 1);
    assert!(presenter.pending_frame_completions().is_empty());
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(48)).unwrap(),
        FramePoll::Start(_)
    ));
    let reused = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(reused.image_index, 0);
    assert!(presenter.pending_frame_completions().is_empty());
}

#[test]
fn presenter_keeps_completed_image_record_until_poll_drains_it() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x7500, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    let first = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(first.image_index, 0);
    let fence = device.create_fence().unwrap();
    assert_eq!(
        presenter
            .present_frame_with_fence(&device, fence, 1)
            .unwrap(),
        PresentResult::Presented
    );
    device.submit(queue, &[], Some(fence)).unwrap();

    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(16)).unwrap(),
        FramePoll::Start(_)
    ));
    let second = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(second.image_index, 1);
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
    assert_eq!(presenter.pending_frame_completions().len(), 1);

    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(32)).unwrap(),
        FramePoll::Start(_)
    ));
    let third = match presenter.acquire_frame(&device).unwrap() {
        AcquireOutcome::Acquired(frame) => frame,
        other => panic!("unexpected acquire outcome {other:?}"),
    };
    assert_eq!(third.image_index, 0);
    // Reacquiring the image waited on the fence, but the completion record
    // must remain visible to the frame loop's poll so it can release commands.
    assert_eq!(presenter.pending_frame_completions().len(), 1);
    assert_eq!(presenter.poll_frame_completions(&device).unwrap(), 1);
    assert!(presenter.pending_frame_completions().is_empty());
}

#[test]
fn presenter_recreate_with_desc_updates_swapchain_configuration() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x8000, 640, 360),
        make_swapchain_desc(),
        pacer_config(PacingMode::Vsync, 16),
        None,
    )
    .unwrap();
    assert_eq!(presenter.info().color_space, ColorSpace::SrgbNonLinear);
    let mut updated = presenter.swapchain_desc().clone();
    updated.color_space = ColorSpace::ExtendedSrgbLinear;
    let info = presenter.recreate_with_desc(&device, updated).unwrap();
    assert_eq!(info.color_space, ColorSpace::ExtendedSrgbLinear);
    assert_eq!(presenter.info().color_space, ColorSpace::ExtendedSrgbLinear);
    assert_eq!(
        presenter.swapchain_desc().color_space,
        ColorSpace::ExtendedSrgbLinear
    );

    // Resizing keeps the updated swapchain request.
    let resized = presenter.resize(&device, 800, 450).unwrap();
    assert_eq!((resized.width, resized.height), (800, 450));
    assert_eq!(resized.color_space, ColorSpace::ExtendedSrgbLinear);

    let mut wrong_surface = presenter.swapchain_desc().clone();
    wrong_surface.surface = SurfaceHandle::INVALID;
    assert!(matches!(
        presenter.recreate_with_desc(&device, wrong_surface),
        Err(PresenterError::SwapchainSurfaceMismatch { .. })
    ));
    assert_eq!(presenter.info().color_space, ColorSpace::ExtendedSrgbLinear);
    presenter.shutdown(&device).unwrap();
    assert!(matches!(
        presenter.recreate_with_desc(&device, presenter.swapchain_desc().clone()),
        Err(PresenterError::Shutdown)
    ));
}

#[test]
fn presenter_abandoning_acquired_frame_requires_recreation() {
    let device = make_device();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut presenter = Presenter::new(
        &device,
        queue,
        SurfaceDesc::new(0x5000, 320, 180),
        make_swapchain_desc(),
        pacer_config(PacingMode::Immediate, 16),
        None,
    )
    .unwrap();
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::Acquired(_)
    ));
    presenter.abandon_frame(&device).unwrap();
    assert!(presenter.needs_recreate());
    assert!(matches!(
        presenter.plan_frame(Duration::from_millis(1)),
        Err(PresenterError::NeedsRecreate)
    ));
    let recreated = presenter.recreate(&device).unwrap();
    assert_eq!((recreated.width, recreated.height), (320, 180));
    assert!(!presenter.needs_recreate());
    assert!(matches!(
        presenter.plan_frame(Duration::ZERO).unwrap(),
        FramePoll::Start(_)
    ));
    assert!(matches!(
        presenter.acquire_frame(&device).unwrap(),
        AcquireOutcome::Acquired(_)
    ));
    assert_eq!(
        presenter.present_frame(&device).unwrap(),
        PresentResult::Presented
    );
}
