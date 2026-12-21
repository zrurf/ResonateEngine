use std::time::Duration;

use resonate_diagnostics::TracePhase;
use resonate_ecs::World;
use resonate_runtime::{Diagnostics, Session};

#[test]
fn session_records_frame_and_phase_trace_with_budget_snapshot() {
    let diagnostics = Diagnostics::with_capacity(128);
    diagnostics.set_frame_target(Some(Duration::from_millis(16)));
    let mut session = Session::new(World::new(), Duration::from_millis(10))
        .unwrap()
        .with_diagnostics(diagnostics.clone());
    assert!(session.diagnostics().is_some());
    let report = session
        .run_frame(Duration::from_millis(25), None, None)
        .unwrap();
    let budget = report.frame_budget.expect("frame budget snapshot");
    assert_eq!(budget.frame_number, 1);
    assert_eq!(budget.presentation_delta_ns, 25_000_000);
    assert_eq!(budget.target_frame_ns, 16_000_000);
    assert_eq!(budget.over_budget, budget.frame_duration_ns > 16_000_000);
    assert_eq!(diagnostics.last_frame_budget(), Some(budget));

    let phases: Vec<TracePhase> = diagnostics
        .events()
        .iter()
        .map(|event| event.phase)
        .collect();
    let expected = vec![
        TracePhase::Begin,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::Begin,
        TracePhase::End,
        TracePhase::End,
    ];
    assert_eq!(phases, expected);
    assert_eq!(diagnostics.dropped_events(), 0);
}
