use resonate_input::{
    FixedInputEdge, InputDeviceId, InputDeviceKind, InputError, InputRouteId, InputSystem,
    PhysicalKey, PointerButton, PointerCaptureChange, PointerCaptureReleaseReason, PointerEnd,
    PointerId, PointerKind, PointerStart, RawInputEvent,
};

fn begin(pointer: u32, device: InputDeviceId, position: [f32; 2]) -> RawInputEvent {
    RawInputEvent::PointerBegin {
        pointer: PointerId(pointer),
        device,
        position,
    }
}

#[test]
fn pointer_lifecycle_starts_updates_ends_and_tracks_fixed_edges() {
    let mut input = InputSystem::new();
    let mouse = input.register_device(InputDeviceKind::Mouse);
    let touch = input.register_device(InputDeviceKind::Touchscreen);

    input.handle_event(begin(1, mouse, [2.0, 3.0]));
    input.handle_event(begin(1, mouse, [4.0, 5.0]));
    let snapshot = input.advance_frame();
    assert_eq!(
        snapshot.started_pointers,
        vec![PointerStart {
            pointer: PointerId(1),
            device: mouse,
            kind: PointerKind::Mouse,
            position: [2.0, 3.0],
        }]
    );
    let pointer = snapshot.pointers.get(&PointerId(1)).unwrap();
    assert_eq!(pointer.kind, PointerKind::Mouse);
    assert_eq!(pointer.position, [4.0, 5.0]);
    assert_eq!(pointer.delta, [0.0, 0.0]);
    assert_eq!(snapshot.pointer_captures.get(&PointerId(1)), None);

    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(1),
        device: mouse,
        position: [10.0, 8.0],
        delta: [6.0, 3.0],
    });
    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(1),
        device: mouse,
        position: [f32::NAN, 8.0],
        delta: [1.0, 1.0],
    });
    let held = input.advance_frame();
    assert!(held.started_pointers.is_empty());
    let pointer = held.pointers.get(&PointerId(1)).unwrap();
    assert_eq!(pointer.position, [10.0, 8.0]);
    assert_eq!(pointer.delta, [6.0, 3.0]);

    input.handle_event(begin(2, touch, [0.5, 0.25]));
    let touch_snapshot = input.advance_frame();
    assert_eq!(
        touch_snapshot.started_pointers,
        vec![PointerStart {
            pointer: PointerId(2),
            device: touch,
            kind: PointerKind::Touch,
            position: [0.5, 0.25],
        }]
    );

    input.advance_fixed_step(0);
    input.handle_event(RawInputEvent::PointerButton {
        pointer: PointerId(99),
        device: InputDeviceId(1234),
        button: PointerButton::PRIMARY,
        pressed: true,
    });
    input.handle_event(RawInputEvent::PointerButton {
        pointer: PointerId(99),
        device: InputDeviceId(1234),
        button: PointerButton::PRIMARY,
        pressed: false,
    });
    let fixed = input.advance_fixed_step(1);
    assert_eq!(fixed.edges.len(), 3);
    assert_eq!(
        fixed.edges[0],
        FixedInputEdge::PointerBegin {
            pointer: PointerId(99),
            device: InputDeviceId(1234),
        }
    );
    assert_eq!(
        fixed.edges[1],
        FixedInputEdge::PointerButtonDown {
            pointer: PointerId(99),
            button: 0,
        }
    );
    assert_eq!(
        fixed.edges[2],
        FixedInputEdge::PointerButtonUp {
            pointer: PointerId(99),
            button: 0,
        }
    );
    let implicit = input.advance_frame();
    assert_eq!(
        implicit.started_pointers,
        vec![PointerStart {
            pointer: PointerId(99),
            device: InputDeviceId(1234),
            kind: PointerKind::Mouse,
            position: [0.0, 0.0],
        }]
    );
    assert_eq!(
        input
            .device_registry()
            .get(InputDeviceId(1234))
            .unwrap()
            .kind,
        InputDeviceKind::Mouse
    );

    input.handle_event(RawInputEvent::PointerEnd {
        pointer: PointerId(1),
        cancelled: false,
    });
    input.handle_event(RawInputEvent::PointerEnd {
        pointer: PointerId(1),
        cancelled: true,
    });
    let ended = input.advance_frame();
    assert!(!ended.pointers.contains_key(&PointerId(1)));
    assert_eq!(
        ended.ended_pointers,
        vec![PointerEnd {
            pointer: PointerId(1),
            cancelled: false,
        }]
    );
    assert!(ended.started_pointers.is_empty());
    input.handle_event(begin(1, mouse, [1.0, 1.0]));
    let restarted = input.advance_frame();
    assert_eq!(restarted.started_pointers.len(), 1);
    assert!(restarted.pointers.contains_key(&PointerId(1)));
}

#[test]
fn pointer_capture_acquires_transfers_releases_and_cleans_up() {
    let mut input = InputSystem::new();
    let mouse = input.register_device(InputDeviceKind::Mouse);
    input.handle_event(begin(1, mouse, [0.0, 0.0]));
    input.handle_event(begin(2, mouse, [1.0, 1.0]));
    assert_eq!(
        input.capture_pointer(PointerId(7), InputRouteId(10)),
        Err(InputError::UnknownPointer(PointerId(7)))
    );
    input
        .capture_pointer(PointerId(1), InputRouteId(10))
        .unwrap();
    input
        .capture_pointer(PointerId(1), InputRouteId(10))
        .unwrap();
    let acquired = input.advance_frame();
    assert_eq!(acquired.capture_owner(PointerId(1)), Some(InputRouteId(10)));
    assert_eq!(
        acquired.capture_changes,
        vec![PointerCaptureChange::Acquired {
            pointer: PointerId(1),
            owner: InputRouteId(10),
        }]
    );
    assert!(input.advance_frame().capture_changes.is_empty());

    input
        .capture_pointer(PointerId(1), InputRouteId(20))
        .unwrap();
    let transferred = input.advance_frame();
    assert_eq!(
        transferred.capture_changes,
        vec![PointerCaptureChange::Transferred {
            pointer: PointerId(1),
            from: InputRouteId(10),
            to: InputRouteId(20),
        }]
    );
    assert_eq!(
        transferred.capture_owner(PointerId(1)),
        Some(InputRouteId(20))
    );

    input
        .capture_pointer(PointerId(2), InputRouteId(20))
        .unwrap();
    assert_eq!(
        input.release_captures_for_owner(InputRouteId(20)),
        vec![PointerId(1), PointerId(2)]
    );
    assert_eq!(input.pointer_capture(PointerId(1)), None);
    let released = input.advance_frame();
    assert_eq!(
        released.capture_changes,
        vec![
            PointerCaptureChange::Acquired {
                pointer: PointerId(2),
                owner: InputRouteId(20),
            },
            PointerCaptureChange::Released {
                pointer: PointerId(1),
                owner: InputRouteId(20),
                reason: PointerCaptureReleaseReason::OwnerRemoved,
            },
            PointerCaptureChange::Released {
                pointer: PointerId(2),
                owner: InputRouteId(20),
                reason: PointerCaptureReleaseReason::OwnerRemoved,
            },
        ]
    );

    input
        .capture_pointer(PointerId(1), InputRouteId(30))
        .unwrap();
    assert_eq!(
        input.advance_frame().capture_changes,
        vec![PointerCaptureChange::Acquired {
            pointer: PointerId(1),
            owner: InputRouteId(30),
        }]
    );
    input.handle_event(RawInputEvent::PointerEnd {
        pointer: PointerId(1),
        cancelled: true,
    });
    let cancelled = input.advance_frame();
    assert_eq!(
        cancelled.capture_changes,
        vec![PointerCaptureChange::Released {
            pointer: PointerId(1),
            owner: InputRouteId(30),
            reason: PointerCaptureReleaseReason::PointerCancelled,
        }]
    );
    assert!(cancelled.ended_pointers[0].cancelled);

    input
        .capture_pointer(PointerId(2), InputRouteId(40))
        .unwrap();
    assert_eq!(input.advance_frame().capture_changes.len(), 1);
    input.release_pointer_capture(PointerId(2));
    let explicit = input.advance_frame();
    assert_eq!(
        explicit.capture_changes,
        vec![PointerCaptureChange::Released {
            pointer: PointerId(2),
            owner: InputRouteId(40),
            reason: PointerCaptureReleaseReason::Explicit,
        }]
    );

    input
        .capture_pointer(PointerId(2), InputRouteId(50))
        .unwrap();
    assert_eq!(input.advance_frame().capture_changes.len(), 1);
    input.handle_event(RawInputEvent::FocusLost);
    let focus_lost = input.advance_frame();
    assert!(focus_lost.pointer_captures.is_empty());
    assert_eq!(
        focus_lost.capture_changes,
        vec![PointerCaptureChange::Released {
            pointer: PointerId(2),
            owner: InputRouteId(50),
            reason: PointerCaptureReleaseReason::FocusLost,
        }]
    );

    input.handle_event(begin(3, mouse, [0.0, 0.0]));
    input
        .capture_pointer(PointerId(3), InputRouteId(60))
        .unwrap();
    assert_eq!(input.advance_frame().capture_changes.len(), 1);
    input.unregister_device(mouse).unwrap();
    let removed = input.advance_frame();
    assert_eq!(
        removed.capture_changes,
        vec![PointerCaptureChange::Released {
            pointer: PointerId(3),
            owner: InputRouteId(60),
            reason: PointerCaptureReleaseReason::DeviceRemoved,
        }]
    );
    assert!(
        removed
            .ended_pointers
            .iter()
            .any(|end| end.pointer == PointerId(3) && end.cancelled)
    );
}

#[test]
fn event_kind_validation_rejects_mismatched_device_sources() {
    let mut input = InputSystem::new();
    let keyboard = input.register_device(InputDeviceKind::Keyboard);
    let mouse = input.register_device(InputDeviceKind::Mouse);
    let gamepad = input.register_device(InputDeviceKind::Gamepad);

    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(1),
        device: keyboard,
        position: [1.0, 1.0],
        delta: [1.0, 1.0],
    });
    input.handle_event(RawInputEvent::Key {
        device: mouse,
        key: PhysicalKey::A,
        pressed: true,
        repeat: false,
    });
    input.handle_event(begin(2, gamepad, [0.0, 0.0]));
    input.handle_event(RawInputEvent::Key {
        device: gamepad,
        key: PhysicalKey::B,
        pressed: true,
        repeat: false,
    });
    let rejected = input.advance_frame();
    assert!(rejected.pointers.is_empty());
    assert!(rejected.pressed_keys.is_empty());

    input.handle_event(RawInputEvent::Key {
        device: keyboard,
        key: PhysicalKey::W,
        pressed: true,
        repeat: false,
    });
    input.handle_event(RawInputEvent::PointerButton {
        pointer: PointerId(3),
        device: mouse,
        button: PointerButton::PRIMARY,
        pressed: true,
    });
    let accepted = input.advance_frame();
    assert!(accepted.pressed_keys.contains(&PhysicalKey::W));
    assert_eq!(
        accepted.pointers.get(&PointerId(3)).unwrap().kind,
        PointerKind::Mouse
    );
    assert_eq!(accepted.pointers.get(&PointerId(3)).unwrap().device, mouse);
}

#[test]
fn primary_pointer_tracks_first_active_stream_per_kind() {
    let mut input = InputSystem::new();
    let mouse = input.register_device(InputDeviceKind::Mouse);
    let touch = input.register_device(InputDeviceKind::Touchscreen);
    input.handle_event(begin(7, mouse, [0.0, 0.0]));
    input.handle_event(begin(8, mouse, [1.0, 1.0]));
    input.handle_event(begin(9, touch, [2.0, 2.0]));
    let snapshot = input.advance_frame();
    assert_eq!(
        input.primary_pointer(PointerKind::Mouse),
        Some(PointerId(7))
    );
    assert_eq!(
        input.primary_pointer(PointerKind::Touch),
        Some(PointerId(9))
    );
    assert_eq!(
        snapshot.primary_pointers.get(&PointerKind::Mouse),
        Some(&PointerId(7))
    );
    assert_eq!(
        snapshot.primary_pointers.get(&PointerKind::Touch),
        Some(&PointerId(9))
    );
    assert!(input.primary_pointer(PointerKind::Pen).is_none());

    input.handle_event(RawInputEvent::PointerEnd {
        pointer: PointerId(7),
        cancelled: false,
    });
    let after_end = input.advance_frame();
    assert_eq!(
        input.primary_pointer(PointerKind::Mouse),
        Some(PointerId(8))
    );
    assert_eq!(
        after_end.primary_pointers.get(&PointerKind::Mouse),
        Some(&PointerId(8))
    );
    input.handle_event(RawInputEvent::PointerEnd {
        pointer: PointerId(9),
        cancelled: true,
    });
    let no_touch = input.advance_frame();
    assert!(input.primary_pointer(PointerKind::Touch).is_none());
    assert!(!no_touch.primary_pointers.contains_key(&PointerKind::Touch));
}
