//! Deterministic event core: event types, buses, ports, connections, timers,
//! and observation hooks.

pub mod bus;
pub mod port;

use resonate_schemas::stable_type_id;
use thiserror::Error;

pub use bus::{
    BUILTIN_EVENT_PAYLOAD_SIZE, EventBus, EventRecord, EventType, EventTypeRegistry,
    FRAME_BEGIN_EVENT, FRAME_END_EVENT, TICK_EVENT,
};
pub use port::{
    ConnectionId, ConnectionSpec, DeliveryReport, DeliveryStatus, EventRouter, InspectedMessage,
    Inspector, InspectorId, OverflowPolicy, PortDesc, PortId, PortKind, PortMessage, PortStats,
    TimerDelivery, TimerId,
};

/// Errors returned by the event core.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EventError {
    #[error("event type '{name}' (0x{type_id:016x}) is already registered")]
    DuplicateEventType { type_id: u64, name: String },
    #[error("unknown event type 0x{type_id:016x}")]
    UnknownEventType { type_id: u64 },
    #[error("event payload size mismatch: expected {expected} bytes, got {actual}")]
    PayloadSizeMismatch { expected: u32, actual: usize },
    #[error("unknown port {0:?}")]
    UnknownPort(PortId),
    #[error("unknown connection {0:?}")]
    UnknownConnection(ConnectionId),
    #[error("port capacity must be non-zero")]
    InvalidPortCapacity,
    #[error("port {0:?} cannot send messages")]
    NotSender(PortId),
    #[error("port {0:?} cannot receive messages")]
    NotReceiver(PortId),
    #[error("connection must contain at least one sender and one receiver")]
    EmptyConnection,
    #[error("duplicate port {0:?} in connection")]
    DuplicatePort(PortId),
    #[error("self connection is not allowed")]
    SelfConnection,
    #[error("invalid role for port {port:?}: {reason}")]
    InvalidPortRole { port: PortId, reason: &'static str },
    #[error("connection handshake failed at port {port:?}: {reason}")]
    HandshakeMismatch { port: PortId, reason: String },
    #[error("port {port:?} payload size mismatch: expected {expected} bytes, got {actual}")]
    PortPayloadSizeMismatch {
        port: PortId,
        expected: u32,
        actual: usize,
    },
    #[error("timer target {0:?} is not a receiving port")]
    TimerPortNotReceiver(PortId),
    #[error("no active phase for same-phase event publishing")]
    NoActivePhase,
}

/// Stable identifier for an event type name.
pub fn event_type_id(qualified_name: &str) -> u64 {
    stable_type_id(qualified_name)
}
