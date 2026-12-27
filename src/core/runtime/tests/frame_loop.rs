use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

use resonate_ecs::{ComponentValue, Phase, QueryFilter, ResourceDesc, SystemSpec, World};
use resonate_platform::HeadlessPlatform;
use resonate_runtime::Session;
use resonate_schemas::{ComponentType, TypeLayout, stable_type_id};

const MARKER: &str = "test.Marker";

fn marker_id() -> u64 {
    stable_type_id(MARKER)
}

fn setup_world(observed: Arc<Mutex<Vec<u64>>>) -> (World, u64) {
    let mut world = World::new();
    let marker = marker_id();
    world
        .register_component(ComponentType {
            type_id: marker,
            qualified_name: MARKER.to_string(),
            module: "test".to_string(),
            name: "Marker".to_string(),
            version: 1,
            derived: false,
            fields: Vec::new(),
            layout: TypeLayout { size: 4, align: 4 },
            layout_hash: "test.Marker.v1".to_string(),
            migrations: Vec::new(),
        })
        .unwrap();
    world
        .register_resource(ResourceDesc {
            type_id: stable_type_id("test.Counter"),
            qualified_name: "test.Counter".to_string(),
            version: 1,
            layout: TypeLayout { size: 8, align: 8 },
        })
        .unwrap();
    world
        .add_system(
            SystemSpec::new("fixed.spawn", Phase::FixedUpdate)
                .reads(marker)
                .main_thread(true),
            move |ctx| {
                let count = ctx
                    .query_entities(QueryFilter::new().with(marker))
                    .unwrap()
                    .len() as u64;
                observed.lock().push(count);
                ctx.commands()
                    .spawn([ComponentValue::new(marker, 7u32.to_ne_bytes())]);
            },
        )
        .unwrap();
    let counter = stable_type_id("test.Counter");
    world
        .add_system(
            SystemSpec::new("update.counter", Phase::Update)
                .writes_resource(counter)
                .main_thread(true),
            move |ctx| {
                let mut current = [0u8; 8];
                current.copy_from_slice(ctx.resource(counter).unwrap());
                let value = u64::from_ne_bytes(current).wrapping_add(1);
                ctx.write_resource(counter, &value.to_ne_bytes()).unwrap();
            },
        )
        .unwrap();
    (world, marker)
}

#[test]
fn frame_loop_commits_per_tick_and_runs_all_phases() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let (world, _marker) = setup_world(observed.clone());
    let counter = stable_type_id("test.Counter");
    let late_calls = Arc::new(Mutex::new(0u32));
    let render_calls = Arc::new(Mutex::new(0u32));
    let input_calls = Arc::new(Mutex::new(0u32));
    let mut session = Session::new(world, Duration::from_millis(100)).unwrap();
    {
        let calls = input_calls.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("input", Phase::Input).main_thread(true),
                move |_| *calls.lock() += 1,
            )
            .unwrap();
        let calls = late_calls.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("late", Phase::LateUpdate).main_thread(true),
                move |_| *calls.lock() += 1,
            )
            .unwrap();
        let calls = render_calls.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("render", Phase::RenderExtract).main_thread(true),
                move |_| *calls.lock() += 1,
            )
            .unwrap();
    }
    let platform = HeadlessPlatform::new();
    platform
        .inject_lifecycle(resonate_platform::AppLifecycle::Active)
        .unwrap();
    platform.inject_focus(true).unwrap();

    let report = session
        .run_frame(Duration::from_millis(250), Some(&platform), None)
        .unwrap();
    assert_eq!(report.frame_context.frame_number, 1);
    assert_eq!(report.ticks.len(), 2);
    assert_eq!(report.ticks[0].tick_id, 0);
    assert_eq!(report.ticks[1].tick_id, 1);
    assert!((report.frame_context.alpha - 0.5).abs() < 1e-6);
    assert_eq!(*observed.lock(), vec![0, 1]);
    assert_eq!(*input_calls.lock(), 1);
    assert_eq!(*late_calls.lock(), 1);
    assert_eq!(*render_calls.lock(), 1);
    assert_eq!(report.commits, 4);
    assert_eq!(report.changes.added_entities.len(), 2);
    assert_eq!(session.world().entity_count(), 2);
    assert_eq!(report.platform_events.len(), 2);
    assert!(report.system_errors.is_empty());
    assert!(report.command_errors.is_empty());
    assert!(report.changes.modified_resources.contains(&counter));
    let counter_bytes = session.world().resource_bytes(counter).unwrap();
    let value = u64::from_ne_bytes(counter_bytes.try_into().unwrap());
    assert_eq!(value, 1);

    let events = session.drain_events();
    let tick_events: Vec<_> = events
        .iter()
        .filter(|event| event.event_type == stable_type_id(resonate_events::TICK_EVENT))
        .map(|event| u64::from_le_bytes(event.payload[..8].try_into().unwrap()))
        .collect();
    assert_eq!(tick_events, vec![0, 1]);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == stable_type_id(resonate_events::FRAME_BEGIN_EVENT))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == stable_type_id(resonate_events::FRAME_END_EVENT))
            .count(),
        1
    );
}

#[test]
fn pause_skips_ticks_but_keeps_frame_phases_and_alpha() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let (world, _) = setup_world(observed.clone());
    let mut session = Session::new(world, Duration::from_millis(100)).unwrap();
    let late_calls = Arc::new(Mutex::new(0u32));
    {
        let calls = late_calls.clone();
        session
            .world_mut()
            .add_system(
                SystemSpec::new("late", Phase::LateUpdate).main_thread(true),
                move |_| *calls.lock() += 1,
            )
            .unwrap();
    }
    let _ = session
        .run_frame(Duration::from_millis(150), None, None)
        .unwrap();
    let alpha = session.clock().alpha();
    assert_eq!(*observed.lock(), vec![0]);
    session.clock_mut().set_paused(true);
    let report = session
        .run_frame(Duration::from_millis(250), None, None)
        .unwrap();
    assert!(report.ticks.is_empty());
    assert_eq!(report.commits, 2);
    assert_eq!(*observed.lock(), vec![0]);
    assert_eq!(session.clock().alpha(), alpha);
    assert_eq!(*late_calls.lock(), 2);
    assert_eq!(session.world().entity_count(), 1);

    session.clock_mut().set_paused(false);
    let report = session
        .run_frame(Duration::from_millis(100), None, None)
        .unwrap();
    assert_eq!(report.ticks.len(), 1);
    assert_eq!(*observed.lock(), vec![0, 1]);
}

#[test]
fn system_panics_are_reported_and_frame_continues() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let (world, marker) = setup_world(observed);
    let mut session = Session::new(world, Duration::from_millis(100)).unwrap();
    session
        .world_mut()
        .add_system(
            SystemSpec::new("panic", Phase::FixedUpdate)
                .reads(marker)
                .main_thread(true),
            move |ctx| {
                ctx.commands()
                    .spawn([ComponentValue::new(marker, 9u32.to_ne_bytes())]);
                panic!("boom");
            },
        )
        .unwrap();
    let report = session
        .run_frame(Duration::from_millis(100), None, None)
        .unwrap();
    assert_eq!(report.system_errors.len(), 1);
    assert_eq!(report.system_errors[0].system, "panic");
    assert_eq!(report.system_errors[0].message, "boom");
    assert_eq!(report.system_errors[0].frame_number, 1);
    assert_eq!(report.system_errors[0].status, None);
    assert_eq!(report.system_errors[0].block, None);
    assert!(report.frame_aborted);
    assert_eq!(report.commits, 3);
    // Commands queued before the panic are discarded with the failed system.
    assert_eq!(session.world().entity_count(), 1);
}

#[test]
fn render_extract_commands_wait_for_next_commit_point() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let (world, _) = setup_world(observed);
    let mut session = Session::new(world, Duration::from_millis(100)).unwrap();
    let marker = marker_id();
    let render_calls = Arc::new(Mutex::new(0u32));
    let calls = render_calls.clone();
    session
        .world_mut()
        .add_system(
            SystemSpec::new("render.extract", Phase::RenderExtract)
                .main_thread(true)
                .reads(marker),
            move |ctx| {
                *calls.lock() += 1;
                ctx.commands()
                    .spawn([ComponentValue::new(marker, 2u32.to_ne_bytes())]);
            },
        )
        .unwrap();
    session.clock_mut().set_paused(true);
    let report = session
        .run_frame(Duration::from_millis(100), None, None)
        .unwrap();
    assert_eq!(report.commits, 2);
    assert_eq!(session.world().entity_count(), 0);
    let report = session
        .run_frame(Duration::from_millis(100), None, None)
        .unwrap();
    assert_eq!(report.commits, 2);
    assert_eq!(session.world().entity_count(), 1);
    assert_eq!(report.changes.added_entities.len(), 1);
    let _ = session
        .run_frame(Duration::from_millis(100), None, None)
        .unwrap();
    assert_eq!(session.world().entity_count(), 2);
}
