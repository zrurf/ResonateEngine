use std::collections::BTreeMap;
use std::time::Duration;

use resonate_render::execution::{
    FrameDataPrepareContext, FrameDataPrepareRecorder, PassRecorder, PassTimingKind, RenderError,
    RenderQueues,
};
use resonate_render::frame_loop::{FrameLoopError, FrameOutcome, FrameWait, RenderFrameLoop};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceKind, ResourceLifetime, ResourceState, SizeExpr, ViewportExtent,
};
use resonate_render::presentation::{
    DynamicResolutionConfig, FramePacerConfig, FramePlan, PacingMode, Presenter,
};
use resonate_rhi::{
    Device, DeviceDesc, Instance, PresentResult, QueueKind, SurfaceDesc, SurfaceHandle,
    SwapchainDesc, TextureFormat,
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

struct EmptyDataRecorder;

impl FrameDataPrepareRecorder for EmptyDataRecorder {
    fn prepare(&mut self, _context: &mut FrameDataPrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
}

struct NoopRecorder;

impl PassRecorder for NoopRecorder {}

#[test]
fn frame_loop_presents_successive_frames_and_cleans_up() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    let dummy = graph
        .create_resource(
            ResourceDesc::new(
                "post.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let graphics = graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let transition = graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let post = graph
        .add_pass(
            PassDesc::new("post-color", PassKind::Graphics)
                .never_merge()
                .write_with(
                    dummy,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[graphics, transition, post]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let swapchain_desc = SwapchainDesc::new(SurfaceHandle::INVALID)
        .with_format(TextureFormat::Rgba8Unorm)
        .with_image_count(2);
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9000, 64, 64),
        swapchain_desc,
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_millis(16),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        Some(DynamicResolutionConfig::default()),
    )
    .unwrap();
    let surface = presenter.surface();
    let swapchain = presenter.swapchain();
    let swapchain_images = device.swapchain_images(swapchain).unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    assert!(matches!(
        frame_loop.enable_gpu_timing(&device, 0),
        Err(FrameLoopError::InvalidTimingSlotCount(0))
    ));
    frame_loop.enable_gpu_timing(&device, 2).unwrap();
    assert!(frame_loop.is_gpu_timing_enabled());
    assert!(frame_loop.gpu_frame_timing().is_none());
    assert!(matches!(
        frame_loop.enable_gpu_timing(&device, 2),
        Err(FrameLoopError::TimingAlreadyEnabled)
    ));
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    let first = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::ZERO,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match first {
        FrameOutcome::Presented {
            frame,
            result,
            submissions,
            render_scale,
            plan,
            started_at,
        } => {
            assert_eq!(frame.image_index, 0);
            assert_eq!(result, PresentResult::Presented);
            assert_eq!(submissions, 1);
            assert_eq!(render_scale, Some(1.0));
            assert_eq!(plan.wait, Duration::ZERO);
            assert_eq!(started_at, Duration::ZERO);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    let timings = frame_loop
        .last_frame_timings()
        .expect("presented frame must expose CPU timing breakdown");
    assert_eq!(timings.missed_periods, 0);
    assert!(timings.total >= timings.execute);
    assert_eq!(frame_loop.pending_command_count(), 1);
    assert_eq!(frame_loop.presenter().pending_frame_completions().len(), 1);
    assert_eq!(frame_loop.presenter().prepared_frame(), None);

    let second = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(1),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match second {
        FrameOutcome::Presented {
            frame,
            result,
            submissions,
            ..
        } => {
            assert_eq!(frame.image_index, 1);
            assert_eq!(result, PresentResult::Presented);
            assert_eq!(submissions, 1);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert_eq!(frame_loop.pending_command_count(), 1);
    assert_eq!(frame_loop.presenter().pending_frame_completions().len(), 1);
    assert!(frame_loop.gpu_frame_timing().is_some());
    let passes = frame_loop
        .last_pass_timings()
        .expect("the published timing sample must include per-pass durations");
    assert_eq!(
        passes
            .iter()
            .map(|pass| pass.name.as_str())
            .collect::<Vec<_>>(),
        vec!["present-color", "present-transition", "post-color"]
    );
    assert_eq!(passes[0].kind, PassTimingKind::Graphics);
    assert_eq!(passes[1].kind, PassTimingKind::Transfer);
    assert_eq!(passes[2].kind, PassTimingKind::Graphics);
    assert!(passes.iter().all(|pass| pass.duration > Duration::ZERO));

    let mut decision = None;
    for _ in 0..5 {
        decision = frame_loop
            .observe_frame_times(Duration::from_millis(100), Duration::from_millis(5))
            .unwrap();
    }
    let decision = decision.unwrap();
    assert!(decision.changed());
    assert!(decision.scale < 1.0);
    let scale = frame_loop.presenter().render_scale().unwrap();
    assert!(
        frame_loop
            .apply_render_scale(
                &device,
                &graph,
                ViewportExtent {
                    width: 64,
                    height: 64,
                },
            )
            .unwrap()
    );
    let expected_internal_width = ((64.0 * scale).round() as u32).max(1);
    let scaled_post_handle = frame_loop
        .driver()
        .cache()
        .resources()
        .get(dummy)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(
        device.texture_desc(scaled_post_handle).unwrap().width,
        expected_internal_width
    );
    let after_scale = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(2),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(after_scale, FrameOutcome::Presented { .. }));

    let old_view = frame_loop.driver().cache().texture_views()[0];
    device.invalidate_swapchain(swapchain).unwrap();
    let out_of_date = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(2),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(out_of_date, FrameOutcome::OutOfDate));
    assert!(frame_loop.presenter().needs_recreate());
    let recreated = frame_loop.recreate(&device, &mut pass_recorder).unwrap();
    assert_eq!((recreated.width, recreated.height), (64, 64));
    assert!(device.texture_view_desc(old_view).is_err());
    let after_recreate = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(3),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match after_recreate {
        FrameOutcome::Presented { frame, result, .. } => {
            assert_eq!(frame.image_index, 0);
            assert_eq!(result, PresentResult::Presented);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    let old_post_handle = frame_loop
        .driver()
        .cache()
        .resources()
        .get(dummy)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(
        device.texture_desc(old_post_handle).unwrap().width,
        expected_internal_width
    );
    let resolution_32 = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    assert!(
        frame_loop
            .set_resolution(&device, &graph, &resolution_32)
            .unwrap()
    );
    assert!(device.texture_desc(old_post_handle).is_err());
    let new_post_handle = frame_loop
        .driver()
        .cache()
        .resources()
        .get(dummy)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(device.texture_desc(new_post_handle).unwrap().width, 32);
    let after_resolution = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(4),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(after_resolution, FrameOutcome::Presented { .. }));

    assert!(frame_loop.poll_gpu_timing(&device).unwrap().is_some());
    assert_eq!(frame_loop.pending_command_count(), 0);
    frame_loop.disable_gpu_timing(&device).unwrap();
    assert!(!frame_loop.is_gpu_timing_enabled());
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
    assert!(device.surface_desc(surface).is_err());
    assert!(device.swapchain_info(swapchain).is_err());
    for image in swapchain_images {
        assert!(device.texture_desc(image).is_err());
    }
}

struct RecordingWaiter {
    calls: Vec<(FramePlan, Duration)>,
}

impl FrameWait for RecordingWaiter {
    fn wait_until(&mut self, plan: FramePlan, now: Duration) -> Duration {
        self.calls.push((plan, now));
        plan.scheduled_at
    }
}

#[test]
fn frame_loop_invokes_host_wait_for_paced_frames() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let refresh = Duration::from_micros(16_667);
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9100, 32, 32),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Bgra8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Vsync,
            refresh_interval: refresh,
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        None,
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    let mut waiter = RecordingWaiter { calls: Vec::new() };

    let first = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::ZERO,
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match first {
        FrameOutcome::Presented {
            plan, started_at, ..
        } => {
            assert_eq!(plan.wait, Duration::ZERO);
            assert_eq!(started_at, Duration::ZERO);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert!(waiter.calls.is_empty());

    let second = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::ZERO,
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match second {
        FrameOutcome::Presented {
            plan, started_at, ..
        } => {
            assert_eq!(plan.wait, refresh);
            assert_eq!(plan.scheduled_at, refresh);
            assert_eq!(started_at, refresh);
            assert_eq!(plan.missed_periods, 0);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert_eq!(waiter.calls.len(), 1);
    assert_eq!(waiter.calls[0].0.wait, refresh);
    assert_eq!(waiter.calls[0].1, Duration::ZERO);

    let late_now = Duration::from_micros(100_002);
    let late = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            late_now,
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match late {
        FrameOutcome::Presented {
            plan, started_at, ..
        } => {
            assert_eq!(plan.wait, Duration::ZERO);
            assert_eq!(plan.missed_periods, 4);
            assert_eq!(plan.late_by, Duration::from_micros(66_668));
            assert_eq!(started_at, late_now);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert_eq!(waiter.calls.len(), 1);

    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}

#[test]
fn frame_loop_platform_frame_wait_uses_platform_clock_and_wait_events() {
    use resonate_platform::{HeadlessPlatform, PlatformBackend};
    use resonate_render::frame_loop::PlatformFrameWait;

    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let refresh = Duration::from_micros(16_667);
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9200, 32, 32),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Bgra8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Vsync,
            refresh_interval: refresh,
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        None,
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    let platform = HeadlessPlatform::new();
    let mut waiter = PlatformFrameWait::new(&platform);
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;

    let first = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            waiter.now(),
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(first, FrameOutcome::Presented { .. }));
    assert_eq!(platform.mono_now().as_duration(), Duration::ZERO);

    let second = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            waiter.now(),
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match second {
        FrameOutcome::Presented {
            plan, started_at, ..
        } => {
            assert_eq!(plan.wait, refresh);
            assert_eq!(started_at, refresh);
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert_eq!(platform.mono_now().as_duration(), refresh);

    let third = frame_loop
        .render_frame_with_wait(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            waiter.now(),
            &mut waiter,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    match third {
        FrameOutcome::Presented {
            plan, started_at, ..
        } => {
            assert_eq!(plan.wait, refresh);
            assert_eq!(started_at, refresh.saturating_mul(2));
        }
        other => panic!("unexpected frame outcome {other:?}"),
    }
    assert_eq!(platform.mono_now().as_duration(), refresh.saturating_mul(2));
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}

#[test]
fn frame_loop_feeds_completed_gpu_timing_into_dynamic_resolution() {
    use resonate_render::presentation::ResolutionReason;

    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9300, 32, 32),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Bgra8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_millis(16),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        Some(DynamicResolutionConfig::default()),
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    frame_loop.enable_gpu_timing(&device, 2).unwrap();
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    let mut last_decision = None;
    for frame_index in 0..5 {
        let outcome = frame_loop
            .render_frame(
                &device,
                RenderQueues::new(graphics_queue),
                &graph,
                Duration::from_millis(frame_index),
                &mut data_recorder,
                &mut pass_recorder,
            )
            .unwrap();
        assert!(matches!(outcome, FrameOutcome::Presented { .. }));
        let decision = frame_loop
            .observe_gpu_timing(&device, Duration::from_millis(200))
            .unwrap()
            .expect("new timing sample must produce a resolution decision");
        if frame_index < 4 {
            assert_eq!(decision.reason, ResolutionReason::InsufficientSamples);
        }
        last_decision = Some(decision);
    }
    let decision = last_decision.unwrap();
    assert_eq!(decision.reason, ResolutionReason::CpuBound);
    assert_eq!(decision.scale, 1.0);
    assert!(!decision.changed());
    assert!(
        frame_loop
            .observe_gpu_timing(&device, Duration::from_millis(200))
            .unwrap()
            .is_none()
    );
    let outcome = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(5),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(outcome, FrameOutcome::Presented { .. }));
    let next = frame_loop
        .observe_gpu_timing(&device, Duration::from_millis(200))
        .unwrap()
        .expect("one new sample per completed timing frame");
    assert_eq!(next.reason, ResolutionReason::CpuBound);
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}

#[test]
fn frame_loop_falls_back_to_frame_intervals_without_gpu_timing() {
    use resonate_render::presentation::ResolutionReason;

    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9400, 32, 32),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Bgra8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_millis(16),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        Some(DynamicResolutionConfig {
            min_scale: 0.5,
            ..DynamicResolutionConfig::default()
        }),
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    let mut last_decision = None;
    for frame_index in 0..6 {
        let outcome = frame_loop
            .render_frame(
                &device,
                RenderQueues::new(graphics_queue),
                &graph,
                Duration::from_millis(frame_index),
                &mut data_recorder,
                &mut pass_recorder,
            )
            .unwrap();
        assert!(matches!(outcome, FrameOutcome::Presented { .. }));
        // No timestamp pool exists, so the controller must consume the measured
        // interval: 60 ms against a 16 ms target is a slow frame.
        let decision = frame_loop
            .observe_frame_feedback(
                &device,
                Duration::from_millis(5),
                Some(Duration::from_millis(60)),
            )
            .unwrap()
            .expect("interval feedback must produce a decision");
        last_decision = Some(decision);
    }
    let decision = last_decision.unwrap();
    assert_eq!(decision.reason, ResolutionReason::ScaleDown);
    assert!(decision.changed(), "{decision:?}");
    assert!(decision.scale < 1.0, "{decision:?}");
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}

#[test]
fn frame_loop_resize_and_resolve_rebuilds_viewport_scaled_resources() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    let dummy = graph
        .create_resource(
            ResourceDesc::new(
                "post.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("post-color", PassKind::Graphics)
                .never_merge()
                .write_with(
                    dummy,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9300, 64, 64),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Rgba8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_millis(16),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        None,
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    let first = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::ZERO,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(first, FrameOutcome::Presented { .. }));
    let old_dummy = frame_loop
        .driver()
        .cache()
        .resources()
        .get(dummy)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(device.texture_desc(old_dummy).unwrap().width, 64);

    let info = frame_loop
        .resize_and_resolve(&device, &graph, 48, 36, &mut pass_recorder)
        .unwrap();
    assert_eq!((info.width, info.height), (48, 36));
    assert!(device.texture_desc(old_dummy).is_err());
    let new_dummy = frame_loop
        .driver()
        .cache()
        .resources()
        .get(dummy)
        .unwrap()
        .as_texture()
        .unwrap();
    let desc = device.texture_desc(new_dummy).unwrap();
    assert_eq!((desc.width, desc.height), (48, 36));
    let frame = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(1),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(frame, FrameOutcome::Presented { .. }));
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}

#[test]
fn frame_loop_reports_out_of_date_when_swapchain_requires_recreation() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let present_resource = graph
        .create_resource(
            ResourceDesc::new(
                "PresentImage",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::Present),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-color", PassKind::Graphics)
                .write_with(
                    present_resource,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let presenter = Presenter::new(
        &device,
        graphics_queue,
        SurfaceDesc::new(0x9400, 64, 64),
        SwapchainDesc::new(SurfaceHandle::INVALID)
            .with_format(TextureFormat::Rgba8Unorm)
            .with_image_count(2),
        FramePacerConfig {
            mode: PacingMode::Immediate,
            refresh_interval: Duration::from_millis(16),
            target_frame_rate: None,
            max_frames_in_flight: 2,
        },
        None,
    )
    .unwrap();
    let mut frame_loop = RenderFrameLoop::new(
        &device,
        presenter,
        &graph,
        &plan,
        &resolution,
        BTreeMap::new(),
        present_resource,
    )
    .unwrap();
    let mut data_recorder = EmptyDataRecorder;
    let mut pass_recorder = NoopRecorder;
    frame_loop.presenter_mut().mark_needs_recreate();
    let outcome = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::ZERO,
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(outcome, FrameOutcome::OutOfDate));
    let info = frame_loop.recreate(&device, &mut pass_recorder).unwrap();
    assert_eq!((info.width, info.height), (64, 64));
    let next = frame_loop
        .render_frame(
            &device,
            RenderQueues::new(graphics_queue),
            &graph,
            Duration::from_millis(1),
            &mut data_recorder,
            &mut pass_recorder,
        )
        .unwrap();
    assert!(matches!(next, FrameOutcome::Presented { .. }));
    frame_loop.destroy(&device, &mut pass_recorder).unwrap();
}
