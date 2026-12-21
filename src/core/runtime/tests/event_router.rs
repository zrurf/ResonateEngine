use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use resonate_ecs::{Phase, SystemSpec, World};
use resonate_events::{
    ConnectionSpec, DeliveryStatus, EventRouter, OverflowPolicy, PortDesc, PortKind,
};
use resonate_runtime::{PhaseEvents, PhaseRouter, Session};

#[test]
fn session_event_router_delivers_tick_timers_and_exposes_phase_router() {
    let mut world = World::new();
    let router = Arc::new(Mutex::new(EventRouter::new()));
    let (send_port, receive_port, timer_port) = {
        let mut locked = router.lock();
        let send_port = locked
            .add_port(
                PortDesc::new(PortKind::Send, 77, "layout", 4, OverflowPolicy::Reject)
                    .with_payload_size(4),
            )
            .unwrap();
        let receive_port = locked
            .add_port(
                PortDesc::new(PortKind::Receive, 77, "layout", 4, OverflowPolicy::Reject)
                    .with_payload_size(4),
            )
            .unwrap();
        locked
            .connect(ConnectionSpec::Asymmetric {
                sends: vec![send_port],
                receives: vec![receive_port],
            })
            .unwrap();
        let timer_port = locked
            .add_port(
                PortDesc::new(PortKind::Receive, 78, "layout", 4, OverflowPolicy::Reject)
                    .with_payload_size(4),
            )
            .unwrap();
        (send_port, receive_port, timer_port)
    };

    let ext_seen = Arc::new(AtomicBool::new(false));
    let sent_reports = Arc::new(Mutex::new(Vec::new()));
    let timer_scheduled = Arc::new(AtomicBool::new(false));
    let ext_seen_fixed = Arc::new(AtomicBool::new(false));

    {
        let ext_seen = Arc::clone(&ext_seen);
        let sent_reports = Arc::clone(&sent_reports);
        world
            .add_system(
                SystemSpec::new("router.update", Phase::Update),
                move |context| {
                    let ports = context
                        .extension::<PhaseRouter>()
                        .expect("PhaseRouter extension missing");
                    assert!(context.extension::<PhaseEvents>().is_some());
                    ext_seen.store(true, Ordering::SeqCst);
                    let reports = ports
                        .send(send_port, 42u32.to_ne_bytes().to_vec(), context.tick_id())
                        .unwrap();
                    sent_reports.lock().extend(reports);
                },
            )
            .unwrap();
    }
    {
        let timer_scheduled = Arc::clone(&timer_scheduled);
        let ext_seen_fixed = Arc::clone(&ext_seen_fixed);
        world
            .add_system(
                SystemSpec::new("router.timer", Phase::FixedUpdate),
                move |context| {
                    let ports = context
                        .extension::<PhaseRouter>()
                        .expect("PhaseRouter extension missing");
                    ext_seen_fixed.store(true, Ordering::SeqCst);
                    if context.tick_id() == 0 {
                        ports
                            .schedule_tick(timer_port, 1, 7u32.to_ne_bytes().to_vec())
                            .unwrap();
                        timer_scheduled.store(true, Ordering::SeqCst);
                    }
                },
            )
            .unwrap();
    }

    let mut session = Session::new(world, Duration::from_millis(10))
        .unwrap()
        .with_event_router(Arc::clone(&router));
    let report = session
        .run_frame(Duration::from_millis(25), None, None)
        .unwrap();
    assert!(report.system_errors.is_empty());
    assert_eq!(report.ticks.len(), 2);
    assert!(ext_seen.load(Ordering::SeqCst));
    assert!(ext_seen_fixed.load(Ordering::SeqCst));
    assert!(timer_scheduled.load(Ordering::SeqCst));

    let reports = sent_reports.lock();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].receiver, receive_port);
    assert_eq!(reports[0].status, DeliveryStatus::Delivered);
    drop(reports);

    assert_eq!(report.timer_deliveries.len(), 1);
    assert_eq!(report.timer_deliveries[0].receiver, timer_port);
    assert_eq!(report.timer_deliveries[0].status, DeliveryStatus::Delivered);

    let messages = {
        let mut locked = router.lock();
        let mut messages = locked.receive(receive_port).unwrap();
        messages.extend(locked.receive(timer_port).unwrap());
        messages
    };
    assert_eq!(messages.len(), 2);
    let payloads: Vec<u32> = messages
        .iter()
        .map(|message| u32::from_ne_bytes(message.payload.as_ref().try_into().unwrap()))
        .collect();
    assert_eq!(payloads, vec![42, 7]);
    assert_eq!(
        messages.iter().map(|m| m.tick).collect::<Vec<_>>(),
        vec![1, 1]
    );
}
