//! Session event-router handle exposed to systems as a phase extension.

use parking_lot::Mutex;
use std::fmt;
use std::sync::Arc;

use resonate_events::{DeliveryReport, EventError, EventRouter, PortId, PortMessage, TimerId};

/// Shared handle to the session `EventRouter` for port/connection/timer use
/// inside systems. Systems obtain it through
/// `SystemContext::extension::<PhaseRouter>()`.
#[derive(Clone)]
pub struct PhaseRouter {
    router: Arc<Mutex<EventRouter>>,
}

impl fmt::Debug for PhaseRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhaseRouter").finish_non_exhaustive()
    }
}

impl PhaseRouter {
    pub fn new(router: Arc<Mutex<EventRouter>>) -> Self {
        Self { router }
    }

    pub fn handle(&self) -> Arc<Mutex<EventRouter>> {
        Arc::clone(&self.router)
    }

    /// Access the router under its lock for a short synchronous operation.
    pub fn with_router<R>(&self, action: impl FnOnce(&mut EventRouter) -> R) -> R {
        let mut router = self.router.lock();
        action(&mut router)
    }

    pub fn send(
        &self,
        from: PortId,
        payload: impl Into<Arc<[u8]>>,
        tick: u64,
    ) -> Result<Vec<DeliveryReport>, EventError> {
        self.with_router(|router| router.send(from, payload, tick))
    }

    pub fn receive(&self, port: PortId) -> Result<Vec<PortMessage>, EventError> {
        self.with_router(|router| router.receive(port))
    }

    pub fn schedule_tick(
        &self,
        port: PortId,
        delay_ticks: u64,
        payload: impl Into<Arc<[u8]>>,
    ) -> Result<TimerId, EventError> {
        self.with_router(|router| router.schedule_tick(port, delay_ticks, payload))
    }
}
