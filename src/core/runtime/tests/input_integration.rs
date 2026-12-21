use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

use resonate_ecs::{Phase, SystemSpec, World};
use resonate_input::{
    ActionContext, ActionDef, ActionId, ActionShape, Binding, ContextId, InputDomain, PhysicalKey,
    PointerButton, PointerId,
};
use resonate_platform::HeadlessPlatform;
use resonate_runtime::{PhaseInput, Session};

fn jump_context() -> ActionContext {
    ActionContext::new(
        ContextId(1),
        0,
        vec![ActionDef::new(
            ActionId(1),
            ActionShape::Bool,
            vec![Binding::key(PhysicalKey::SPACE)],
        )],
    )
}

fn forward_context() -> ActionContext {
    ActionContext::new(
        ContextId(2),
        0,
        vec![ActionDef::new(
            ActionId(2),
            ActionShape::Bool,
            vec![Binding::key(PhysicalKey::W)],
        )],
    )
    .in_domain(InputDomain::Fixed)
}

fn fire_context() -> ActionContext {
    ActionContext::new(
        ContextId(3),
        0,
        vec![ActionDef::new(
            ActionId(3),
            ActionShape::Bool,
            vec![Binding::pointer_button(PointerButton::PRIMARY)],
        )],
    )
}

#[test]
fn platform_input_reaches_frame_and_fixed_domain_phases() {
    let mut session = Session::new(World::new(), Duration::from_millis(100)).unwrap();
    session.input_mut().add_context(jump_context()).unwrap();
    session.input_mut().add_context(forward_context()).unwrap();

    let frame_log = Arc::new(Mutex::new(Vec::new()));
    let fixed_log = Arc::new(Mutex::new(Vec::new()));

    {
        let log = frame_log.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("update.input", Phase::Update).main_thread(true),
                move |ctx| {
                    let input = ctx.extension::<PhaseInput>().expect("phase input");
                    assert!(input.fixed().is_none());
                    let frame = input.frame().expect("frame snapshot");
                    let action = frame.action(ActionId(1)).expect("jump action");
                    log.lock().push((
                        frame.frame,
                        action.active,
                        action.just_pressed,
                        action.just_released,
                    ));
                },
            )
            .unwrap();
        let log = fixed_log.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("fixed.input", Phase::FixedUpdate).main_thread(true),
                move |ctx| {
                    let input = ctx.extension::<PhaseInput>().expect("phase input");
                    assert!(input.frame().is_none());
                    let fixed = input.fixed().expect("fixed snapshot");
                    let action = fixed.action(ActionId(2)).expect("forward action");
                    log.lock().push((
                        fixed.tick_id,
                        action.active,
                        action.just_pressed,
                        action.just_released,
                    ));
                },
            )
            .unwrap();
    }

    let platform = HeadlessPlatform::new();
    platform.inject_key(0x39, 0x20, false, true, false).unwrap();
    platform.inject_key(0x11, 0x57, false, true, false).unwrap();

    let report = session
        .run_frame(Duration::from_millis(50), Some(&platform), None)
        .unwrap();
    assert!(report.ticks.is_empty());
    assert!(report.fixed_input_snapshots.is_empty());
    assert!(session.last_fixed_input_snapshot().is_none());
    let frame_snapshot = report.input_snapshot.as_ref().expect("frame snapshot");
    let jump = frame_snapshot.action(ActionId(1)).unwrap();
    assert!(jump.active && jump.just_pressed && !jump.just_released);
    assert!(frame_snapshot.action(ActionId(2)).is_none());
    assert_eq!(*frame_log.lock(), vec![(1, true, true, false)]);

    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert_eq!(report.ticks.len(), 1);
    assert_eq!(report.fixed_input_snapshots.len(), 1);
    let fixed_snapshot = &report.fixed_input_snapshots[0];
    let forward = fixed_snapshot.action(ActionId(2)).unwrap();
    assert!(forward.active && forward.just_pressed && !forward.just_released);
    assert_eq!(*fixed_log.lock(), vec![(0, true, true, false)]);
    assert_eq!(
        *frame_log.lock(),
        vec![(1, true, true, false), (2, true, false, false)]
    );
    assert!(session.last_fixed_input_snapshot().is_some());
    assert_eq!(session.last_input_snapshot().unwrap().frame, 2);
}

#[test]
fn fixed_edges_persist_until_a_tick_and_deliver_once() {
    let mut session = Session::new(World::new(), Duration::from_millis(100)).unwrap();
    session.input_mut().add_context(forward_context()).unwrap();
    let platform = HeadlessPlatform::new();

    platform.inject_key(0x11, 0x57, false, true, false).unwrap();
    let report = session
        .run_frame(Duration::ZERO, Some(&platform), None)
        .unwrap();
    assert!(report.ticks.is_empty());
    assert!(
        report
            .input_snapshot
            .as_ref()
            .unwrap()
            .pressed_keys
            .contains(&PhysicalKey::W)
    );

    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert_eq!(report.fixed_input_snapshots.len(), 1);
    let first = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(first.active && first.just_pressed && !first.just_released);

    platform
        .inject_key(0x11, 0x57, false, false, false)
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(200), Some(&platform), None)
        .unwrap();
    assert_eq!(report.fixed_input_snapshots.len(), 2);
    let release_tick = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(!release_tick.active && !release_tick.just_pressed && release_tick.just_released);
    let later_tick = report.fixed_input_snapshots[1].action(ActionId(2)).unwrap();
    assert!(!later_tick.active && !later_tick.just_pressed && !later_tick.just_released);

    platform.inject_key(0x11, 0x57, false, true, false).unwrap();
    platform
        .inject_key(0x11, 0x57, false, false, false)
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert_eq!(report.fixed_input_snapshots.len(), 1);
    let tap = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(!tap.active && tap.just_pressed && tap.just_released);
}

#[test]
fn pointer_deltas_buttons_and_focus_loss_are_bridged() {
    let mut session = Session::new(World::new(), Duration::from_millis(100)).unwrap();
    session.input_mut().add_context(fire_context()).unwrap();
    let platform = HeadlessPlatform::new();

    platform.inject_pointer_move(7, 3, 10.0, 20.0).unwrap();
    platform.inject_pointer_move(7, 3, 15.0, 23.5).unwrap();
    platform.inject_pointer_button(7, 3, 0, true).unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let snapshot = report.input_snapshot.as_ref().unwrap();
    let pointer = snapshot.pointers.get(&PointerId(7)).expect("pointer");
    assert_eq!(pointer.position, [15.0, 23.5]);
    assert_eq!(pointer.delta, [5.0, 3.5]);
    assert!(pointer.has_button(PointerButton::PRIMARY));
    let fire = snapshot.action(ActionId(3)).unwrap();
    assert!(fire.active && fire.just_pressed && !fire.just_released);

    platform.inject_pointer_move(7, 3, 30.0, 40.0).unwrap();
    platform.inject_focus(false).unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let snapshot = report.input_snapshot.as_ref().unwrap();
    assert!(snapshot.pointers.is_empty());
    assert_eq!(
        snapshot.ended_pointers,
        vec![resonate_input::PointerEnd {
            pointer: PointerId(7),
            cancelled: true,
        }]
    );
    let fire = snapshot.action(ActionId(3)).unwrap();
    assert!(!fire.active && !fire.just_pressed && fire.just_released);

    platform.inject_pointer_move(7, 3, 30.0, 40.0).unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let pointer = report
        .input_snapshot
        .as_ref()
        .unwrap()
        .pointers
        .get(&PointerId(7))
        .unwrap();
    assert_eq!(pointer.delta, [0.0, 0.0]);
}

#[test]
fn applying_input_document_emits_releases_for_removed_actions() {
    let mut session = Session::new(World::new(), Duration::from_millis(100)).unwrap();
    let document = resonate_input::parse_input_document(
        "input.rinput",
        r#"<input version="1">
  <action id="player.jump" shape="bool"/>
  <context id="gameplay" priority="5" domain="frame">
    <bind action="player.jump" key="space"/>
  </context>
</input>"#,
    )
    .unwrap();
    session.apply_input_document(&document);
    let jump = ActionId(resonate_schemas::stable_type_id("player.jump"));

    let platform = HeadlessPlatform::new();
    platform.inject_key(0x39, 0x20, false, true, false).unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let state = report
        .input_snapshot
        .as_ref()
        .unwrap()
        .action(jump)
        .unwrap();
    assert!(state.active && state.just_pressed);

    let replacement = resonate_input::parse_input_document(
        "input.rinput",
        r#"<input version="1">
  <action id="player.fire" shape="bool"/>
  <context id="gameplay" priority="5" domain="frame">
    <bind action="player.fire" key="enter"/>
  </context>
</input>"#,
    )
    .unwrap();
    session.apply_input_document(&replacement);
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let snapshot = report.input_snapshot.as_ref().unwrap();
    let released = snapshot.action(jump).unwrap();
    assert!(!released.active && !released.just_pressed && released.just_released);
    assert!(snapshot.pressed_keys.contains(&PhysicalKey::SPACE));
    assert_eq!(snapshot.pressed_keys.len(), 1);

    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let snapshot = report.input_snapshot.as_ref().unwrap();
    assert!(snapshot.action(jump).is_none());
}

#[test]
fn paused_frames_discard_fixed_transitions_and_resume_baseline() {
    let mut session = Session::new(World::new(), Duration::from_millis(100)).unwrap();
    session.input_mut().add_context(forward_context()).unwrap();
    let platform = HeadlessPlatform::new();

    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert_eq!(report.ticks.len(), 1);
    assert!(
        !report.fixed_input_snapshots[0]
            .action(ActionId(2))
            .unwrap()
            .active
    );

    session.clock_mut().set_paused(true);
    platform.inject_key(0x11, 0x57, false, true, false).unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert!(report.ticks.is_empty());
    assert!(report.fixed_input_snapshots.is_empty());
    assert!(
        report
            .input_snapshot
            .as_ref()
            .unwrap()
            .pressed_keys
            .contains(&PhysicalKey::W)
    );

    session.clock_mut().set_paused(false);
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert_eq!(report.ticks.len(), 1);
    let held = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(held.active);
    assert!(!held.just_pressed && !held.just_released);

    platform
        .inject_key(0x11, 0x57, false, false, false)
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let released = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(!released.active && !released.just_pressed && released.just_released);

    session.clock_mut().set_paused(true);
    platform.inject_key(0x11, 0x57, false, true, false).unwrap();
    platform
        .inject_key(0x11, 0x57, false, false, false)
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    assert!(report.ticks.is_empty());
    session.clock_mut().set_paused(false);
    let report = session
        .run_frame(Duration::from_millis(100), Some(&platform), None)
        .unwrap();
    let tap = report.fixed_input_snapshots[0].action(ActionId(2)).unwrap();
    assert!(!tap.active && !tap.just_pressed && !tap.just_released);
}
