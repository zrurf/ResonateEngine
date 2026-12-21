use resonate_input::{
    ActionContext, ActionDef, ActionId, ActionShape, ActionValue, Binding, ContextId,
    InputDeviceId, InputError, InputSystem, PhysicalKey, PointerButton, PointerId, RawInputEvent,
};

fn key(device: u64, key: PhysicalKey, pressed: bool, repeat: bool) -> RawInputEvent {
    RawInputEvent::Key {
        device: InputDeviceId(device),
        key,
        pressed,
        repeat,
    }
}

#[test]
fn bool_action_edges_hold_and_repeat_are_deterministic() {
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
    assert_eq!(input.frame_number(), 0);

    input.handle_event(key(1, PhysicalKey::W, true, false));
    let pressed = input.advance_frame();
    assert_eq!(pressed.frame, 1);
    assert!(pressed.pressed_keys.contains(&PhysicalKey::W));
    assert!(pressed.just_pressed_keys.contains(&PhysicalKey::W));
    let action = pressed.action(ActionId(1)).unwrap();
    assert_eq!(action.value, ActionValue::Bool(true));
    assert!(action.active && action.just_pressed && !action.just_released);

    let held = input.advance_frame();
    assert!(held.just_pressed_keys.is_empty());
    let action = held.action(ActionId(1)).unwrap();
    assert!(action.active && !action.just_pressed && !action.just_released);

    input.handle_event(key(1, PhysicalKey::W, true, true));
    let repeated = input.advance_frame();
    assert!(repeated.repeated_keys.contains(&PhysicalKey::W));
    assert!(repeated.just_pressed_keys.is_empty());
    let action = repeated.action(ActionId(1)).unwrap();
    assert!(action.active && !action.just_pressed);

    input.handle_event(key(1, PhysicalKey::W, false, false));
    let released = input.advance_frame();
    assert!(released.just_released_keys.contains(&PhysicalKey::W));
    let action = released.action(ActionId(1)).unwrap();
    assert_eq!(action.value, ActionValue::Bool(false));
    assert!(!action.active && !action.just_pressed && action.just_released);

    let after = input.advance_frame();
    let action = after.action(ActionId(1)).unwrap();
    assert!(!action.active && !action.just_released);
}

#[test]
fn axis_bindings_scale_invert_and_map_vector_components() {
    let mut input = InputSystem::new();
    input
        .add_context(ActionContext::new(
            ContextId(1),
            0,
            vec![
                ActionDef::new(
                    ActionId(1),
                    ActionShape::Axis1D,
                    vec![Binding::key_axis(PhysicalKey::A, PhysicalKey::D).with_scale(0.5)],
                ),
                ActionDef::new(
                    ActionId(2),
                    ActionShape::Axis2D,
                    vec![
                        Binding::key_axis(PhysicalKey::A, PhysicalKey::D).with_component(0),
                        Binding::key_axis(PhysicalKey::S, PhysicalKey::W).with_component(1),
                    ],
                ),
                ActionDef::new(
                    ActionId(3),
                    ActionShape::Axis1D,
                    vec![Binding::key(PhysicalKey::W).inverted().with_scale(2.0)],
                ),
            ],
        ))
        .unwrap();
    input.handle_event(key(1, PhysicalKey::A, true, false));
    input.handle_event(key(1, PhysicalKey::W, true, false));
    let snapshot = input.advance_frame();
    assert_eq!(
        snapshot.action(ActionId(1)).unwrap().value,
        ActionValue::Axis1(-0.5)
    );
    assert_eq!(
        snapshot.action(ActionId(2)).unwrap().value,
        ActionValue::Axis2([-1.0, 1.0])
    );
    assert!(snapshot.action(ActionId(2)).unwrap().active);
    assert_eq!(
        snapshot.action(ActionId(3)).unwrap().value,
        ActionValue::Axis1(-2.0)
    );

    input.handle_event(key(1, PhysicalKey::A, false, false));
    input.handle_event(key(1, PhysicalKey::W, false, false));
    input.handle_event(key(1, PhysicalKey::D, true, false));
    let snapshot = input.advance_frame();
    assert_eq!(
        snapshot.action(ActionId(1)).unwrap().value,
        ActionValue::Axis1(0.5)
    );
    assert_eq!(
        snapshot.action(ActionId(2)).unwrap().value,
        ActionValue::Axis2([1.0, 0.0])
    );
}

#[test]
fn higher_priority_context_consumes_controls_unless_pass_through() {
    let mut input = InputSystem::new();
    input
        .add_context(ActionContext::new(
            ContextId(1),
            10,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::SPACE)],
            )],
        ))
        .unwrap();
    input
        .add_context(ActionContext::new(
            ContextId(2),
            0,
            vec![ActionDef::new(
                ActionId(2),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::SPACE)],
            )],
        ))
        .unwrap();
    input.handle_event(key(1, PhysicalKey::SPACE, true, false));
    let snapshot = input.advance_frame();
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    assert!(!snapshot.action(ActionId(2)).unwrap().active);

    assert!(
        input
            .action_map_mut()
            .set_context_active(ContextId(1), false)
    );
    let snapshot = input.advance_frame();
    let high = snapshot.action(ActionId(1)).unwrap();
    assert!(!high.active && high.just_released);
    let low = snapshot.action(ActionId(2)).unwrap();
    assert!(low.active && low.just_pressed);

    let mut pass_through = InputSystem::new();
    pass_through
        .add_context(
            ActionContext::new(
                ContextId(1),
                10,
                vec![ActionDef::new(
                    ActionId(1),
                    ActionShape::Bool,
                    vec![Binding::key(PhysicalKey::SPACE)],
                )],
            )
            .pass_through(),
        )
        .unwrap();
    pass_through
        .add_context(ActionContext::new(
            ContextId(2),
            0,
            vec![ActionDef::new(
                ActionId(2),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::SPACE)],
            )],
        ))
        .unwrap();
    pass_through.handle_event(key(1, PhysicalKey::SPACE, true, false));
    let snapshot = pass_through.advance_frame();
    assert!(snapshot.action(ActionId(1)).unwrap().active);
    assert!(snapshot.action(ActionId(2)).unwrap().active);
}

#[test]
fn pointer_state_focus_loss_and_validation_errors() {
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
    input.handle_event(key(1, PhysicalKey::W, true, false));
    input.handle_event(RawInputEvent::PointerMove {
        pointer: PointerId(7),
        device: InputDeviceId(2),
        position: [10.0, 20.0],
        delta: [1.5, -2.0],
    });
    input.handle_event(RawInputEvent::PointerButton {
        pointer: PointerId(7),
        device: InputDeviceId(2),
        button: PointerButton::PRIMARY,
        pressed: true,
    });
    let snapshot = input.advance_frame();
    let pointer = snapshot.pointers.get(&PointerId(7)).unwrap();
    assert_eq!(pointer.position, [10.0, 20.0]);
    assert_eq!(pointer.delta, [1.5, -2.0]);
    assert!(pointer.has_button(PointerButton::PRIMARY));
    assert!(snapshot.action(ActionId(2)).unwrap().active);

    let next = input.advance_frame();
    assert_eq!(next.pointers.get(&PointerId(7)).unwrap().delta, [0.0, 0.0]);
    assert_eq!(
        next.pointers.get(&PointerId(7)).unwrap().position,
        [10.0, 20.0]
    );

    input.handle_event(RawInputEvent::FocusLost);
    let snapshot = input.advance_frame();
    assert!(snapshot.pressed_keys.is_empty());
    assert!(snapshot.just_released_keys.contains(&PhysicalKey::W));
    assert!(snapshot.pointers.is_empty());
    assert_eq!(snapshot.ended_pointers.len(), 1);
    assert!(snapshot.ended_pointers[0].cancelled);
    assert!(!snapshot.action(ActionId(1)).unwrap().active);
    assert!(!snapshot.action(ActionId(2)).unwrap().active);
    assert!(input.advance_frame().ended_pointers.is_empty());

    let mut invalid = InputSystem::new();
    invalid
        .add_context(ActionContext::new(ContextId(1), 0, Vec::new()))
        .unwrap();
    let duplicate = invalid
        .add_context(ActionContext::new(ContextId(1), 0, Vec::new()))
        .unwrap_err();
    assert_eq!(duplicate, InputError::DuplicateContext(ContextId(1)));
    invalid
        .add_context(ActionContext::new(
            ContextId(2),
            0,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::W).with_scale(f32::NAN)],
            )],
        ))
        .unwrap_err();
    invalid
        .add_context(ActionContext::new(
            ContextId(3),
            0,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::W).with_component(1)],
            )],
        ))
        .unwrap_err();
    invalid
        .add_context(ActionContext::new(
            ContextId(4),
            0,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Axis1D,
                vec![Binding::key_axis(PhysicalKey::A, PhysicalKey::A)],
            )],
        ))
        .unwrap_err();
    invalid
        .add_context(ActionContext::new(
            ContextId(5),
            0,
            vec![ActionDef::new(
                ActionId(1),
                ActionShape::Axis1D,
                vec![Binding::pointer_button(PointerButton(32))],
            )],
        ))
        .unwrap_err();
}

use resonate_input::{FixedInputEdge, InputDomain};

#[test]
fn fixed_domain_consumes_pending_transitions_once_and_preserves_taps() {
    let mut input = InputSystem::new();
    input
        .add_context(
            ActionContext::new(
                ContextId(10),
                0,
                vec![ActionDef::new(
                    ActionId(10),
                    ActionShape::Bool,
                    vec![Binding::key(PhysicalKey::SPACE)],
                )],
            )
            .in_domain(InputDomain::Fixed),
        )
        .unwrap();
    input.handle_event(key(1, PhysicalKey::SPACE, true, false));
    input.handle_event(key(1, PhysicalKey::SPACE, false, false));
    let frame = input.advance_frame();
    assert!(frame.action(ActionId(10)).is_none());
    assert!(frame.just_pressed_keys.contains(&PhysicalKey::SPACE));
    assert!(frame.just_released_keys.contains(&PhysicalKey::SPACE));

    let first = input.advance_fixed_step(7);
    assert_eq!(first.tick_id, 7);
    assert_eq!(
        first.edges,
        vec![
            FixedInputEdge::KeyDown(PhysicalKey::SPACE),
            FixedInputEdge::KeyUp(PhysicalKey::SPACE)
        ]
    );
    let action = first.action(ActionId(10)).unwrap();
    assert!(!action.active && action.just_pressed && action.just_released);

    let second = input.advance_fixed_step(8);
    assert!(second.edges.is_empty());
    let action = second.action(ActionId(10)).unwrap();
    assert!(!action.active && !action.just_pressed && !action.just_released);

    input.handle_event(key(1, PhysicalKey::SPACE, true, false));
    let frame = input.advance_frame();
    assert!(frame.just_pressed_keys.contains(&PhysicalKey::SPACE));
    let third = input.advance_fixed_step(9);
    let action = third.action(ActionId(10)).unwrap();
    assert!(action.active && action.just_pressed && !action.just_released);
    let fourth = input.advance_fixed_step(10);
    let action = fourth.action(ActionId(10)).unwrap();
    assert!(action.active && !action.just_pressed && !action.just_released);

    input.handle_event(key(1, PhysicalKey::SPACE, false, false));
    let _ = input.advance_frame();
    let fifth = input.advance_fixed_step(11);
    let action = fifth.action(ActionId(10)).unwrap();
    assert!(!action.active && !action.just_pressed && action.just_released);
}

#[test]
fn frame_domain_tap_edges_and_domain_isolation() {
    let mut input = InputSystem::new();
    input
        .add_context(ActionContext::new(
            ContextId(20),
            0,
            vec![ActionDef::new(
                ActionId(20),
                ActionShape::Bool,
                vec![Binding::key(PhysicalKey::ENTER)],
            )],
        ))
        .unwrap();
    input
        .add_context(
            ActionContext::new(
                ContextId(21),
                0,
                vec![ActionDef::new(
                    ActionId(21),
                    ActionShape::Bool,
                    vec![Binding::key(PhysicalKey::SPACE)],
                )],
            )
            .in_domain(InputDomain::Fixed),
        )
        .unwrap();
    input.handle_event(key(1, PhysicalKey::ENTER, true, false));
    input.handle_event(key(1, PhysicalKey::ENTER, false, false));
    input.handle_event(key(1, PhysicalKey::SPACE, true, false));
    let snapshot = input.advance_frame();
    let frame_action = snapshot.action(ActionId(20)).unwrap();
    assert!(!frame_action.active && frame_action.just_pressed && frame_action.just_released);
    assert!(snapshot.action(ActionId(21)).is_none());
    let next = input.advance_frame();
    let frame_action = next.action(ActionId(20)).unwrap();
    assert!(!frame_action.just_pressed && !frame_action.just_released);
    let fixed = input.advance_fixed_step(1);
    assert!(fixed.action(ActionId(20)).is_none());
    let fixed_action = fixed.action(ActionId(21)).unwrap();
    assert!(fixed_action.active && fixed_action.just_pressed);
}

#[test]
fn rinput_bind_without_action_reports_diagnostic() {
    let error = resonate_input::parse_input_document(
        "input.rinput",
        r#"<input version="1">
  <action id="player.jump" shape="bool"/>
  <context id="gameplay">
    <bind key="space"/>
  </context>
</input>"#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("action attribute"));
}
