//! Ports, connections, mailboxes, tick timers, and inspectors

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::EventError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InspectorId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortKind {
    Symmetric,
    Send,
    Receive,
}

impl PortKind {
    fn can_send(self) -> bool {
        matches!(self, Self::Symmetric | Self::Send)
    }

    fn can_receive(self) -> bool {
        matches!(self, Self::Symmetric | Self::Receive)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPolicy {
    DropOldest,
    DropNewest,
    Reject,
}

/// Declarative port configuration used at registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDesc {
    pub kind: PortKind,
    pub event_type: u64,
    pub layout_hash: String,
    pub capacity: usize,
    pub overflow: OverflowPolicy,
    pub payload_size: Option<u32>,
}

impl PortDesc {
    pub fn new(
        kind: PortKind,
        event_type: u64,
        layout_hash: impl Into<String>,
        capacity: usize,
        overflow: OverflowPolicy,
    ) -> Self {
        Self {
            kind,
            event_type,
            layout_hash: layout_hash.into(),
            capacity,
            overflow,
            payload_size: None,
        }
    }

    pub fn with_payload_size(mut self, size: u32) -> Self {
        self.payload_size = Some(size);
        self
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PortStats {
    pub delivered: u64,
    pub dropped_oldest: u64,
    pub dropped_newest: u64,
    pub rejected: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMessage {
    pub connection: Option<ConnectionId>,
    pub sender: Option<PortId>,
    pub event_type: u64,
    pub message_id: u64,
    pub tick: u64,
    pub payload: Arc<[u8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryStatus {
    Delivered,
    DroppedOldest,
    DroppedNewest,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryReport {
    pub connection: ConnectionId,
    pub receiver: PortId,
    pub status: DeliveryStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerDelivery {
    pub timer: TimerId,
    pub receiver: PortId,
    pub status: DeliveryStatus,
}

/// Observation record passed to connection/timer inspectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedMessage {
    pub connection: Option<ConnectionId>,
    pub sender: Option<PortId>,
    pub receiver: PortId,
    pub event_type: u64,
    pub message_id: u64,
    pub tick: u64,
    pub payload_len: usize,
    pub status: DeliveryStatus,
}

/// Receives observation records as messages pass through the router.
pub trait Inspector: Send + Sync {
    fn observe(&self, message: &InspectedMessage);
}

impl<F> Inspector for F
where
    F: Fn(&InspectedMessage) + Send + Sync,
{
    fn observe(&self, message: &InspectedMessage) {
        self(message);
    }
}

/// Supported connection topologies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionSpec {
    PointToPoint {
        a: PortId,
        b: PortId,
    },
    Asymmetric {
        sends: Vec<PortId>,
        receives: Vec<PortId>,
    },
    Multicast {
        ports: Vec<PortId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Connection {
    PointToPoint {
        a: PortId,
        b: PortId,
    },
    Asymmetric {
        sends: Vec<PortId>,
        receives: Vec<PortId>,
    },
    Multicast {
        ports: Vec<PortId>,
    },
}

impl Connection {
    fn from_spec(spec: ConnectionSpec) -> Self {
        match spec {
            ConnectionSpec::PointToPoint { a, b } => Self::PointToPoint { a, b },
            ConnectionSpec::Asymmetric { sends, receives } => Self::Asymmetric { sends, receives },
            ConnectionSpec::Multicast { ports } => Self::Multicast { ports },
        }
    }

    fn receivers(&self, from: PortId) -> Vec<PortId> {
        match self {
            Self::PointToPoint { a, b } => {
                if *a == from {
                    vec![*b]
                } else if *b == from {
                    vec![*a]
                } else {
                    Vec::new()
                }
            }
            Self::Asymmetric { sends, receives } => {
                if sends.contains(&from) {
                    receives.clone()
                } else {
                    Vec::new()
                }
            }
            Self::Multicast { ports } => {
                if ports.contains(&from) {
                    ports.iter().copied().filter(|port| *port != from).collect()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn endpoints(&self) -> Vec<PortId> {
        match self {
            Self::PointToPoint { a, b } => vec![*a, *b],
            Self::Asymmetric { sends, receives } => {
                sends.iter().chain(receives.iter()).copied().collect()
            }
            Self::Multicast { ports } => ports.clone(),
        }
    }
}

#[derive(Debug)]
struct Port {
    desc: PortDesc,
    mailbox: VecDeque<PortMessage>,
    stats: PortStats,
}

#[derive(Debug)]
struct TimerEntry {
    port: PortId,
    payload: Arc<[u8]>,
}

/// Event routing among ports, connections, and tick timers.
pub struct EventRouter {
    ports: BTreeMap<PortId, Port>,
    connections: BTreeMap<ConnectionId, Connection>,
    inspectors: BTreeMap<InspectorId, Box<dyn Inspector>>,
    next_port_id: u64,
    next_connection_id: u64,
    next_timer_id: u64,
    next_inspector_id: u64,
    next_message_id: u64,
    timers: BTreeMap<(u64, u64), TimerEntry>,
    current_tick: u64,
}

impl std::fmt::Debug for EventRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventRouter")
            .field("ports", &self.ports.len())
            .field("connections", &self.connections.len())
            .field("inspectors", &self.inspectors.len())
            .field("timers", &self.timers.len())
            .field("current_tick", &self.current_tick)
            .finish()
    }
}

impl Default for EventRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl EventRouter {
    pub fn new() -> Self {
        Self {
            ports: BTreeMap::new(),
            connections: BTreeMap::new(),
            inspectors: BTreeMap::new(),
            next_port_id: 1,
            next_connection_id: 1,
            next_timer_id: 1,
            next_inspector_id: 1,
            next_message_id: 1,
            timers: BTreeMap::new(),
            current_tick: 0,
        }
    }

    pub fn add_port(&mut self, desc: PortDesc) -> Result<PortId, EventError> {
        if desc.capacity == 0 {
            return Err(EventError::InvalidPortCapacity);
        }
        let id = PortId(self.next_port_id);
        self.next_port_id = self.next_port_id.saturating_add(1);
        self.ports.insert(
            id,
            Port {
                desc,
                mailbox: VecDeque::new(),
                stats: PortStats::default(),
            },
        );
        Ok(id)
    }

    pub fn port_kind(&self, port: PortId) -> Option<PortKind> {
        self.ports.get(&port).map(|entry| entry.desc.kind)
    }

    pub fn mailbox_len(&self, port: PortId) -> Result<usize, EventError> {
        self.ports
            .get(&port)
            .map(|entry| entry.mailbox.len())
            .ok_or(EventError::UnknownPort(port))
    }

    pub fn port_stats(&self, port: PortId) -> Result<PortStats, EventError> {
        self.ports
            .get(&port)
            .map(|entry| entry.stats)
            .ok_or(EventError::UnknownPort(port))
    }

    pub fn add_inspector(&mut self, inspector: impl Inspector + 'static) -> InspectorId {
        let id = InspectorId(self.next_inspector_id);
        self.next_inspector_id = self.next_inspector_id.saturating_add(1);
        self.inspectors.insert(id, Box::new(inspector));
        id
    }

    pub fn remove_inspector(&mut self, id: InspectorId) -> bool {
        self.inspectors.remove(&id).is_some()
    }

    fn require_port(&self, port: PortId) -> Result<&Port, EventError> {
        self.ports.get(&port).ok_or(EventError::UnknownPort(port))
    }

    fn check_handshake(&self, anchor: PortId, other: PortId) -> Result<(), EventError> {
        let anchor_port = self.require_port(anchor)?;
        let other_port = self.require_port(other)?;
        if anchor_port.desc.event_type != other_port.desc.event_type {
            return Err(EventError::HandshakeMismatch {
                port: other,
                reason: format!(
                    "event type 0x{:016x} does not match 0x{:016x}",
                    other_port.desc.event_type, anchor_port.desc.event_type
                ),
            });
        }
        if anchor_port.desc.layout_hash != other_port.desc.layout_hash {
            return Err(EventError::HandshakeMismatch {
                port: other,
                reason: "event layout hash mismatch".to_string(),
            });
        }
        if anchor_port.desc.payload_size != other_port.desc.payload_size {
            return Err(EventError::HandshakeMismatch {
                port: other,
                reason: "event payload size mismatch".to_string(),
            });
        }
        Ok(())
    }

    fn check_unique(ports: &[PortId]) -> Result<(), EventError> {
        let mut seen = BTreeSet::new();
        for port in ports {
            if !seen.insert(*port) {
                return Err(EventError::DuplicatePort(*port));
            }
        }
        Ok(())
    }

    pub fn connect(&mut self, spec: ConnectionSpec) -> Result<ConnectionId, EventError> {
        let connection = Connection::from_spec(spec);
        let endpoints = connection.endpoints();
        Self::check_unique(&endpoints)?;
        match &connection {
            Connection::PointToPoint { a, b } => {
                if a == b {
                    return Err(EventError::SelfConnection);
                }
                for port_id in [a, b] {
                    let port = self.require_port(*port_id)?;
                    if port.desc.kind != PortKind::Symmetric {
                        return Err(EventError::InvalidPortRole {
                            port: *port_id,
                            reason: "point-to-point requires symmetric ports",
                        });
                    }
                }
                self.check_handshake(*a, *b)?;
            }
            Connection::Asymmetric { sends, receives } => {
                if sends.is_empty() || receives.is_empty() {
                    return Err(EventError::EmptyConnection);
                }
                for port_id in sends {
                    let port = self.require_port(*port_id)?;
                    if port.desc.kind != PortKind::Send {
                        return Err(EventError::InvalidPortRole {
                            port: *port_id,
                            reason: "asymmetric sender must be a send port",
                        });
                    }
                }
                for port_id in receives {
                    let port = self.require_port(*port_id)?;
                    if port.desc.kind != PortKind::Receive {
                        return Err(EventError::InvalidPortRole {
                            port: *port_id,
                            reason: "asymmetric receiver must be a receive port",
                        });
                    }
                }
                let anchor = sends[0];
                for port_id in sends.iter().skip(1).chain(receives.iter()) {
                    self.check_handshake(anchor, *port_id)?;
                }
            }
            Connection::Multicast { ports } => {
                if ports.len() < 2 {
                    return Err(EventError::EmptyConnection);
                }
                for port_id in ports {
                    let port = self.require_port(*port_id)?;
                    if port.desc.kind != PortKind::Symmetric {
                        return Err(EventError::InvalidPortRole {
                            port: *port_id,
                            reason: "multicast requires symmetric ports",
                        });
                    }
                }
                let anchor = ports[0];
                for port_id in ports.iter().skip(1) {
                    self.check_handshake(anchor, *port_id)?;
                }
            }
        }
        let id = ConnectionId(self.next_connection_id);
        self.next_connection_id = self.next_connection_id.saturating_add(1);
        self.connections.insert(id, connection);
        Ok(id)
    }

    pub fn disconnect(&mut self, id: ConnectionId) -> bool {
        let Some(connection) = self.connections.remove(&id) else {
            return false;
        };
        for port_id in connection.endpoints() {
            if let Some(port) = self.ports.get_mut(&port_id) {
                port.mailbox
                    .retain(|message| message.connection != Some(id));
            }
        }
        true
    }

    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    fn enqueue(&mut self, port: PortId, message: PortMessage) -> DeliveryStatus {
        let Some(entry) = self.ports.get_mut(&port) else {
            return DeliveryStatus::Rejected;
        };
        if entry.mailbox.len() >= entry.desc.capacity {
            match entry.desc.overflow {
                OverflowPolicy::DropOldest => {
                    entry.mailbox.pop_front();
                    entry.stats.dropped_oldest = entry.stats.dropped_oldest.saturating_add(1);
                    entry.mailbox.push_back(message);
                    entry.stats.delivered = entry.stats.delivered.saturating_add(1);
                    DeliveryStatus::DroppedOldest
                }
                OverflowPolicy::DropNewest => {
                    entry.stats.dropped_newest = entry.stats.dropped_newest.saturating_add(1);
                    DeliveryStatus::DroppedNewest
                }
                OverflowPolicy::Reject => {
                    entry.stats.rejected = entry.stats.rejected.saturating_add(1);
                    DeliveryStatus::Rejected
                }
            }
        } else {
            entry.mailbox.push_back(message);
            entry.stats.delivered = entry.stats.delivered.saturating_add(1);
            DeliveryStatus::Delivered
        }
    }

    fn observe(&self, message: &PortMessage, receiver: PortId, status: DeliveryStatus) {
        if self.inspectors.is_empty() {
            return;
        }
        let record = InspectedMessage {
            connection: message.connection,
            sender: message.sender,
            receiver,
            event_type: message.event_type,
            message_id: message.message_id,
            tick: message.tick,
            payload_len: message.payload.len(),
            status,
        };
        for inspector in self.inspectors.values() {
            inspector.observe(&record);
        }
    }

    /// Send a payload from a Send/Symmetric port to connected receivers.
    pub fn send(
        &mut self,
        from: PortId,
        payload: impl Into<Arc<[u8]>>,
        tick: u64,
    ) -> Result<Vec<DeliveryReport>, EventError> {
        let payload = payload.into();
        let desc = {
            let port = self.require_port(from)?;
            if !port.desc.kind.can_send() {
                return Err(EventError::NotSender(from));
            }
            if let Some(expected) = port.desc.payload_size
                && expected as usize != payload.len()
            {
                return Err(EventError::PortPayloadSizeMismatch {
                    port: from,
                    expected,
                    actual: payload.len(),
                });
            }
            (port.desc.event_type, port.desc.layout_hash.clone())
        };

        let mut deliveries = Vec::new();
        for (connection_id, connection) in &self.connections {
            for receiver in connection.receivers(from) {
                deliveries.push((*connection_id, receiver));
            }
        }
        if deliveries.is_empty() {
            return Ok(Vec::new());
        }
        let message_id = self.next_message_id;
        self.next_message_id = self.next_message_id.saturating_add(1);
        let mut reports = Vec::with_capacity(deliveries.len());
        for (connection_id, receiver) in deliveries {
            let message = PortMessage {
                connection: Some(connection_id),
                sender: Some(from),
                event_type: desc.0,
                message_id,
                tick,
                payload: payload.clone(),
            };
            let status = self.enqueue(receiver, message.clone());
            self.observe(&message, receiver, status);
            reports.push(DeliveryReport {
                connection: connection_id,
                receiver,
                status,
            });
        }
        Ok(reports)
    }

    /// Drain all queued messages from a Receive/Symmetric port.
    pub fn receive(&mut self, port: PortId) -> Result<Vec<PortMessage>, EventError> {
        let entry = self
            .ports
            .get_mut(&port)
            .ok_or(EventError::UnknownPort(port))?;
        if !entry.desc.kind.can_receive() {
            return Err(EventError::NotReceiver(port));
        }
        Ok(entry.mailbox.drain(..).collect())
    }

    /// Schedule a message to be delivered after `delay_ticks` ticks.
    pub fn schedule_tick(
        &mut self,
        port: PortId,
        delay_ticks: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<TimerId, EventError> {
        let payload = payload.into();
        let entry = self.ports.get(&port).ok_or(EventError::UnknownPort(port))?;
        if !entry.desc.kind.can_receive() {
            return Err(EventError::TimerPortNotReceiver(port));
        }
        if let Some(expected) = entry.desc.payload_size
            && expected as usize != payload.len()
        {
            return Err(EventError::PortPayloadSizeMismatch {
                port,
                expected,
                actual: payload.len(),
            });
        }
        let due = self.current_tick.saturating_add(delay_ticks);
        let timer_id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        self.timers
            .insert((due, timer_id), TimerEntry { port, payload });
        Ok(TimerId(timer_id))
    }

    pub fn cancel_timer(&mut self, timer: TimerId) -> bool {
        let key = self
            .timers
            .iter()
            .find(|(key, _)| key.1 == timer.0)
            .map(|(key, _)| *key);
        key.is_some_and(|key| self.timers.remove(&key).is_some())
    }

    pub fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Advance the tick clock, delivering all due timers in deterministic order.
    pub fn advance_tick(&mut self, tick: u64) -> Vec<TimerDelivery> {
        self.current_tick = tick;
        let due_keys: Vec<(u64, u64)> = self
            .timers
            .keys()
            .take_while(|(due, _)| *due <= tick)
            .copied()
            .collect();
        let mut deliveries = Vec::with_capacity(due_keys.len());
        for key in due_keys {
            let Some(entry) = self.timers.remove(&key) else {
                continue;
            };
            let message_id = self.next_message_id;
            self.next_message_id = self.next_message_id.saturating_add(1);
            let message = PortMessage {
                connection: None,
                sender: None,
                event_type: self
                    .ports
                    .get(&entry.port)
                    .map_or(0, |port| port.desc.event_type),
                message_id,
                tick,
                payload: entry.payload,
            };
            let status = self.enqueue(entry.port, message.clone());
            self.observe(&message, entry.port, status);
            deliveries.push(TimerDelivery {
                timer: TimerId(key.1),
                receiver: entry.port,
                status,
            });
        }
        deliveries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_validation_and_handshake() {
        let mut router = EventRouter::new();
        let send = router
            .add_port(PortDesc::new(
                PortKind::Send,
                7,
                "layout-a",
                4,
                OverflowPolicy::Reject,
            ))
            .unwrap();
        let receive = router
            .add_port(PortDesc::new(
                PortKind::Receive,
                7,
                "layout-a",
                4,
                OverflowPolicy::Reject,
            ))
            .unwrap();
        let receive_bad = router
            .add_port(PortDesc::new(
                PortKind::Receive,
                7,
                "layout-b",
                4,
                OverflowPolicy::Reject,
            ))
            .unwrap();
        assert!(matches!(
            router.connect(ConnectionSpec::PointToPoint {
                a: send,
                b: receive
            }),
            Err(EventError::InvalidPortRole { .. })
        ));
        assert!(matches!(
            router.connect(ConnectionSpec::Asymmetric {
                sends: vec![send],
                receives: vec![receive_bad],
            }),
            Err(EventError::HandshakeMismatch { .. })
        ));
        router
            .connect(ConnectionSpec::Asymmetric {
                sends: vec![send],
                receives: vec![receive],
            })
            .unwrap();
        assert_eq!(router.connection_count(), 1);
    }

    #[test]
    fn overflow_and_timers_work() {
        let mut router = EventRouter::new();
        let send = router
            .add_port(PortDesc::new(
                PortKind::Send,
                1,
                "layout",
                1,
                OverflowPolicy::Reject,
            ))
            .unwrap();
        let receive = router
            .add_port(PortDesc::new(
                PortKind::Receive,
                1,
                "layout",
                1,
                OverflowPolicy::DropOldest,
            ))
            .unwrap();
        router
            .connect(ConnectionSpec::Asymmetric {
                sends: vec![send],
                receives: vec![receive],
            })
            .unwrap();
        router.send(send, vec![1u8], 0).unwrap();
        let reports = router.send(send, vec![2u8], 0).unwrap();
        assert_eq!(reports[0].status, DeliveryStatus::DroppedOldest);
        let messages = router.receive(receive).unwrap();
        assert_eq!(messages[0].payload.as_ref(), &[2u8]);
        let timer = router.schedule_tick(receive, 2, vec![3u8]).unwrap();
        assert!(router.advance_tick(1).is_empty());
        assert!(router.advance_tick(2).len() == 1);
        assert!(!router.cancel_timer(timer));
    }
}
