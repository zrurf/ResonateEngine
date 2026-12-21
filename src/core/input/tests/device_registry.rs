use resonate_input::{
    ActionContext, ActionDef, ActionId, ActionShape, Binding, ContextId, InputDeviceId,
    InputDeviceKind, InputError, InputSystem, PhysicalKey, PointerButton, PointerEnd, PointerId,
    RawInputEvent,
};

fn key(device: InputDeviceId, key: PhysicalKey, pressed: bool, repeat: bool) -> RawInputEvent {
    RawInputEvent::Key {
        device,
        key,
        pressed,
        repeat,
    }
}

#[test]
fn device_registry_allocates_unique_ids_and_unregister_cancels_device_state() {
    let mut input = InputSystem::new();
    input
        .add_context(ActionContext::new(
            ContextId(1),
            0,
            vec![
                ActionDef::new(
                    ActionId(1),
                    ActionShape::Bool,
                    vec![Binding::key(PhysicalKey::W)],
                ),
                ActionDef::new(
                    ActionId(2),
                    ActionShape::Bool,
                    vec![Binding::pointer_button(PointerButton::PRIMARY)],
                ),
            ],
        ))
        .unwrap();
    let keyboard = input.register_device(InputDeviceKind::Keyboard);
    let mouse = input.register_device_details(
        InputDeviceKind::Mouse,
        Some("Test Mouse".to_string()),
        Some("std.mouse".to_string()),
    );
    let gamepad = input.register_device(InputDeviceKind::Gamepad);
    assert_eq!(keyboard, InputDeviceId(1));
    assert_eq!(mouse, InputDeviceId(2));
    assert_eq!(gamepad, InputDeviceId(3));
    assert_eq!(input.device_registry().len(), 3);
    let mouse_info = input.device_registry().get(mouse).unwrap();
    assert_eq!(mouse_info.kind, InputDeviceKind::Mouse);
    assert_eq!(mouse_info.name.as_deref(), Some("Test Mouse"));
    assert_eq!(mouse_info.profile.as_deref(), Some("std.mouse"));
    assert_eq!(
        input.device_registry().get(gamepad).unwrap().kind,
        InputDeviceKind::Gamepad
    );
    assert_eq!(
        input
            .device_registry()
            .devices()
            .map(|device| device.id)
            .collect::<Vec<_>>(),
        vec![keyboard, mouse, gamepad]
    );

    input.handle_event(key(keyboard, PhysicalKey::W, true, false));
    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(7),
        device: mouse,
        position: [10.0, 20.0],
        delta: [1.0, 2.0],
    });
    input.handle_event(RawInputEvent::PointerButton {
        pointer: PointerId(7),
        device: mouse,
        button: PointerButton::PRIMARY,
        pressed: true,
    });
    let other_mouse = input.register_device(InputDeviceKind::Mouse);
    assert_eq!(other_mouse, InputDeviceId(4));
    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(7),
        device: other_mouse,
        position: [99.0, 99.0],
        delta: [5.0, 5.0],
    });
    let snapshot = input.advance_frame();
    let pointer = snapshot.pointers.get(&PointerId(7)).unwrap();
    assert_eq!(pointer.device, mouse);
    assert_eq!(pointer.position, [10.0, 20.0]);
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    assert!(snapshot.action(ActionId(2)).unwrap().active);

    assert_eq!(
        input.unregister_device(InputDeviceId(999)).unwrap_err(),
        InputError::UnknownDevice(InputDeviceId(999))
    );
    input.unregister_device(mouse).unwrap();
    assert!(input.device_registry().get(mouse).is_none());
    assert!(input.device_registry().is_retired(mouse));
    let snapshot = input.advance_frame();
    assert!(snapshot.pointers.is_empty());
    assert_eq!(
        snapshot.ended_pointers,
        vec![PointerEnd {
            pointer: PointerId(7),
            cancelled: true,
        }]
    );
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    let pointer_action = snapshot.action(ActionId(2)).unwrap();
    assert!(!pointer_action.active && pointer_action.just_released);

    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(8),
        device: mouse,
        position: [1.0, 1.0],
        delta: [0.0, 0.0],
    });
    input.handle_event(key(mouse, PhysicalKey::W, false, false));
    let snapshot = input.advance_frame();
    assert!(snapshot.pointers.is_empty());
    assert!(snapshot.action(ActionId(1)).unwrap().active);

    input.unregister_device(keyboard).unwrap();
    let snapshot = input.advance_frame();
    assert!(snapshot.pressed_keys.is_empty());
    assert!(snapshot.just_released_keys.contains(&PhysicalKey::W));
    let key_action = snapshot.action(ActionId(1)).unwrap();
    assert!(!key_action.active && key_action.just_released);

    let keyboard_again = input.register_device(InputDeviceKind::Keyboard);
    assert_eq!(keyboard_again, InputDeviceId(5));
    input.unregister_device(other_mouse).unwrap();
    input.unregister_device(gamepad).unwrap();
    input.unregister_device(keyboard_again).unwrap();
    assert!(input.device_registry().is_empty());
    assert!(input.device_registry().is_retired(keyboard));
    assert!(input.device_registry().is_retired(mouse));
}

#[test]
fn multiple_devices_holding_same_key_require_all_releases() {
    let mut input = InputSystem::new();
    input
        .add_context(ActionContext::new(
            ContextId(1),
            0,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::W)],
            )],
        ))
        .unwrap();
    let keyboard_one = input.register_device(InputDeviceKind::Keyboard);
    let keyboard_two = input.register_device(InputDeviceKind::Keyboard);
    input.handle_event(key(keyboard_one, PhysicalKey::W, true, false));
    input.handle_event(key(keyboard_two, PhysicalKey::W, true, false));
    let snapshot = input.advance_frame();
    assert!(snapshot.pressed_keys.contains(&PhysicalKey::W));
    assert!(snapshot.just_pressed_keys.contains(&PhysicalKey::W));
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    assert!(snapshot.action(ActionId(1)).unwrap().just_pressed);

    input.handle_event(key(keyboard_one, PhysicalKey::W, false, false));
    let snapshot = input.advance_frame();
    assert!(snapshot.pressed_keys.contains(&PhysicalKey::W));
    assert!(!snapshot.just_released_keys.contains(&PhysicalKey::W));
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    assert!(!snapshot.action(ActionId(1)).unwrap().just_released);

    input.handle_event(key(keyboard_two, PhysicalKey::W, false, false));
    let snapshot = input.advance_frame();
    assert!(snapshot.pressed_keys.is_empty());
    assert!(snapshot.just_released_keys.contains(&PhysicalKey::W));
    let action = snapshot.action(ActionId(1)).unwrap();
    assert!(!action.active && action.just_released);
}
