use std::time::Duration;

use resonate_render::presentation::{
    FramePacer, FramePacerConfig, FramePacingError, FramePlan, FrameStartDecision, PacingMode,
};

fn expect_plan(decision: FrameStartDecision) -> FramePlan {
    match decision {
        FrameStartDecision::Start(plan) => plan,
        other => panic!("expected frame start, got {other:?}"),
    }
}

fn config(mode: PacingMode) -> FramePacerConfig {
    FramePacerConfig {
        mode,
        refresh_interval: Duration::from_millis(10),
        target_frame_rate: None,
        max_frames_in_flight: 2,
    }
}

#[test]
fn frame_pacer_validates_configuration_and_updates() {
    let mut pacer = FramePacer::new(config(PacingMode::Vsync)).unwrap();
    assert_eq!(pacer.effective_interval(), Duration::from_millis(10));
    assert!(matches!(
        FramePacer::new(FramePacerConfig {
            refresh_interval: Duration::ZERO,
            ..config(PacingMode::Vsync)
        }),
        Err(FramePacingError::InvalidRefreshInterval(_))
    ));
    assert!(matches!(
        FramePacer::new(FramePacerConfig {
            refresh_interval: Duration::from_secs(11),
            ..config(PacingMode::Vsync)
        }),
        Err(FramePacingError::InvalidRefreshInterval(_))
    ));
    for invalid_rate in [0.5, -10.0, f32::NAN, f32::INFINITY, 1001.0] {
        assert!(matches!(
            FramePacer::new(FramePacerConfig {
                target_frame_rate: Some(invalid_rate),
                ..config(PacingMode::Immediate)
            }),
            Err(FramePacingError::InvalidTargetFrameRate(_))
        ));
    }
    assert!(matches!(
        FramePacer::new(FramePacerConfig {
            max_frames_in_flight: 0,
            ..config(PacingMode::Vsync)
        }),
        Err(FramePacingError::InvalidMaxFramesInFlight)
    ));

    pacer
        .set_refresh_interval(Duration::from_millis(20))
        .unwrap();
    assert_eq!(pacer.effective_interval(), Duration::from_millis(20));
    assert!(pacer.set_refresh_interval(Duration::ZERO).is_err());
    pacer.set_target_frame_rate(Some(25.0)).unwrap();
    assert_eq!(pacer.effective_interval(), Duration::from_millis(40));
    assert!(pacer.set_target_frame_rate(Some(0.0)).is_err());
    assert!(pacer.set_max_frames_in_flight(0).is_err());
    pacer.set_max_frames_in_flight(3).unwrap();
    assert_eq!(pacer.config().max_frames_in_flight, 3);
}

#[test]
fn frame_pacer_aligns_vsync_starts_to_refresh_boundaries() {
    let mut pacer = FramePacer::new(config(PacingMode::Vsync)).unwrap();
    let first = expect_plan(pacer.begin_frame(Duration::ZERO));
    assert_eq!(first.wait, Duration::ZERO);
    assert_eq!(first.scheduled_at, Duration::ZERO);
    assert_eq!(first.missed_periods, 0);
    assert_eq!(first.in_flight, 1);
    pacer.on_frame_presented();

    let second = expect_plan(pacer.begin_frame(Duration::from_millis(4)));
    assert_eq!(second.wait, Duration::from_millis(6));
    assert_eq!(second.scheduled_at, Duration::from_millis(10));
    assert_eq!(second.missed_periods, 0);
    pacer.on_frame_presented();

    let on_time = expect_plan(pacer.begin_frame(Duration::from_millis(10)));
    assert_eq!(on_time.wait, Duration::from_millis(10));
    assert_eq!(on_time.scheduled_at, Duration::from_millis(20));
    assert_eq!(on_time.missed_periods, 0);
    pacer.on_frame_presented();

    let missed = expect_plan(pacer.begin_frame(Duration::from_millis(35)));
    assert_eq!(missed.late_by, Duration::from_millis(5));
    assert_eq!(missed.missed_periods, 1);
    assert_eq!(missed.wait, Duration::from_millis(5));
    assert_eq!(missed.scheduled_at, Duration::from_millis(40));
}

#[test]
fn frame_pacer_relaxed_late_frame_starts_immediately() {
    let mut pacer = FramePacer::new(config(PacingMode::VsyncRelaxed)).unwrap();
    let first = expect_plan(pacer.begin_frame(Duration::ZERO));
    assert_eq!(first.scheduled_at, Duration::ZERO);
    pacer.on_frame_presented();
    let missed = expect_plan(pacer.begin_frame(Duration::from_millis(25)));
    assert_eq!(missed.missed_periods, 2);
    assert_eq!(missed.late_by, Duration::from_millis(15));
    assert_eq!(missed.wait, Duration::ZERO);
    assert_eq!(missed.scheduled_at, Duration::from_millis(25));
    pacer.on_frame_presented();
    let next = expect_plan(pacer.begin_frame(Duration::from_millis(26)));
    assert_eq!(next.scheduled_at, Duration::from_millis(30));
    assert_eq!(next.wait, Duration::from_millis(4));
    assert_eq!(next.missed_periods, 0);
}

#[test]
fn frame_pacer_immediate_and_mailbox_honor_frame_rate_cap_and_in_flight_limit() {
    let capped = FramePacerConfig {
        mode: PacingMode::Immediate,
        refresh_interval: Duration::from_millis(10),
        target_frame_rate: Some(100.0),
        max_frames_in_flight: 2,
    };
    let mut pacer = FramePacer::new(capped).unwrap();
    let first = expect_plan(pacer.begin_frame(Duration::ZERO));
    assert_eq!(first.wait, Duration::ZERO);
    assert_eq!(first.scheduled_at, Duration::ZERO);
    pacer.on_frame_presented();
    let second = expect_plan(pacer.begin_frame(Duration::from_millis(4)));
    assert_eq!(second.wait, Duration::from_millis(6));
    assert_eq!(second.scheduled_at, Duration::from_millis(10));
    pacer.on_frame_presented();

    let late = expect_plan(pacer.begin_frame(Duration::from_millis(25)));
    assert_eq!(late.missed_periods, 1);
    assert_eq!(late.late_by, Duration::from_millis(5));
    assert_eq!(late.wait, Duration::ZERO);
    assert_eq!(late.scheduled_at, Duration::from_millis(25));
    pacer.on_frame_presented();
    let next = expect_plan(pacer.begin_frame(Duration::from_millis(26)));
    assert_eq!(next.wait, Duration::from_millis(9));
    assert_eq!(next.scheduled_at, Duration::from_millis(35));

    let unlimited = FramePacerConfig {
        mode: PacingMode::Mailbox,
        refresh_interval: Duration::from_millis(10),
        target_frame_rate: None,
        max_frames_in_flight: 2,
    };
    let mut pacer = FramePacer::new(unlimited).unwrap();
    assert_eq!(pacer.effective_interval(), Duration::ZERO);
    let first = expect_plan(pacer.begin_frame(Duration::from_millis(5)));
    assert_eq!(first.wait, Duration::ZERO);
    assert_eq!(first.scheduled_at, Duration::from_millis(5));
    assert_eq!(first.in_flight, 1);
    let second = expect_plan(pacer.begin_frame(Duration::from_millis(6)));
    assert_eq!(second.in_flight, 2);
    assert_eq!(
        pacer.begin_frame(Duration::from_millis(7)),
        FrameStartDecision::WaitForPresent {
            in_flight: 2,
            max_frames_in_flight: 2,
        }
    );
    pacer.on_frame_abandoned();
    let third = expect_plan(pacer.begin_frame(Duration::from_millis(8)));
    assert_eq!(third.in_flight, 2);
    pacer.on_frame_presented();
    assert_eq!(pacer.in_flight(), 1);
    pacer.on_frame_presented();
    assert_eq!(pacer.in_flight(), 0);
}

#[test]
fn frame_pacer_vsync_frame_rate_cap_aligns_to_refresh_multiples() {
    let capped = FramePacerConfig {
        mode: PacingMode::Vsync,
        refresh_interval: Duration::from_millis(10),
        target_frame_rate: Some(30.0),
        max_frames_in_flight: 1,
    };
    let mut pacer = FramePacer::new(capped).unwrap();
    let interval = pacer.effective_interval();
    assert!(interval.abs_diff(Duration::from_millis(40)) <= Duration::from_nanos(1));
    let first = expect_plan(pacer.begin_frame(Duration::ZERO));
    assert_eq!(first.wait, Duration::ZERO);
    pacer.on_frame_presented();
    let second = expect_plan(pacer.begin_frame(Duration::from_millis(1)));
    assert!(second.scheduled_at.abs_diff(Duration::from_millis(40)) <= Duration::from_nanos(1));
    assert!(second.wait.abs_diff(Duration::from_millis(39)) <= Duration::from_nanos(1));
}
