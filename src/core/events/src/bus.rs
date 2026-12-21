//! Event type registry and deterministic source/delayed queues

use std::collections::BTreeMap;
use std::sync::Arc;

use resonate_schemas::stable_type_id;

use crate::EventError;

/// Built-in source event names.
pub const FRAME_BEGIN_EVENT: &str = "resonate.core.event.Frame.Begin";
pub const FRAME_END_EVENT: &str = "resonate.core.event.Frame.End";
pub const TICK_EVENT: &str = "resonate.core.event.Tick";
/// Frame/Tick built-in payloads are two little-endian u64 values.
pub const BUILTIN_EVENT_PAYLOAD_SIZE: u32 = 16;

/// Payload layout descriptor for an event type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventType {
    pub type_id: u64,
    pub name: String,
    pub layout_hash: String,
    pub size: Option<u32>,
}

impl EventType {
    pub fn new(name: impl Into<String>, layout_hash: impl Into<String>, size: Option<u32>) -> Self {
        let name = name.into();
        let type_id = stable_type_id(&name);
        Self {
            type_id,
            name,
            layout_hash: layout_hash.into(),
            size,
        }
    }
}

/// Registry of event type descriptors keyed by stable TypeId and name.
#[derive(Debug, Clone, Default)]
pub struct EventTypeRegistry {
    types: BTreeMap<u64, EventType>,
    names: BTreeMap<String, u64>,
}

impl EventTypeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, event_type: EventType) -> Result<(), EventError> {
        if self.types.contains_key(&event_type.type_id) || self.names.contains_key(&event_type.name)
        {
            return Err(EventError::DuplicateEventType {
                type_id: event_type.type_id,
                name: event_type.name,
            });
        }
        self.names
            .insert(event_type.name.clone(), event_type.type_id);
        self.types.insert(event_type.type_id, event_type);
        Ok(())
    }

    pub fn get(&self, type_id: u64) -> Option<&EventType> {
        self.types.get(&type_id)
    }

    pub fn by_name(&self, name: &str) -> Option<&EventType> {
        self.names
            .get(name)
            .and_then(|type_id| self.types.get(type_id))
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &EventType> {
        self.types.values()
    }
}

/// Immutable event record emitted into a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    pub event_type: u64,
    pub producer: u64,
    pub sequence: u64,
    pub payload: Arc<[u8]>,
}

/// Event type registry plus ready/delayed queues.
#[derive(Debug)]
pub struct EventBus {
    registry: EventTypeRegistry,
    next_sequence: BTreeMap<u64, u64>,
    ready: Vec<EventRecord>,
    delayed: Vec<EventRecord>,
    phase_events: Vec<EventRecord>,
    active_phase: Option<u32>,
}

impl EventBus {
    /// Create a bus with built-in frame and tick event types registered.
    pub fn new() -> Self {
        let mut registry = EventTypeRegistry::new();
        let builtins = [
            EventType::new(
                FRAME_BEGIN_EVENT,
                "resonate.core.event.FramePayload.v1",
                Some(BUILTIN_EVENT_PAYLOAD_SIZE),
            ),
            EventType::new(
                FRAME_END_EVENT,
                "resonate.core.event.FramePayload.v1",
                Some(BUILTIN_EVENT_PAYLOAD_SIZE),
            ),
            EventType::new(
                TICK_EVENT,
                "resonate.core.event.TickPayload.v1",
                Some(BUILTIN_EVENT_PAYLOAD_SIZE),
            ),
        ];
        for event_type in builtins {
            registry
                .register(event_type)
                .expect("built-in event types are unique");
        }
        Self {
            registry,
            next_sequence: BTreeMap::new(),
            ready: Vec::new(),
            delayed: Vec::new(),
            phase_events: Vec::new(),
            active_phase: None,
        }
    }

    pub fn registry(&self) -> &EventTypeRegistry {
        &self.registry
    }

    /// Register a project or module event type.
    pub fn register_event_type(&mut self, event_type: EventType) -> Result<(), EventError> {
        self.registry.register(event_type)
    }

    fn record(
        &mut self,
        producer: u64,
        event_type: u64,
        payload: Arc<[u8]>,
    ) -> Result<EventRecord, EventError> {
        let descriptor = self
            .registry
            .get(event_type)
            .ok_or(EventError::UnknownEventType {
                type_id: event_type,
            })?;
        if let Some(expected) = descriptor.size
            && expected as usize != payload.len()
        {
            return Err(EventError::PayloadSizeMismatch {
                expected,
                actual: payload.len(),
            });
        }
        let sequence = self.next_sequence.entry(producer).or_insert(0);
        let current = *sequence;
        *sequence = sequence.saturating_add(1);
        Ok(EventRecord {
            event_type,
            producer,
            sequence: current,
            payload,
        })
    }

    /// Publish an event visible to the next `drain_ready`.
    pub fn publish_immediate(
        &mut self,
        producer: u64,
        event_type: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<EventRecord, EventError> {
        let record = self.record(producer, event_type, payload.into())?;
        self.ready.push(record.clone());
        Ok(record)
    }

    /// Publish an event queued for the next commit point.
    pub fn publish_delayed(
        &mut self,
        producer: u64,
        event_type: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<EventRecord, EventError> {
        let record = self.record(producer, event_type, payload.into())?;
        self.delayed.push(record.clone());
        Ok(record)
    }

    /// Open a new same-phase delivery window and drop events from the
    /// previous phase.
    pub fn begin_phase(&mut self, phase: u32) {
        self.phase_events.clear();
        self.active_phase = Some(phase);
    }

    /// Close the active same-phase window and discard its events.
    pub fn end_phase(&mut self) -> usize {
        self.active_phase = None;
        let count = self.phase_events.len();
        self.phase_events.clear();
        count
    }

    pub fn active_phase(&self) -> Option<u32> {
        self.active_phase
    }

    /// Publish an event for consumers later in the active phase.
    ///
    /// The scheduler orders declared producers before consumers, so events
    /// stay visible for the whole phase instead of being consumed once.
    pub fn publish_phase(
        &mut self,
        producer: u64,
        event_type: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<EventRecord, EventError> {
        if self.active_phase.is_none() {
            return Err(EventError::NoActivePhase);
        }
        let record = self.record(producer, event_type, payload.into())?;
        self.phase_events.push(record.clone());
        Ok(record)
    }

    /// Events of `event_type` published during the active phase, in canonical
    /// `(event_type, producer, sequence)` order.
    pub fn phase_events(&self, event_type: u64) -> Vec<EventRecord> {
        let mut events: Vec<EventRecord> = self
            .phase_events
            .iter()
            .filter(|event| event.event_type == event_type)
            .cloned()
            .collect();
        events.sort_by(|a, b| {
            (a.event_type, a.producer, a.sequence).cmp(&(b.event_type, b.producer, b.sequence))
        });
        events
    }

    pub fn phase_event_count(&self) -> usize {
        self.phase_events.len()
    }

    /// Move delayed events into the ready queue at a commit point.
    pub fn commit_delayed(&mut self) -> usize {
        let count = self.delayed.len();
        if count > 0 {
            self.ready.append(&mut self.delayed);
        }
        count
    }

    /// Drain ready events in canonical `(event_type, producer, sequence)` order.
    pub fn drain_ready(&mut self) -> Vec<EventRecord> {
        let mut events = std::mem::take(&mut self.ready);
        events.sort_by(|a, b| {
            (a.event_type, a.producer, a.sequence).cmp(&(b.event_type, b.producer, b.sequence))
        });
        events
    }

    pub fn ready_len(&self) -> usize {
        self.ready.len()
    }

    pub fn delayed_len(&self) -> usize {
        self.delayed.len()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}
