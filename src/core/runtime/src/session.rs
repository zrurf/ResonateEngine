//! Frame loop session connecting World, clock, events, and platform input

use parking_lot::{Mutex, MutexGuard};
use std::any::Any;
use std::sync::Arc;
use std::time::Duration;

use resonate_diagnostics::{
    Diagnostics, DiagnosticsLevel, FrameBudgetScope, FrameBudgetSnapshot, MarkerHandle,
};
use resonate_ecs::{
    ChangeSet, CommandBuffer, CommandError, Phase, SystemError, SystemExecutionInfo, World,
};
use resonate_events::{
    EventBus, EventRecord, EventRouter, FRAME_BEGIN_EVENT, FRAME_END_EVENT, TICK_EVENT,
    TimerDelivery,
};
use resonate_input::{FixedInputSnapshot, InputSnapshot, InputSystem};
use resonate_platform::{PlatformBackend, PlatformEvent};
use resonate_schemas::stable_type_id;
use resonate_task::TaskRuntime;

use crate::RuntimeError;
use crate::clock::{FrameContext, TickContext, WorldClock};
use crate::input_bridge::{PhaseInput, PlatformInputAdapter};
use crate::phase_events::PhaseEvents;
use crate::phase_router::PhaseRouter;

/// Aggregated frame output, change sets, and diagnostics.
#[derive(Debug, Clone, Default)]
pub struct FrameReport {
    pub frame_context: FrameContext,
    pub ticks: Vec<TickContext>,
    pub platform_events: Vec<PlatformEvent>,
    /// Frame-domain input snapshot produced for this frame.
    pub input_snapshot: Option<Arc<InputSnapshot>>,
    /// Fixed-domain input snapshots produced for each tick this frame.
    pub fixed_input_snapshots: Vec<Arc<FixedInputSnapshot>>,
    pub changes: ChangeSet,
    pub system_errors: Vec<SystemError>,
    /// True when a system panicked or reported a managed failure. The frame's
    /// partial writes may be visible, so hosts should treat it as not
    /// continuable rather than replaying or retrying it automatically.
    pub frame_aborted: bool,
    pub command_errors: Vec<CommandError>,
    pub commits: u32,
    pub events_committed: usize,
    /// Frame budget/timing snapshot when diagnostics is attached.
    pub frame_budget: Option<FrameBudgetSnapshot>,
    /// Tick timers delivered by the session event router this frame.
    pub timer_deliveries: Vec<TimerDelivery>,
}

#[derive(Clone)]
struct SessionDiagnostics {
    diagnostics: Diagnostics,
    frame_marker: MarkerHandle,
    phase_markers: [MarkerHandle; 5],
}

/// Runtime session binding one ECS World to a fixed-step clock and events.
pub struct Session {
    world: World,
    clock: WorldClock,
    events: Arc<Mutex<EventBus>>,
    router: Arc<Mutex<EventRouter>>,
    frame_number: u64,
    pending_buffers: Vec<CommandBuffer>,
    diagnostics: Option<SessionDiagnostics>,
    input: InputSystem,
    input_adapter: PlatformInputAdapter,
    last_input_snapshot: Option<Arc<InputSnapshot>>,
    last_fixed_input_snapshot: Option<Arc<FixedInputSnapshot>>,
    fixed_input_was_paused: bool,
    platform_event_budget: usize,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("world", &self.world)
            .field("clock", &self.clock)
            .field("events", &self.events)
            .field("router", &self.router)
            .field("frame_number", &self.frame_number)
            .field("pending_buffers", &self.pending_buffers.len())
            .field("diagnostics", &self.diagnostics.is_some())
            .field("input", &self.input)
            .finish()
    }
}

impl Session {
    pub fn new(world: World, fixed_dt: Duration) -> Result<Self, RuntimeError> {
        Ok(Self {
            world,
            clock: WorldClock::new(fixed_dt)?,
            events: Arc::new(Mutex::new(EventBus::new())),
            router: Arc::new(Mutex::new(EventRouter::new())),
            frame_number: 0,
            pending_buffers: Vec::new(),
            diagnostics: None,
            input: InputSystem::new(),
            input_adapter: PlatformInputAdapter::new(),
            last_input_snapshot: None,
            last_fixed_input_snapshot: None,
            fixed_input_was_paused: false,
            platform_event_budget: 4096,
        })
    }

    pub fn with_clock(world: World, clock: WorldClock) -> Self {
        Self {
            world,
            clock,
            events: Arc::new(Mutex::new(EventBus::new())),
            router: Arc::new(Mutex::new(EventRouter::new())),
            frame_number: 0,
            pending_buffers: Vec::new(),
            diagnostics: None,
            input: InputSystem::new(),
            input_adapter: PlatformInputAdapter::new(),
            last_input_snapshot: None,
            last_fixed_input_snapshot: None,
            fixed_input_was_paused: false,
            platform_event_budget: 4096,
        }
    }

    /// Attach a diagnostics service for runtime trace spans and frame budgets.
    pub fn attach_diagnostics(&mut self, diagnostics: Diagnostics) {
        let channel = diagnostics.register_channel("resonate.runtime", DiagnosticsLevel::Default);
        let frame_marker =
            diagnostics.register_marker(&channel, "runtime.frame", DiagnosticsLevel::Default);
        let phase_markers = Phase::ALL.map(|phase| {
            diagnostics.register_marker(
                &channel,
                &format!("runtime.phase.{}", phase.name()),
                DiagnosticsLevel::Default,
            )
        });
        self.diagnostics = Some(SessionDiagnostics {
            diagnostics,
            frame_marker,
            phase_markers,
        });
    }

    /// Attach diagnostics in builder style.
    pub fn with_diagnostics(mut self, diagnostics: Diagnostics) -> Self {
        self.attach_diagnostics(diagnostics);
        self
    }

    pub fn diagnostics(&self) -> Option<&Diagnostics> {
        self.diagnostics.as_ref().map(|diag| &diag.diagnostics)
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    pub fn clock(&self) -> &WorldClock {
        &self.clock
    }

    pub fn clock_mut(&mut self) -> &mut WorldClock {
        &mut self.clock
    }

    /// Shared event bus handle for systems/services that need to publish
    /// events at commit boundaries.
    pub fn event_bus(&self) -> Arc<Mutex<EventBus>> {
        Arc::clone(&self.events)
    }

    /// Shared event router handle for ports, connections, and tick timers.
    pub fn event_router(&self) -> Arc<Mutex<EventRouter>> {
        Arc::clone(&self.router)
    }

    /// Replace the session event router; existing handles keep the old router.
    pub fn with_event_router(mut self, router: Arc<Mutex<EventRouter>>) -> Self {
        self.router = router;
        self
    }

    pub fn events(&self) -> MutexGuard<'_, EventBus> {
        self.events.lock()
    }

    pub fn events_mut(&mut self) -> MutexGuard<'_, EventBus> {
        self.events.lock()
    }

    pub fn frame_number(&self) -> u64 {
        self.frame_number
    }

    /// Maximum platform events drained per frame; remaining events stay queued.
    pub fn with_platform_event_budget(mut self, budget: usize) -> Self {
        self.platform_event_budget = budget.max(1);
        self
    }

    /// Deterministic input core owned by this session.
    pub fn input(&self) -> &InputSystem {
        &self.input
    }

    /// Mutable input core for action contexts, bindings, and test injection.
    pub fn input_mut(&mut self) -> &mut InputSystem {
        &mut self.input
    }

    /// Apply a validated input document as the session's action table.
    ///
    /// Active actions removed by the replacement receive one synthetic release
    /// edge in their domain on the next snapshot.
    pub fn apply_input_document(&mut self, document: &resonate_input::InputDocument) {
        self.input.replace_action_map(document.map.clone());
    }

    /// Platform-event adapter state owned by this session.
    pub fn input_adapter(&self) -> &PlatformInputAdapter {
        &self.input_adapter
    }

    /// Frame-domain input snapshot produced by the most recent frame.
    pub fn last_input_snapshot(&self) -> Option<&InputSnapshot> {
        self.last_input_snapshot.as_deref()
    }

    /// Fixed-domain input snapshot produced by the most recent tick.
    pub fn last_fixed_input_snapshot(&self) -> Option<&FixedInputSnapshot> {
        self.last_fixed_input_snapshot.as_deref()
    }

    /// Drain queued event records in canonical order.
    pub fn drain_events(&mut self) -> Vec<EventRecord> {
        self.events.lock().drain_ready()
    }

    /// Advance one frame using the canonical phase and commit sequence.
    pub fn run_frame(
        &mut self,
        presentation_delta: Duration,
        platform: Option<&dyn PlatformBackend>,
        tasks: Option<&TaskRuntime>,
    ) -> Result<FrameReport, RuntimeError> {
        let mut report = FrameReport::default();
        self.last_fixed_input_snapshot = None;
        let fixed_paused = self.clock.is_paused();
        if self.fixed_input_was_paused && !fixed_paused {
            self.input.discard_fixed_pending_and_sync_baseline();
        }
        if let Some(platform) = platform {
            report.platform_events = platform.pump_events(self.platform_event_budget);
            let raw_events = self.input_adapter.translate_events(&report.platform_events);
            for event in raw_events {
                self.input.handle_event(event);
            }
        }
        let frame_input = Arc::new(self.input.advance_frame());
        self.last_input_snapshot = Some(Arc::clone(&frame_input));
        report.input_snapshot = Some(Arc::clone(&frame_input));
        if fixed_paused {
            self.input.discard_fixed_pending_and_sync_baseline();
        }
        self.fixed_input_was_paused = fixed_paused;
        let ticks = self.clock.advance(presentation_delta);
        self.frame_number = self.frame_number.saturating_add(1);
        report.frame_context = FrameContext {
            frame_number: self.frame_number,
            presentation_delta,
            real_delta: presentation_delta,
            alpha: self.clock.alpha(),
            reset: false,
        };
        report.ticks = ticks.clone();
        let session_diag = self.diagnostics.clone();
        let _frame_span = session_diag
            .as_ref()
            .map(|diag| diag.frame_marker.span(&diag.diagnostics));
        let mut budget = session_diag.as_ref().map(|diag| {
            diag.diagnostics
                .begin_frame(self.frame_number, duration_ns(presentation_delta))
        });

        self.events.lock().publish_immediate(
            0,
            stable_type_id(FRAME_BEGIN_EVENT),
            frame_payload(self.frame_number, presentation_delta),
        )?;

        let frame_number = self.frame_number;
        let previous_tick = self
            .clock
            .completed_ticks()
            .saturating_sub(ticks.len() as u64)
            .saturating_sub(1);
        self.run_phase(
            Phase::Input,
            tasks,
            SystemExecutionInfo {
                frame_number,
                tick_id: previous_tick,
            },
            Some(PhaseInput::Frame(Arc::clone(&frame_input))),
            &mut report,
            budget.as_mut(),
        )?;

        for tick in &ticks {
            self.events.lock().publish_immediate(
                0,
                stable_type_id(TICK_EVENT),
                tick_payload(tick.tick_id, tick.dt),
            )?;
            let deliveries = self.router.lock().advance_tick(tick.tick_id);
            report.timer_deliveries.extend(deliveries);
            let fixed_input = Arc::new(self.input.advance_fixed_step(tick.tick_id));
            self.last_fixed_input_snapshot = Some(Arc::clone(&fixed_input));
            report.fixed_input_snapshots.push(Arc::clone(&fixed_input));
            self.run_phase(
                Phase::FixedUpdate,
                tasks,
                SystemExecutionInfo {
                    frame_number,
                    tick_id: tick.tick_id,
                },
                Some(PhaseInput::Fixed(fixed_input)),
                &mut report,
                budget.as_mut(),
            )?;
            self.commit_point(&mut report)?;
        }

        let frame_info = SystemExecutionInfo {
            frame_number,
            tick_id: self.clock.completed_ticks().saturating_sub(1),
        };
        self.run_phase(
            Phase::Update,
            tasks,
            frame_info,
            Some(PhaseInput::Frame(Arc::clone(&frame_input))),
            &mut report,
            budget.as_mut(),
        )?;
        self.commit_point(&mut report)?;
        self.run_phase(
            Phase::LateUpdate,
            tasks,
            frame_info,
            Some(PhaseInput::Frame(Arc::clone(&frame_input))),
            &mut report,
            budget.as_mut(),
        )?;
        self.commit_point(&mut report)?;
        self.run_phase(
            Phase::RenderExtract,
            tasks,
            frame_info,
            Some(PhaseInput::Frame(frame_input)),
            &mut report,
            budget.as_mut(),
        )?;

        self.events.lock().publish_immediate(
            0,
            stable_type_id(FRAME_END_EVENT),
            frame_payload(self.frame_number, presentation_delta),
        )?;
        if let Some(budget) = budget {
            report.frame_budget = Some(budget.finish());
        }
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_phase(
        &mut self,
        phase: Phase,
        tasks: Option<&TaskRuntime>,
        info: SystemExecutionInfo,
        input: Option<PhaseInput>,
        report: &mut FrameReport,
        budget: Option<&mut FrameBudgetScope>,
    ) -> Result<(), RuntimeError> {
        let session_diag = self.diagnostics.clone();
        let _phase_span = session_diag
            .as_ref()
            .map(|diag| diag.phase_markers[phase.code() as usize].span(&diag.diagnostics));
        let phase_started = session_diag.as_ref().map(|diag| diag.diagnostics.now_ns());
        self.events.lock().begin_phase(phase.code());
        let mut extensions: Vec<Arc<dyn Any + Send + Sync>> = vec![
            Arc::new(PhaseEvents::new(self.event_bus())),
            Arc::new(PhaseRouter::new(self.event_router())),
        ];
        if let Some(input) = input {
            extensions.push(Arc::new(input));
        }
        let result = self
            .world
            .run_phase_with_extensions(phase, tasks, info, extensions);
        self.events.lock().end_phase();
        let run = result?;
        if let (Some(diag), Some(started), Some(budget)) =
            (session_diag.as_ref(), phase_started, budget)
        {
            let elapsed = diag.diagnostics.now_ns().saturating_sub(started);
            budget.record_phase(phase.code(), elapsed);
        }
        if !run.errors.is_empty() {
            report.frame_aborted = true;
            report.system_errors.extend(run.errors);
        }
        self.pending_buffers.extend(run.buffers);
        Ok(())
    }

    fn commit_point(&mut self, report: &mut FrameReport) -> Result<(), RuntimeError> {
        let mut buffers = std::mem::take(&mut self.pending_buffers);
        let result = self.world.commit(&mut buffers);
        merge_changes(&mut report.changes, result.changes);
        report.command_errors.extend(result.errors);
        report.commits = report.commits.saturating_add(1);
        let committed = self.events.lock().commit_delayed();
        report.events_committed = report.events_committed.saturating_add(committed);
        Ok(())
    }
}

fn merge_changes(target: &mut ChangeSet, source: ChangeSet) {
    target.added_entities.extend(source.added_entities);
    target.removed_entities.extend(source.removed_entities);
    target.added_components.extend(source.added_components);
    target
        .modified_components
        .extend(source.modified_components);
    target.removed_components.extend(source.removed_components);
    target.modified_resources.extend(source.modified_resources);
    target.finalize();
}

fn duration_ns(duration: Duration) -> u64 {
    duration.as_nanos().min(u64::MAX as u128) as u64
}

fn frame_payload(frame_number: u64, delta: Duration) -> Arc<[u8]> {
    let delta_ns = delta.as_nanos().min(u64::MAX as u128) as u64;
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&frame_number.to_le_bytes());
    bytes[8..].copy_from_slice(&delta_ns.to_le_bytes());
    Arc::from(bytes)
}

fn tick_payload(tick_id: u64, dt: Duration) -> Arc<[u8]> {
    let dt_ns = dt.as_nanos().min(u64::MAX as u128) as u64;
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&tick_id.to_le_bytes());
    bytes[8..].copy_from_slice(&dt_ns.to_le_bytes());
    Arc::from(bytes)
}
