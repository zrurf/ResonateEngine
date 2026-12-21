use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use resonate_diagnostics::{CounterKind, Diagnostics, DiagnosticsLevel, TracePhase, TraceValue};
use serde_json::Value;

fn fake_clock(start: u64) -> (Arc<AtomicU64>, Arc<dyn Fn() -> u64 + Send + Sync>) {
    let clock = Arc::new(AtomicU64::new(start));
    let reader = Arc::clone(&clock);
    let source: Arc<dyn Fn() -> u64 + Send + Sync> =
        Arc::new(move || reader.load(Ordering::SeqCst));
    (clock, source)
}

#[test]
fn channels_levels_and_ring_buffer_filter_and_drop_deterministically() {
    let (clock, source) = fake_clock(100);
    let diagnostics = Diagnostics::with_clock(4, source);
    let channel = diagnostics.register_channel("test.channel", DiagnosticsLevel::Default);
    let default_marker = diagnostics.register_marker(&channel, "span", DiagnosticsLevel::Default);
    let detail_marker = diagnostics.register_marker(&channel, "detail", DiagnosticsLevel::Detailed);

    {
        let _span = default_marker.span(&diagnostics);
        clock.store(110, Ordering::SeqCst);
    }
    let events = diagnostics.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].phase, TracePhase::Begin);
    assert_eq!(events[0].timestamp_ns, 100);
    assert_eq!(events[1].phase, TracePhase::End);
    assert_eq!(events[1].timestamp_ns, 110);
    assert_eq!(events[0].channel_id, channel.id());
    assert_eq!(events[0].marker_id, default_marker.id());

    diagnostics.instant(&detail_marker, TraceValue::None);
    assert_eq!(diagnostics.event_count(), 2);
    channel.set_max_level(DiagnosticsLevel::Detailed);
    diagnostics.instant(&detail_marker, TraceValue::None);
    assert_eq!(diagnostics.event_count(), 2);
    diagnostics.set_level(DiagnosticsLevel::Verbose);
    diagnostics.instant(&detail_marker, TraceValue::None);
    assert_eq!(diagnostics.event_count(), 3);

    diagnostics.set_level(DiagnosticsLevel::Off);
    for timestamp in 200..210 {
        clock.store(timestamp, Ordering::SeqCst);
        diagnostics.set_level(DiagnosticsLevel::Default);
        diagnostics.instant(&default_marker, TraceValue::I64(timestamp as i64));
        diagnostics.set_level(DiagnosticsLevel::Off);
    }
    assert_eq!(diagnostics.event_count(), 4);
    assert_eq!(diagnostics.dropped_events(), 9);
    let events = diagnostics.events();
    let timestamps: Vec<u64> = events.iter().map(|event| event.timestamp_ns).collect();
    assert_eq!(timestamps, vec![206, 207, 208, 209]);
}

#[test]
fn counters_flow_and_chrome_export_emit_open_trace_json() {
    let (clock, source) = fake_clock(0);
    let diagnostics = Diagnostics::with_clock(32, source);
    let channel = diagnostics.register_channel("test.trace", DiagnosticsLevel::Default);
    let marker = diagnostics.register_marker(&channel, "work", DiagnosticsLevel::Default);
    let counter = diagnostics.register_counter(&channel, "entities", CounterKind::Gauge);

    {
        let _span = marker.span(&diagnostics);
        clock.store(5_000, Ordering::SeqCst);
        counter.record(&diagnostics, 42.5);
        counter.add(&diagnostics, 2.5);
        let flow = diagnostics.flow(&marker).unwrap();
        assert_eq!(flow, 1);
    }
    assert_eq!(counter.value(), 45.0);
    assert_eq!(counter.kind(), CounterKind::Gauge);

    let exported = diagnostics.export_chrome_trace();
    let parsed: Value = serde_json::from_str(&exported).unwrap();
    let records = parsed.as_array().unwrap();
    assert!(!records.is_empty());
    let work_begin = records
        .iter()
        .find(|record| {
            record.get("name").and_then(Value::as_str) == Some("work")
                && record.get("ph").and_then(Value::as_str) == Some("B")
        })
        .expect("begin event exported");
    assert_eq!(
        work_begin.get("cat").and_then(Value::as_str),
        Some("test.trace")
    );
    assert_eq!(work_begin.get("ts").and_then(Value::as_f64), Some(0.0));
    let counter_event = records
        .iter()
        .rev()
        .find(|record| {
            record.get("name").and_then(Value::as_str) == Some("entities")
                && record.get("ph").and_then(Value::as_str) == Some("C")
        })
        .expect("counter event exported");
    assert_eq!(
        counter_event.pointer("/args/value").and_then(Value::as_f64),
        Some(45.0)
    );
}

#[test]
fn frame_budget_tracks_phases_and_target() {
    let (clock, source) = fake_clock(1_000);
    let diagnostics = Diagnostics::with_clock(16, source);
    diagnostics.set_frame_target(Some(Duration::from_millis(16)));
    let mut scope = diagnostics.begin_frame(3, 8_000_000);
    scope.record_phase(2, 5_000_000);
    scope.record_phase(2, 1_000_000);
    scope.record_phase(9, 7_000_000);
    clock.store(1_000 + 20_000_000, Ordering::SeqCst);
    let snapshot = scope.finish();
    assert_eq!(snapshot.frame_number, 3);
    assert_eq!(snapshot.target_frame_ns, 16_000_000);
    assert_eq!(snapshot.frame_duration_ns, 20_000_000);
    assert_eq!(snapshot.presentation_delta_ns, 8_000_000);
    assert_eq!(snapshot.phase_durations_ns, [0, 0, 6_000_000, 0, 0]);
    assert!(snapshot.over_budget);
    assert_eq!(diagnostics.last_frame_budget(), Some(snapshot));

    diagnostics.set_frame_target(None);
    let mut scope = diagnostics.begin_frame(4, 0);
    scope.record_phase(0, 2_000_000);
    clock.store(1_000 + 22_000_000, Ordering::SeqCst);
    let snapshot = scope.finish();
    assert_eq!(snapshot.target_frame_ns, 0);
    assert_eq!(snapshot.frame_duration_ns, 2_000_000);
    assert!(!snapshot.over_budget);
}
