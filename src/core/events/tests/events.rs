use std::sync::{Arc, Mutex};

use resonate_events::{
    ConnectionSpec, DeliveryStatus, EventBus, EventError, EventRouter, EventType,
    FRAME_BEGIN_EVENT, OverflowPolicy, PortDesc, PortKind, TICK_EVENT, event_type_id,
};

fn port_desc(kind: PortKind, capacity: usize, overflow: OverflowPolicy) -> PortDesc {
    PortDesc::new(
        kind,
        event_type_id("test.Message"),
        "layout.v1",
        capacity,
        overflow,
    )
    .with_payload_size(4)
}

fn payload(byte: u8) -> [u8; 4] {
    [byte, byte, byte, byte]
}

#[test]
fn event_bus_validates_types_and_sorts_deterministically() {
    let mut bus = EventBus::new();
    assert!(
        bus.registry()
            .get(event_type_id(FRAME_BEGIN_EVENT))
            .is_some()
    );
    assert!(bus.registry().get(event_type_id(TICK_EVENT)).is_some());

    let event_type = EventType::new("test.Event", "layout.v1", Some(4));
    bus.register_event_type(event_type.clone()).unwrap();
    assert!(matches!(
        bus.register_event_type(event_type.clone()),
        Err(EventError::DuplicateEventType { .. })
    ));
    let id = event_type.type_id;

    assert!(matches!(
        bus.publish_delayed(1, id, vec![1u8, 2]),
        Err(EventError::PayloadSizeMismatch { .. })
    ));
    assert!(matches!(
        bus.publish_delayed(1, 0xdead_beef, payload(1)),
        Err(EventError::UnknownEventType { .. })
    ));

    let r0 = bus.publish_immediate(30, id, payload(1)).unwrap();
    let r1 = bus.publish_delayed(30, id, payload(2)).unwrap();
    let r2 = bus.publish_delayed(10, id, payload(3)).unwrap();
    let r3 = bus.publish_delayed(30, id, payload(4)).unwrap();
    assert_eq!(
        (r0.sequence, r1.sequence, r2.sequence, r3.sequence),
        (0, 1, 0, 2)
    );
    assert_eq!(bus.commit_delayed(), 3);
    let drained = bus.drain_ready();
    let producers: Vec<u64> = drained.iter().map(|event| event.producer).collect();
    let sequences: Vec<u64> = drained.iter().map(|event| event.sequence).collect();
    assert_eq!(producers, vec![10, 30, 30, 30]);
    assert_eq!(sequences, vec![0, 0, 1, 2]);
    assert!(drained.iter().all(|event| event.event_type == id));
}

#[test]
fn connection_handshake_validates_roles_and_shapes() {
    let mut router = EventRouter::new();
    let send_a = router
        .add_port(port_desc(PortKind::Send, 4, OverflowPolicy::Reject))
        .unwrap();
    let send_b = router
        .add_port(port_desc(PortKind::Send, 4, OverflowPolicy::Reject))
        .unwrap();
    let recv = router
        .add_port(port_desc(PortKind::Receive, 4, OverflowPolicy::Reject))
        .unwrap();
    let sym_a = router
        .add_port(port_desc(PortKind::Symmetric, 4, OverflowPolicy::Reject))
        .unwrap();
    let sym_b = router
        .add_port(port_desc(PortKind::Symmetric, 4, OverflowPolicy::Reject))
        .unwrap();
    assert_eq!(
        router.add_port(PortDesc::new(
            PortKind::Receive,
            1,
            "x",
            0,
            OverflowPolicy::Reject
        )),
        Err(EventError::InvalidPortCapacity)
    );
    assert_eq!(
        router.connect(ConnectionSpec::PointToPoint { a: send_a, b: recv }),
        Err(EventError::InvalidPortRole {
            port: send_a,
            reason: "point-to-point requires symmetric ports",
        })
    );
    assert_eq!(
        router.connect(ConnectionSpec::Asymmetric {
            sends: vec![sym_a],
            receives: vec![recv],
        }),
        Err(EventError::InvalidPortRole {
            port: sym_a,
            reason: "asymmetric sender must be a send port",
        })
    );
    assert_eq!(
        router.connect(ConnectionSpec::Asymmetric {
            sends: vec![send_a],
            receives: vec![],
        }),
        Err(EventError::EmptyConnection)
    );
    assert_eq!(
        router.connect(ConnectionSpec::PointToPoint { a: sym_a, b: sym_a }),
        Err(EventError::DuplicatePort(sym_a))
    );
    assert!(matches!(
        router.connect(ConnectionSpec::Asymmetric {
            sends: vec![send_a, send_a],
            receives: vec![recv],
        }),
        Err(EventError::DuplicatePort(_))
    ));

    let mismatch = router
        .add_port(PortDesc::new(
            PortKind::Receive,
            event_type_id("test.Message"),
            "layout.v2",
            4,
            OverflowPolicy::Reject,
        ))
        .unwrap();
    assert!(matches!(
        router.connect(ConnectionSpec::Asymmetric {
            sends: vec![send_b],
            receives: vec![mismatch],
        }),
        Err(EventError::HandshakeMismatch { .. })
    ));
    router
        .connect(ConnectionSpec::Asymmetric {
            sends: vec![send_a, send_b],
            receives: vec![recv],
        })
        .unwrap();
    router
        .connect(ConnectionSpec::PointToPoint { a: sym_a, b: sym_b })
        .unwrap();
    assert_eq!(router.connection_count(), 2);
}

#[test]
fn routes_topologies_and_observes_messages() {
    let mut router = EventRouter::new();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let sink = observed.clone();
    let inspector = router.add_inspector(move |message: &resonate_events::InspectedMessage| {
        sink.lock()
            .unwrap()
            .push((message.receiver, message.payload_len, message.status));
    });

    let p1 = router
        .add_port(port_desc(PortKind::Symmetric, 4, OverflowPolicy::Reject))
        .unwrap();
    let p2 = router
        .add_port(port_desc(PortKind::Symmetric, 4, OverflowPolicy::Reject))
        .unwrap();
    router
        .connect(ConnectionSpec::PointToPoint { a: p1, b: p2 })
        .unwrap();
    let reports = router.send(p1, payload(1), 7).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].receiver, p2);
    assert_eq!(reports[0].status, DeliveryStatus::Delivered);
    let messages = router.receive(p2).unwrap();
    assert_eq!(messages[0].payload.as_ref(), &payload(1));
    assert_eq!(messages[0].sender, Some(p1));
    assert_eq!(messages[0].tick, 7);
    assert!(messages[0].connection.is_some());
    router.send(p2, payload(2), 8).unwrap();
    assert_eq!(router.receive(p1).unwrap()[0].payload.as_ref(), &payload(2));

    let s1 = router
        .add_port(port_desc(PortKind::Send, 4, OverflowPolicy::Reject))
        .unwrap();
    let s2 = router
        .add_port(port_desc(PortKind::Send, 4, OverflowPolicy::Reject))
        .unwrap();
    let r1 = router
        .add_port(port_desc(PortKind::Receive, 8, OverflowPolicy::Reject))
        .unwrap();
    let r2 = router
        .add_port(port_desc(PortKind::Receive, 8, OverflowPolicy::Reject))
        .unwrap();
    let connection = router
        .connect(ConnectionSpec::Asymmetric {
            sends: vec![s1, s2],
            receives: vec![r1, r2],
        })
        .unwrap();
    let reports = router.send(s2, payload(3), 9).unwrap();
    assert_eq!(reports.len(), 2);
    assert!(reports.iter().all(|report| report.connection == connection));
    let r1_messages = router.receive(r1).unwrap();
    let r2_messages = router.receive(r2).unwrap();
    assert_eq!(r1_messages[0].payload.as_ref(), &payload(3));
    assert_eq!(r2_messages[0].payload.as_ref(), &payload(3));
    assert_eq!(r1_messages[0].message_id, r2_messages[0].message_id);

    let m1 = router
        .add_port(port_desc(PortKind::Symmetric, 8, OverflowPolicy::Reject))
        .unwrap();
    let m2 = router
        .add_port(port_desc(PortKind::Symmetric, 8, OverflowPolicy::Reject))
        .unwrap();
    let m3 = router
        .add_port(port_desc(PortKind::Symmetric, 8, OverflowPolicy::Reject))
        .unwrap();
    router
        .connect(ConnectionSpec::Multicast {
            ports: vec![m1, m2, m3],
        })
        .unwrap();
    router.send(m1, payload(4), 10).unwrap();
    assert_eq!(router.receive(m2).unwrap().len(), 1);
    assert_eq!(router.receive(m3).unwrap().len(), 1);
    assert!(router.receive(m1).unwrap().is_empty());

    assert_eq!(observed.lock().unwrap().len(), 6);
    assert!(router.remove_inspector(inspector));
    router.send(m1, payload(5), 11).unwrap();
    assert_eq!(observed.lock().unwrap().len(), 6);

    assert!(matches!(
        router.send(s1, vec![0u8; 3], 12),
        Err(EventError::PortPayloadSizeMismatch { .. })
    ));
    assert_eq!(router.receive(s1).unwrap_err(), EventError::NotReceiver(s1));
    assert_eq!(router.port_kind(m1), Some(PortKind::Symmetric));
}

#[test]
fn overflow_policies_and_disconnect_behave_deterministically() {
    let mut router = EventRouter::new();
    let send = router
        .add_port(port_desc(PortKind::Send, 1, OverflowPolicy::Reject))
        .unwrap();
    let oldest = router
        .add_port(port_desc(PortKind::Receive, 2, OverflowPolicy::DropOldest))
        .unwrap();
    let newest = router
        .add_port(port_desc(PortKind::Receive, 1, OverflowPolicy::DropNewest))
        .unwrap();
    let reject = router
        .add_port(port_desc(PortKind::Receive, 1, OverflowPolicy::Reject))
        .unwrap();
    let connection = router
        .connect(ConnectionSpec::Asymmetric {
            sends: vec![send],
            receives: vec![oldest, newest, reject],
        })
        .unwrap();

    let first = router.send(send, payload(1), 0).unwrap();
    assert!(
        first
            .iter()
            .all(|report| report.status == DeliveryStatus::Delivered)
    );
    let status = |reports: &[resonate_events::DeliveryReport], port| {
        reports
            .iter()
            .find(|report| report.receiver == port)
            .unwrap()
            .status
    };
    let second = router.send(send, payload(2), 0).unwrap();
    assert_eq!(status(&second, oldest), DeliveryStatus::Delivered);
    assert_eq!(status(&second, newest), DeliveryStatus::DroppedNewest);
    assert_eq!(status(&second, reject), DeliveryStatus::Rejected);
    let third = router.send(send, payload(3), 0).unwrap();
    assert_eq!(status(&third, oldest), DeliveryStatus::DroppedOldest);
    assert_eq!(status(&third, newest), DeliveryStatus::DroppedNewest);
    assert_eq!(status(&third, reject), DeliveryStatus::Rejected);
    let oldest_messages = router.receive(oldest).unwrap();
    assert_eq!(oldest_messages.len(), 2);
    assert_eq!(oldest_messages[0].payload.as_ref(), &payload(2));
    assert_eq!(oldest_messages[1].payload.as_ref(), &payload(3));
    assert_eq!(router.port_stats(oldest).unwrap().dropped_oldest, 1);
    assert_eq!(router.port_stats(newest).unwrap().dropped_newest, 2);
    assert_eq!(router.port_stats(reject).unwrap().rejected, 2);

    // Disconnect clears pending messages belonging to the connection from
    // every endpoint mailbox.
    router.send(send, payload(4), 1).unwrap();
    assert!(router.disconnect(connection));
    assert_eq!(router.mailbox_len(oldest).unwrap(), 0);
    assert_eq!(router.mailbox_len(newest).unwrap(), 0);
    assert_eq!(router.mailbox_len(reject).unwrap(), 0);
    assert!(router.send(send, payload(5), 2).unwrap().is_empty());
}

#[test]
fn tick_timers_are_ordered_and_cancellable() {
    let mut router = EventRouter::new();
    let receive = router
        .add_port(port_desc(PortKind::Receive, 8, OverflowPolicy::Reject))
        .unwrap();
    let a = router.schedule_tick(receive, 2, payload(1)).unwrap();
    let b = router.schedule_tick(receive, 2, payload(2)).unwrap();
    let c = router.schedule_tick(receive, 1, payload(3)).unwrap();
    let cancelled = router.schedule_tick(receive, 2, payload(4)).unwrap();
    assert!(router.cancel_timer(cancelled));
    assert!(!router.cancel_timer(cancelled));
    assert_eq!(router.timer_count(), 3);

    let due_one = router.advance_tick(1);
    assert_eq!(due_one.len(), 1);
    assert_eq!(due_one[0].timer, c);
    assert_eq!(due_one[0].receiver, receive);
    let due_two = router.advance_tick(2);
    assert_eq!(due_two.len(), 2);
    assert_eq!(due_two[0].timer, a);
    assert_eq!(due_two[1].timer, b);
    let messages = router.receive(receive).unwrap();
    let payloads: Vec<Vec<u8>> = messages
        .iter()
        .map(|message| message.payload.to_vec())
        .collect();
    assert_eq!(
        payloads,
        vec![
            payload(3).to_vec(),
            payload(1).to_vec(),
            payload(2).to_vec()
        ]
    );
    assert!(messages.iter().all(|message| message.connection.is_none()));
}

#[test]
fn event_bus_phase_channel_scopes_and_sorts_events() {
    let mut bus = EventBus::new();
    let event_type = EventType::new("test.PhaseEvent", "layout.v1", Some(4));
    let id = event_type.type_id;
    bus.register_event_type(event_type).unwrap();
    assert_eq!(
        bus.publish_phase(1, id, payload(1)),
        Err(EventError::NoActivePhase)
    );

    bus.begin_phase(2);
    assert_eq!(bus.active_phase(), Some(2));
    bus.publish_phase(30, id, payload(2)).unwrap();
    bus.publish_phase(10, id, payload(1)).unwrap();
    bus.publish_phase(30, id, payload(3)).unwrap();
    assert_eq!(bus.phase_event_count(), 3);
    assert_eq!(bus.ready_len(), 0);
    assert_eq!(bus.delayed_len(), 0);

    let events = bus.phase_events(id);
    let producers: Vec<u64> = events.iter().map(|event| event.producer).collect();
    let sequences: Vec<u64> = events.iter().map(|event| event.sequence).collect();
    assert_eq!(producers, vec![10, 30, 30]);
    assert_eq!(sequences, vec![0, 0, 1]);
    assert_eq!(events[0].payload.as_ref(), &payload(1));
    assert_eq!(events[2].payload.as_ref(), &payload(3));

    // Phase events are only visible in the active window and never enter the
    // commit-delayed or ready queues.
    bus.publish_delayed(10, id, payload(4)).unwrap();
    assert_eq!(bus.end_phase(), 3);
    assert_eq!(bus.phase_event_count(), 0);
    assert_eq!(bus.active_phase(), None);
    bus.begin_phase(3);
    assert!(bus.phase_events(id).is_empty());
    bus.commit_delayed();
    assert_eq!(bus.drain_ready().len(), 1);
}
