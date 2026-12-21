//! Same-phase event bridge exposed to systems as a phase extension

use parking_lot::Mutex;
use std::sync::Arc;

use resonate_ecs::SystemContext;
use resonate_events::{EventBus, EventError, EventRecord};
use thiserror::Error;

/// Errors from declared same-phase event access.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PhaseEventError {
    #[error("system did not declare event type 0x{event_type:016x} as emitted")]
    UndeclaredEmit { event_type: u64 },
    #[error("system did not declare event type 0x{event_type:016x} as consumed")]
    UndeclaredConsume { event_type: u64 },
    #[error(transparent)]
    Event(#[from] EventError),
}

/// Handle to the session event bus for same-phase publishing and reading.
///
/// Systems obtain it through `SystemContext::extension::<PhaseEvents>()` and
/// must declare matching `SystemSpec::emits`/`SystemSpec::consumes` entries.
#[derive(Debug, Clone)]
pub struct PhaseEvents {
    bus: Arc<Mutex<EventBus>>,
}

impl PhaseEvents {
    pub fn new(bus: Arc<Mutex<EventBus>>) -> Self {
        Self { bus }
    }

    /// Publish an event visible to consumers later in the current phase.
    pub fn publish(
        &self,
        context: &SystemContext,
        event_type: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<EventRecord, PhaseEventError> {
        if !context.can_emit_event(event_type) {
            return Err(PhaseEventError::UndeclaredEmit { event_type });
        }
        let mut bus = self.bus.lock();
        Ok(bus.publish_phase(context.system_id(), event_type, payload)?)
    }

    /// Read all events of `event_type` published earlier in the current phase.
    pub fn consume(
        &self,
        context: &SystemContext,
        event_type: u64,
    ) -> Result<Vec<EventRecord>, PhaseEventError> {
        if !context.can_consume_event(event_type) {
            return Err(PhaseEventError::UndeclaredConsume { event_type });
        }
        let bus = self.bus.lock();
        Ok(bus.phase_events(event_type))
    }
}
