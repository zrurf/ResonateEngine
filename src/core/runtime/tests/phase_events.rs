use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

use resonate_ecs::{Phase, SystemSpec, World};
use resonate_events::EventType;
use resonate_runtime::{PhaseEventError, PhaseEvents, Session};

const PHASE_EVENT_ID: u64 = 0x5EED_0001;

fn register_event(session: &mut Session) {
    session
        .events()
        .register_event_type(EventType {
            type_id: PHASE_EVENT_ID,
            name: "test.PhasePong".to_string(),
            layout_hash: "hash-PhasePong".to_string(),
            size: Some(4),
        })
        .unwrap();
}

#[test]
fn native_systems_publish_and_consume_same_phase_events() {
    let mut session = Session::new(World::new(), Duration::from_millis(10)).unwrap();
    register_event(&mut session);
    let observed = Arc::new(Mutex::new(Vec::<(u64, u64, i32)>::new()));
    let consumer_observed = Arc::clone(&observed);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("aaa.phase.consumer", Phase::Update).consumes(PHASE_EVENT_ID),
            move |ctx| {
                let events = ctx
                    .extension::<PhaseEvents>()
                    .expect("session installs PhaseEvents");
                let records = events.consume(ctx, PHASE_EVENT_ID).unwrap();
                let mut guard = consumer_observed.lock();
                for record in records {
                    let value = i32::from_ne_bytes(record.payload.as_ref().try_into().unwrap());
                    guard.push((record.producer, record.sequence, value));
                }
            },
        )
        .unwrap();
    let producer_id = session
        .world_mut()
        .add_system(
            SystemSpec::new("zzz.phase.producer", Phase::Update).emits(PHASE_EVENT_ID),
            |ctx| {
                let events = ctx
                    .extension::<PhaseEvents>()
                    .expect("session installs PhaseEvents");
                events
                    .publish(ctx, PHASE_EVENT_ID, 7i32.to_ne_bytes().to_vec())
                    .unwrap();
            },
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    assert_eq!(observed.lock().as_slice(), &[(producer_id, 0, 7)]);
    let drained: Vec<_> = session
        .drain_events()
        .into_iter()
        .filter(|event| event.event_type == PHASE_EVENT_ID)
        .collect();
    assert!(drained.is_empty());
}

#[test]
fn phase_event_access_requires_system_declarations() {
    let mut session = Session::new(World::new(), Duration::from_millis(10)).unwrap();
    register_event(&mut session);
    let errors = Arc::new(Mutex::new(Vec::<PhaseEventError>::new()));
    let publish_errors = Arc::clone(&errors);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("undeclared.emit", Phase::Update),
            move |ctx| {
                let events = ctx.extension::<PhaseEvents>().unwrap();
                let error = events
                    .publish(ctx, PHASE_EVENT_ID, 1i32.to_ne_bytes().to_vec())
                    .unwrap_err();
                publish_errors.lock().push(error);
            },
        )
        .unwrap();
    let consume_errors = Arc::clone(&errors);
    session
        .world_mut()
        .add_system(
            SystemSpec::new("undeclared.consume", Phase::Update),
            move |ctx| {
                let events = ctx.extension::<PhaseEvents>().unwrap();
                let error = events.consume(ctx, PHASE_EVENT_ID).unwrap_err();
                consume_errors.lock().push(error);
            },
        )
        .unwrap();
    let report = session.run_frame(Duration::ZERO, None, None).unwrap();
    assert!(report.system_errors.is_empty());
    let errors = errors.lock();
    assert!(errors.contains(&PhaseEventError::UndeclaredEmit {
        event_type: PHASE_EVENT_ID
    }));
    assert!(errors.contains(&PhaseEventError::UndeclaredConsume {
        event_type: PHASE_EVENT_ID
    }));
}
