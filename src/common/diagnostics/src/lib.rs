//! Diagnostics core: channels, trace markers, bounded trace ring, counters,
//! and frame budget accounting.

use parking_lot::{Mutex, RwLock};
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub type ChannelId = u32;
pub type MarkerId = u32;
pub type CounterId = u32;

const DEFAULT_TRACE_CAPACITY: usize = 4096;

/// Verbosity ceiling for diagnostics output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum DiagnosticsLevel {
    Off = 0,
    #[default]
    Default = 1,
    Detailed = 2,
    Verbose = 3,
}

impl DiagnosticsLevel {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Default),
            2 => Some(Self::Detailed),
            3 => Some(Self::Verbose),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TracePhase {
    Begin,
    End,
    Instant,
    Counter,
    Flow,
}

/// Small payload carried by a trace event; counters use numeric variants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TraceValue {
    None,
    I64(i64),
    F64(f64),
    Flow(u64),
}

/// One recorded trace event. Timestamps use the diagnostics monotonic clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceEvent {
    pub timestamp_ns: u64,
    pub thread_id: u64,
    pub channel_id: ChannelId,
    pub marker_id: MarkerId,
    pub phase: TracePhase,
    pub value: TraceValue,
}

/// Registered diagnostic channel with an atomic verbosity ceiling.
#[derive(Debug, Clone)]
pub struct ChannelHandle {
    id: ChannelId,
    name: Arc<str>,
    max_level: Arc<AtomicU8>,
}

impl ChannelHandle {
    pub fn id(&self) -> ChannelId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn max_level(&self) -> DiagnosticsLevel {
        DiagnosticsLevel::from_u8(self.max_level.load(Ordering::Relaxed))
            .unwrap_or(DiagnosticsLevel::Off)
    }

    pub fn set_max_level(&self, level: DiagnosticsLevel) {
        self.max_level.store(level.as_u8(), Ordering::Relaxed);
    }
}

/// Registered marker (scope or instant name) bound to a channel.
#[derive(Debug, Clone)]
pub struct MarkerHandle {
    id: MarkerId,
    name: Arc<str>,
    channel: ChannelHandle,
    level: DiagnosticsLevel,
}

impl MarkerHandle {
    pub fn id(&self) -> MarkerId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn channel_id(&self) -> ChannelId {
        self.channel.id()
    }

    pub fn level(&self) -> DiagnosticsLevel {
        self.level
    }

    /// Begin a traced scope; the matching End event is recorded on drop.
    pub fn span<'a>(&self, diagnostics: &'a Diagnostics) -> TraceSpan<'a> {
        diagnostics.begin_span(self)
    }

    pub fn is_enabled(&self, diagnostics: &Diagnostics) -> bool {
        diagnostics.is_enabled(self)
    }
}

/// RAII trace scope guard.
#[derive(Debug)]
pub struct TraceSpan<'a> {
    diagnostics: &'a Diagnostics,
    marker: MarkerHandle,
    active: bool,
}

impl Drop for TraceSpan<'_> {
    fn drop(&mut self) {
        if self.active {
            self.diagnostics
                .record_event(&self.marker, TracePhase::End, TraceValue::None);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterKind {
    Counter,
    Gauge,
    Timer,
}

/// Typed counter handle; records the current value and emits counter events.
#[derive(Debug, Clone)]
pub struct CounterHandle {
    id: CounterId,
    name: Arc<str>,
    kind: CounterKind,
    marker: MarkerHandle,
    current: Arc<Mutex<f64>>,
}

impl CounterHandle {
    pub fn id(&self) -> CounterId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> CounterKind {
        self.kind
    }

    pub fn value(&self) -> f64 {
        *self.current.lock()
    }

    pub fn record(&self, diagnostics: &Diagnostics, value: f64) {
        {
            let mut current = self.current.lock();
            *current = value;
        }
        diagnostics.record_counter(&self.marker, value);
    }

    pub fn add(&self, diagnostics: &Diagnostics, delta: f64) {
        let value = {
            let mut current = self.current.lock();
            *current += delta;
            *current
        };
        diagnostics.record_counter(&self.marker, value);
    }
}

/// Frame-level budget snapshot owned by diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameBudgetSnapshot {
    pub frame_number: u64,
    /// Zero means no explicit target was configured.
    pub target_frame_ns: u64,
    pub frame_duration_ns: u64,
    pub presentation_delta_ns: u64,
    /// Durations indexed by standard phase code (0..=4).
    pub phase_durations_ns: [u64; 5],
    pub over_budget: bool,
}

/// Active frame measurement scope producing one `FrameBudgetSnapshot`.
pub struct FrameBudgetScope {
    diagnostics: Diagnostics,
    frame_number: u64,
    presentation_delta_ns: u64,
    started_ns: u64,
    phase_durations_ns: [u64; 5],
}

impl fmt::Debug for FrameBudgetScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameBudgetScope")
            .field("frame_number", &self.frame_number)
            .finish_non_exhaustive()
    }
}

impl FrameBudgetScope {
    /// Accumulate duration for a phase code; unknown codes are ignored.
    pub fn record_phase(&mut self, phase_code: u32, duration_ns: u64) {
        if let Some(slot) = self.phase_durations_ns.get_mut(phase_code as usize) {
            *slot = slot.saturating_add(duration_ns);
        }
    }

    pub fn finish(self) -> FrameBudgetSnapshot {
        let ended_ns = self.diagnostics.now_ns();
        let frame_duration_ns = ended_ns.saturating_sub(self.started_ns);
        let target_frame_ns = self.diagnostics.frame_target_ns();
        let over_budget = target_frame_ns != 0 && frame_duration_ns > target_frame_ns;
        let snapshot = FrameBudgetSnapshot {
            frame_number: self.frame_number,
            target_frame_ns,
            frame_duration_ns,
            presentation_delta_ns: self.presentation_delta_ns,
            phase_durations_ns: self.phase_durations_ns,
            over_budget,
        };
        *self.diagnostics.inner.last_budget.lock() = Some(snapshot);
        snapshot
    }
}

struct RegistryNames {
    channels: BTreeMap<ChannelId, Arc<str>>,
    markers: BTreeMap<MarkerId, (ChannelId, Arc<str>)>,
}

struct TraceState {
    capacity: usize,
    events: VecDeque<TraceEvent>,
    dropped: u64,
}

struct DiagnosticsInner {
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    level: AtomicU8,
    next_channel: AtomicU32,
    next_marker: AtomicU32,
    next_counter: AtomicU32,
    next_flow: AtomicU64,
    registry: RwLock<RegistryNames>,
    trace: Mutex<TraceState>,
    budget_target_ns: AtomicU64,
    last_budget: Mutex<Option<FrameBudgetSnapshot>>,
}

/// Thread-safe diagnostics service shared by engine modules and tools.
#[derive(Clone)]
pub struct Diagnostics {
    inner: Arc<DiagnosticsInner>,
}

impl fmt::Debug for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Diagnostics")
            .field("level", &self.level())
            .field("events", &self.event_count())
            .field("dropped", &self.dropped_events())
            .finish_non_exhaustive()
    }
}

impl Diagnostics {
    pub fn new() -> Self {
        let origin = Instant::now();
        Self::with_clock(
            DEFAULT_TRACE_CAPACITY,
            Arc::new(move || {
                let nanos = origin.elapsed().as_nanos();
                nanos.min(u64::MAX as u128) as u64
            }),
        )
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let origin = Instant::now();
        Self::with_clock(
            capacity,
            Arc::new(move || {
                let nanos = origin.elapsed().as_nanos();
                nanos.min(u64::MAX as u128) as u64
            }),
        )
    }

    /// Create a diagnostics instance with an injected monotonic clock (ns).
    pub fn with_clock(capacity: usize, clock: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        let capacity = capacity.max(1);
        Self {
            inner: Arc::new(DiagnosticsInner {
                clock,
                level: AtomicU8::new(DiagnosticsLevel::Default.as_u8()),
                next_channel: AtomicU32::new(1),
                next_marker: AtomicU32::new(1),
                next_counter: AtomicU32::new(1),
                next_flow: AtomicU64::new(1),
                registry: RwLock::new(RegistryNames {
                    channels: BTreeMap::new(),
                    markers: BTreeMap::new(),
                }),
                trace: Mutex::new(TraceState {
                    capacity,
                    events: VecDeque::with_capacity(capacity),
                    dropped: 0,
                }),
                budget_target_ns: AtomicU64::new(0),
                last_budget: Mutex::new(None),
            }),
        }
    }

    pub fn now_ns(&self) -> u64 {
        (self.inner.clock)()
    }

    pub fn level(&self) -> DiagnosticsLevel {
        DiagnosticsLevel::from_u8(self.inner.level.load(Ordering::Relaxed))
            .unwrap_or(DiagnosticsLevel::Off)
    }

    pub fn set_level(&self, level: DiagnosticsLevel) {
        self.inner.level.store(level.as_u8(), Ordering::Relaxed);
    }

    pub fn register_channel(&self, name: &str, max_level: DiagnosticsLevel) -> ChannelHandle {
        let id = self.inner.next_channel.fetch_add(1, Ordering::Relaxed);
        let name: Arc<str> = Arc::from(name);
        self.inner
            .registry
            .write()
            .channels
            .insert(id, Arc::clone(&name));
        ChannelHandle {
            id,
            name,
            max_level: Arc::new(AtomicU8::new(max_level.as_u8())),
        }
    }

    pub fn register_marker(
        &self,
        channel: &ChannelHandle,
        name: &str,
        level: DiagnosticsLevel,
    ) -> MarkerHandle {
        let id = self.inner.next_marker.fetch_add(1, Ordering::Relaxed);
        let name: Arc<str> = Arc::from(name);
        self.inner
            .registry
            .write()
            .markers
            .insert(id, (channel.id, Arc::clone(&name)));
        MarkerHandle {
            id,
            name,
            channel: channel.clone(),
            level,
        }
    }

    pub fn register_counter(
        &self,
        channel: &ChannelHandle,
        name: &str,
        kind: CounterKind,
    ) -> CounterHandle {
        let id = self.inner.next_counter.fetch_add(1, Ordering::Relaxed);
        let name: Arc<str> = Arc::from(name);
        let marker = self.register_marker(channel, name.as_ref(), DiagnosticsLevel::Default);
        CounterHandle {
            id,
            name,
            kind,
            marker,
            current: Arc::new(Mutex::new(0.0)),
        }
    }

    pub fn is_enabled(&self, marker: &MarkerHandle) -> bool {
        let level = marker.level.as_u8();
        if level == 0 {
            return false;
        }
        let global = self.inner.level.load(Ordering::Relaxed);
        let channel = marker.channel.max_level.load(Ordering::Relaxed);
        level <= global && level <= channel
    }

    fn begin_span(&self, marker: &MarkerHandle) -> TraceSpan<'_> {
        let active = self.is_enabled(marker);
        if active {
            self.record_event(marker, TracePhase::Begin, TraceValue::None);
        }
        TraceSpan {
            diagnostics: self,
            marker: marker.clone(),
            active,
        }
    }

    fn record_event(&self, marker: &MarkerHandle, phase: TracePhase, value: TraceValue) {
        let event = TraceEvent {
            timestamp_ns: self.now_ns(),
            thread_id: current_thread_id(),
            channel_id: marker.channel.id,
            marker_id: marker.id,
            phase,
            value,
        };
        self.push_event(event);
    }

    fn record_counter(&self, marker: &MarkerHandle, value: f64) {
        if self.is_enabled(marker) {
            self.record_event(marker, TracePhase::Counter, TraceValue::F64(value));
        }
    }

    fn push_event(&self, event: TraceEvent) {
        let mut trace = self.inner.trace.lock();
        if trace.events.len() >= trace.capacity {
            trace.events.pop_front();
            trace.dropped = trace.dropped.saturating_add(1);
        }
        trace.events.push_back(event);
    }

    /// Record a point-in-time event if the marker is enabled.
    pub fn instant(&self, marker: &MarkerHandle, value: TraceValue) {
        if self.is_enabled(marker) {
            self.record_event(marker, TracePhase::Instant, value);
        }
    }

    /// Record a flow event and return its flow id, if enabled.
    pub fn flow(&self, marker: &MarkerHandle) -> Option<u64> {
        if !self.is_enabled(marker) {
            return None;
        }
        let id = self.inner.next_flow.fetch_add(1, Ordering::Relaxed);
        self.record_event(marker, TracePhase::Flow, TraceValue::Flow(id));
        Some(id)
    }

    pub fn events(&self) -> Vec<TraceEvent> {
        self.inner.trace.lock().events.iter().copied().collect()
    }

    pub fn event_count(&self) -> usize {
        self.inner.trace.lock().events.len()
    }

    pub fn dropped_events(&self) -> u64 {
        self.inner.trace.lock().dropped
    }

    pub fn clear_trace(&self) {
        let mut trace = self.inner.trace.lock();
        trace.events.clear();
        trace.dropped = 0;
    }

    /// Configure the frame budget target; `None` disables the check.
    pub fn set_frame_target(&self, target: Option<Duration>) {
        let nanos = target
            .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
            .unwrap_or(0);
        self.inner.budget_target_ns.store(nanos, Ordering::Relaxed);
    }

    pub fn frame_target_ns(&self) -> u64 {
        self.inner.budget_target_ns.load(Ordering::Relaxed)
    }

    pub fn begin_frame(&self, frame_number: u64, presentation_delta_ns: u64) -> FrameBudgetScope {
        FrameBudgetScope {
            diagnostics: self.clone(),
            frame_number,
            presentation_delta_ns,
            started_ns: self.now_ns(),
            phase_durations_ns: [0; 5],
        }
    }

    pub fn last_frame_budget(&self) -> Option<FrameBudgetSnapshot> {
        *self.inner.last_budget.lock()
    }

    /// Export recorded events in Chrome Trace Event JSON format.
    pub fn export_chrome_trace(&self) -> String {
        let events = self.events();
        let dropped = self.dropped_events();
        let (channel_names, marker_names) = {
            let registry = self.inner.registry.read();
            (registry.channels.clone(), registry.markers.clone())
        };
        let mut output: Vec<Value> = Vec::with_capacity(events.len() + 1);
        output.push(json!({
            "name": "process_name",
            "ph": "M",
            "pid": 1,
            "args": { "name": format!("Resonate ({dropped} dropped)") },
        }));
        for event in events {
            let marker_name = marker_names
                .get(&event.marker_id)
                .map(|(_, name)| name.as_ref())
                .unwrap_or("unknown");
            let channel_name = channel_names
                .get(&event.channel_id)
                .map(Arc::as_ref)
                .unwrap_or("unknown");
            let phase = match event.phase {
                TracePhase::Begin => "B",
                TracePhase::End => "E",
                TracePhase::Instant => "i",
                TracePhase::Counter => "C",
                TracePhase::Flow => "i",
            };
            let mut record = Map::new();
            record.insert("name".to_string(), json!(marker_name));
            record.insert("cat".to_string(), json!(channel_name));
            record.insert("ph".to_string(), json!(phase));
            record.insert("ts".to_string(), json!(event.timestamp_ns as f64 / 1000.0));
            record.insert("pid".to_string(), json!(1));
            record.insert("tid".to_string(), json!(event.thread_id));
            match event.phase {
                TracePhase::Counter => {
                    let value = match event.value {
                        TraceValue::I64(value) => value as f64,
                        TraceValue::F64(value) => value,
                        _ => 0.0,
                    };
                    record.insert("args".to_string(), json!({ "value": value }));
                }
                TracePhase::Instant | TracePhase::Flow => match event.value {
                    TraceValue::I64(value) => {
                        record.insert("args".to_string(), json!({ "value": value }));
                    }
                    TraceValue::F64(value) => {
                        record.insert("args".to_string(), json!({ "value": value }));
                    }
                    TraceValue::Flow(id) => {
                        record.insert("args".to_string(), json!({ "flow": id }));
                    }
                    TraceValue::None => {}
                },
                TracePhase::Begin | TracePhase::End => {}
            }
            output.push(Value::Object(record));
        }
        serde_json::to_string(&output).unwrap_or_else(|_| "[]".to_string())
    }
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self::new()
    }
}

thread_local! {
    static TRACE_THREAD_ID: Cell<Option<u64>> = const { Cell::new(None) };
}

static NEXT_TRACE_THREAD_ID: AtomicU64 = AtomicU64::new(1);

fn current_thread_id() -> u64 {
    TRACE_THREAD_ID.with(|cell| {
        if let Some(id) = cell.get() {
            id
        } else {
            let id = NEXT_TRACE_THREAD_ID.fetch_add(1, Ordering::Relaxed);
            cell.set(Some(id));
            id
        }
    })
}
