//! Platform contract and minimal headless backend
//!
//! The platform layer reports events and immutable state snapshots; it does
//! not decide game policy such as pausing simulation or releasing resources.

use parking_lot::{Condvar, Mutex, MutexGuard};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

mod host;
mod library;
mod storage;
pub use host::{CpuArchitecture, Endianness, HostInfo, OperatingSystem};
pub use library::{DynamicLibrary, native_library_filename};
pub use storage::{
    StorageCapabilities, StorageDirEntry, StorageFile, StorageIoKind, StorageLocation,
    StorageManager, StorageMappedFile, StorageMetadata, StorageOpenOptions, StorageRole,
    StorageSeekOrigin, StorageSpace,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{WindowDesc, WindowsPlatform};

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
pub use android::{
    ANDROID_LOG_ERROR, ANDROID_LOG_INFO, ANDROID_LOG_WARN, AndroidPlatform,
    android_jstring_to_string, android_log,
};

/// Monotonic platform timestamp in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct MonoTime(pub u64);

impl MonoTime {
    pub const ZERO: Self = Self(0);

    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    pub fn saturating_add(self, duration: Duration) -> Self {
        let delta = duration.as_nanos().min(u64::MAX as u128) as u64;
        Self(self.0.saturating_add(delta))
    }

    pub fn from_duration(duration: Duration) -> Self {
        let nanos = duration.as_nanos().min(u64::MAX as u128) as u64;
        Self(nanos)
    }

    pub fn as_duration(self) -> Duration {
        Duration::from_nanos(self.0)
    }

    /// Elapsed time from `earlier` to `self`, saturating at zero.
    pub fn duration_since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

/// Origin of a platform event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSource {
    Host,
    Lifecycle,
    Focus,
    Visibility,
    Input,
    Display,
    Storage,
    Power,
    Network,
}

/// Application lifecycle fact, separate from window focus/visibility facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppLifecycle {
    Starting,
    Active,
    Inactive,
    Background,
    Stopping,
    Destroyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPressure {
    Normal,
    Warning,
    Critical,
}

/// Normalized platform event delivered to the engine at a frame boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformEvent {
    pub timestamp: MonoTime,
    pub source: EventSource,
    pub sequence: u64,
    pub kind: PlatformEventKind,
}

/// Kinds of platform facts understood by the minimal contract.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEventKind {
    LifecycleChanged(AppLifecycle),
    FocusChanged(bool),
    VisibilityChanged(bool),
    SurfaceResized {
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    QuitRequested,
    Key {
        scan_code: u16,
        virtual_key: u16,
        extended: bool,
        pressed: bool,
        repeat: bool,
    },
    PointerMoved {
        pointer: u32,
        device: u64,
        x: f32,
        y: f32,
    },
    PointerButton {
        pointer: u32,
        device: u64,
        button: u8,
        pressed: bool,
    },
    PointerEnded {
        pointer: u32,
        cancelled: bool,
    },
}

/// Immutable platform state snapshot; events update the snapshot before enqueue.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlatformStateSnapshot {
    pub lifecycle: AppLifecycle,
    pub focused: bool,
    pub visible: bool,
    pub surface_width: u32,
    pub surface_height: u32,
    pub scale_factor: f32,
    pub memory_pressure: MemoryPressure,
    pub storage_available: bool,
    pub generation: u64,
}

impl Default for PlatformStateSnapshot {
    fn default() -> Self {
        Self {
            lifecycle: AppLifecycle::Starting,
            focused: false,
            visible: false,
            surface_width: 0,
            surface_height: 0,
            scale_factor: 1.0,
            memory_pressure: MemoryPressure::Normal,
            storage_available: true,
            generation: 0,
        }
    }
}

/// Errors returned by platform backends.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PlatformError {
    #[error("platform event queue is full (capacity {capacity})")]
    EventQueueFull { capacity: usize },
    #[error("invalid native library path: {path}")]
    InvalidLibraryPath { path: PathBuf },
    #[error("failed to load native library '{}': {message}", path.display())]
    LibraryLoadFailed { path: PathBuf, message: String },
    #[error("symbol '{symbol}' was not found in native library '{}'", library.display())]
    SymbolNotFound { library: PathBuf, symbol: String },
    #[error("requested symbol type for '{symbol}' does not match a native pointer")]
    InvalidSymbolType { symbol: String },
    #[error("platform capability is not implemented: {capability}")]
    UnsupportedPlatform { capability: &'static str },
    #[error("native platform call '{operation}' failed with error {code}: {message}")]
    Native {
        operation: &'static str,
        code: u32,
        message: String,
    },
    #[error("invalid window description: {0}")]
    InvalidWindowDesc(String),
    #[error("invalid surface metrics: {0}")]
    InvalidSurfaceMetrics(String),
    #[error("invalid application id for storage: {0}")]
    InvalidStorageAppId(String),
    #[error("storage role {0:?} is unavailable")]
    StorageRoleUnavailable(StorageRole),
    #[error("storage role {0:?} is read-only")]
    StorageReadOnly(StorageRole),
    #[error("invalid relative storage path '{0}'")]
    InvalidStoragePath(String),
    #[error("storage operation '{operation}' failed for '{}' ({kind:?}): {message}", path.display())]
    StorageIo {
        operation: &'static str,
        path: PathBuf,
        kind: StorageIoKind,
        message: String,
    },
    #[error("failed to query disk space for '{}': {message}", path.display())]
    StorageSpaceQuery { path: PathBuf, message: String },
}

/// Contract implemented by platform backends.
pub trait PlatformBackend: Send + Sync {
    /// Backend name for diagnostics.
    fn name(&self) -> &'static str;

    /// Drain up to `max_events` queued events in order; zero drains all.
    fn pump_events(&self, max_events: usize) -> Vec<PlatformEvent>;

    /// Latest immutable state snapshot.
    fn snapshot(&self) -> PlatformStateSnapshot;

    /// Current monotonic platform time.
    fn mono_now(&self) -> MonoTime;

    /// Wake a thread waiting on platform events.
    fn wake(&self);

    /// Normalized host facts for diagnostics and capability snapshots.
    fn host_info(&self) -> HostInfo {
        HostInfo::current()
    }

    /// Wait until an event wake signal arrives or `timeout` expires.
    ///
    /// Returns `true` when the backend was woken before the timeout. On
    /// headless backends a timeout advances the virtual clock by `timeout`
    /// instead of blocking real time.
    fn wait_events(&self, timeout: Duration) -> bool;
}

#[derive(Debug)]
struct HeadlessState {
    now: MonoTime,
    next_sequence: u64,
    events: VecDeque<PlatformEvent>,
    snapshot: PlatformStateSnapshot,
    capacity: usize,
    overflow_count: u64,
    woken: bool,
}

/// Minimal headless backend with a virtual clock and injectable events.
#[derive(Debug)]
pub struct HeadlessPlatform {
    state: Mutex<HeadlessState>,
    wake_signal: Condvar,
}

impl HeadlessPlatform {
    pub fn new() -> Self {
        Self::with_capacity(4096)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            state: Mutex::new(HeadlessState {
                now: MonoTime::ZERO,
                next_sequence: 1,
                events: VecDeque::new(),
                snapshot: PlatformStateSnapshot::default(),
                capacity: capacity.max(1),
                overflow_count: 0,
                woken: false,
            }),
            wake_signal: Condvar::new(),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, HeadlessState> {
        self.state.lock()
    }

    /// Advance the virtual monotonic clock.
    pub fn advance_time(&self, delta: Duration) -> MonoTime {
        let mut state = self.lock_state();
        state.now = state.now.saturating_add(delta);
        state.now
    }

    /// Number of events rejected because the queue was full.
    pub fn overflow_count(&self) -> u64 {
        self.lock_state().overflow_count
    }

    fn push_event(
        &self,
        state: &mut HeadlessState,
        source: EventSource,
        kind: PlatformEventKind,
    ) -> Result<(), PlatformError> {
        if state.events.len() >= state.capacity {
            state.overflow_count = state.overflow_count.saturating_add(1);
            return Err(PlatformError::EventQueueFull {
                capacity: state.capacity,
            });
        }
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.saturating_add(1);
        state.events.push_back(PlatformEvent {
            timestamp: state.now,
            source,
            sequence,
            kind,
        });
        Ok(())
    }

    /// Update lifecycle state and enqueue the corresponding event.
    pub fn inject_lifecycle(&self, lifecycle: AppLifecycle) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        state.snapshot.lifecycle = lifecycle;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        self.push_event(
            &mut state,
            EventSource::Lifecycle,
            PlatformEventKind::LifecycleChanged(lifecycle),
        )
    }

    /// Update focus state and enqueue the corresponding event.
    pub fn inject_focus(&self, focused: bool) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        state.snapshot.focused = focused;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        self.push_event(
            &mut state,
            EventSource::Focus,
            PlatformEventKind::FocusChanged(focused),
        )
    }

    /// Update visibility state and enqueue the corresponding event.
    pub fn inject_visibility(&self, visible: bool) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        state.snapshot.visible = visible;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        self.push_event(
            &mut state,
            EventSource::Visibility,
            PlatformEventKind::VisibilityChanged(visible),
        )
    }

    /// Update surface metrics and enqueue the corresponding resize event.
    pub fn inject_surface_resize(
        &self,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<(), PlatformError> {
        if width == 0 || height == 0 {
            return Err(PlatformError::InvalidSurfaceMetrics(
                "surface width and height must be greater than zero".to_string(),
            ));
        }
        if !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Err(PlatformError::InvalidSurfaceMetrics(
                "scale factor must be finite and greater than zero".to_string(),
            ));
        }
        let mut state = self.lock_state();
        state.snapshot.surface_width = width;
        state.snapshot.surface_height = height;
        state.snapshot.scale_factor = scale_factor;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        self.push_event(
            &mut state,
            EventSource::Display,
            PlatformEventKind::SurfaceResized {
                width,
                height,
                scale_factor,
            },
        )
    }

    /// Enqueue a quit request.
    pub fn inject_quit(&self) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        self.push_event(
            &mut state,
            EventSource::Host,
            PlatformEventKind::QuitRequested,
        )
    }

    /// Inject a physical key fact into the platform event queue.
    pub fn inject_key(
        &self,
        scan_code: u16,
        virtual_key: u16,
        extended: bool,
        pressed: bool,
        repeat: bool,
    ) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        self.push_event(
            &mut state,
            EventSource::Input,
            PlatformEventKind::Key {
                scan_code,
                virtual_key,
                extended,
                pressed,
                repeat,
            },
        )
    }

    /// Inject an absolute pointer position fact into the platform event queue.
    pub fn inject_pointer_move(
        &self,
        pointer: u32,
        device: u64,
        x: f32,
        y: f32,
    ) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        self.push_event(
            &mut state,
            EventSource::Input,
            PlatformEventKind::PointerMoved {
                pointer,
                device,
                x,
                y,
            },
        )
    }

    /// Inject a pointer button fact into the platform event queue.
    pub fn inject_pointer_button(
        &self,
        pointer: u32,
        device: u64,
        button: u8,
        pressed: bool,
    ) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        self.push_event(
            &mut state,
            EventSource::Input,
            PlatformEventKind::PointerButton {
                pointer,
                device,
                button,
                pressed,
            },
        )
    }

    /// Inject a pointer end (cancel or normal release) fact.
    pub fn inject_pointer_end(&self, pointer: u32, cancelled: bool) -> Result<(), PlatformError> {
        let mut state = self.lock_state();
        self.push_event(
            &mut state,
            EventSource::Input,
            PlatformEventKind::PointerEnded { pointer, cancelled },
        )
    }

    /// Wait until `wake` is called or the timeout expires; returns whether woken.
    pub fn wait_for_wake(&self, timeout: Duration) -> bool {
        let mut state = self.lock_state();
        if !state.woken {
            self.wake_signal
                .wait_while_for(&mut state, |state| !state.woken, timeout);
        }
        let woken = state.woken;
        state.woken = false;
        woken
    }
}

impl Default for HeadlessPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformBackend for HeadlessPlatform {
    fn name(&self) -> &'static str {
        "headless"
    }

    fn pump_events(&self, max_events: usize) -> Vec<PlatformEvent> {
        let mut state = self.lock_state();
        let count = if max_events == 0 {
            state.events.len()
        } else {
            max_events.min(state.events.len())
        };
        state.events.drain(..count).collect()
    }

    fn snapshot(&self) -> PlatformStateSnapshot {
        self.lock_state().snapshot
    }

    fn mono_now(&self) -> MonoTime {
        self.lock_state().now
    }

    fn wake(&self) {
        let mut state = self.lock_state();
        state.woken = true;
        drop(state);
        self.wake_signal.notify_all();
    }

    fn wait_events(&self, timeout: Duration) -> bool {
        let mut state = self.lock_state();
        if state.woken {
            state.woken = false;
            return true;
        }
        state.now = state.now.saturating_add(timeout);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_updates_before_events_are_drained() {
        let platform = HeadlessPlatform::new();
        platform.inject_lifecycle(AppLifecycle::Active).unwrap();
        platform.inject_focus(true).unwrap();
        let snapshot = platform.snapshot();
        assert_eq!(snapshot.lifecycle, AppLifecycle::Active);
        assert!(snapshot.focused);
        assert_eq!(snapshot.generation, 2);

        let events = platform.pump_events(0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].sequence, 1);
        assert_eq!(events[1].sequence, 2);
        assert_eq!(events[0].source, EventSource::Lifecycle);
        assert_eq!(
            events[0].kind,
            PlatformEventKind::LifecycleChanged(AppLifecycle::Active)
        );
        assert_eq!(events[1].kind, PlatformEventKind::FocusChanged(true));
    }

    #[test]
    fn drain_limit_and_queue_overflow_are_reported() {
        let platform = HeadlessPlatform::with_capacity(2);
        platform.inject_quit().unwrap();
        platform.inject_quit().unwrap();
        assert_eq!(
            platform.inject_quit(),
            Err(PlatformError::EventQueueFull { capacity: 2 })
        );
        assert_eq!(platform.overflow_count(), 1);
        assert_eq!(platform.pump_events(1).len(), 1);
        assert_eq!(platform.pump_events(0).len(), 1);
    }

    #[test]
    fn input_events_are_queued_in_order_without_changing_lifecycle_snapshot() {
        let platform = HeadlessPlatform::new();
        platform.inject_key(0x11, 0x57, false, true, false).unwrap();
        platform.inject_pointer_move(7, 3, 12.5, 44.25).unwrap();
        platform.inject_pointer_button(7, 3, 0, true).unwrap();
        platform.inject_pointer_end(7, true).unwrap();

        let events = platform.pump_events(0);
        assert_eq!(events.len(), 4);
        assert!(
            events
                .iter()
                .all(|event| event.source == EventSource::Input)
        );
        assert_eq!(
            events[0].kind,
            PlatformEventKind::Key {
                scan_code: 0x11,
                virtual_key: 0x57,
                extended: false,
                pressed: true,
                repeat: false,
            }
        );
        assert_eq!(
            events[1].kind,
            PlatformEventKind::PointerMoved {
                pointer: 7,
                device: 3,
                x: 12.5,
                y: 44.25,
            }
        );
        assert_eq!(
            events[2].kind,
            PlatformEventKind::PointerButton {
                pointer: 7,
                device: 3,
                button: 0,
                pressed: true,
            }
        );
        assert_eq!(
            events[3].kind,
            PlatformEventKind::PointerEnded {
                pointer: 7,
                cancelled: true,
            }
        );
        assert_eq!(platform.snapshot(), PlatformStateSnapshot::default());
    }

    #[test]
    fn surface_resize_updates_snapshot_and_enqueues_display_event() {
        let platform = HeadlessPlatform::new();
        platform.inject_surface_resize(640, 360, 1.5).unwrap();
        let snapshot = platform.snapshot();
        assert_eq!(snapshot.surface_width, 640);
        assert_eq!(snapshot.surface_height, 360);
        assert_eq!(snapshot.scale_factor, 1.5);
        assert_eq!(snapshot.generation, 1);
        let events = platform.pump_events(0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source, EventSource::Display);
        assert_eq!(
            events[0].kind,
            PlatformEventKind::SurfaceResized {
                width: 640,
                height: 360,
                scale_factor: 1.5,
            }
        );
        assert!(matches!(
            platform.inject_surface_resize(0, 360, 1.0),
            Err(PlatformError::InvalidSurfaceMetrics(_))
        ));
        assert!(matches!(
            platform.inject_surface_resize(640, 360, f32::NAN),
            Err(PlatformError::InvalidSurfaceMetrics(_))
        ));
    }

    #[test]
    fn virtual_clock_and_wake_work() {
        let platform = HeadlessPlatform::new();
        assert_eq!(platform.mono_now(), MonoTime::ZERO);
        assert_eq!(
            platform.advance_time(Duration::from_millis(15)),
            MonoTime::from_nanos(15_000_000)
        );
        platform.wake();
        assert!(platform.wait_for_wake(Duration::from_millis(1)));
        assert!(!platform.wait_for_wake(Duration::from_millis(1)));
    }

    #[test]
    fn monotime_helpers_and_trait_wait_events_work() {
        let start = MonoTime::from_duration(Duration::from_millis(10));
        let end = start.saturating_add(Duration::from_millis(5));
        assert_eq!(end.as_duration(), Duration::from_millis(15));
        assert_eq!(end.duration_since(start), Duration::from_millis(5));
        assert_eq!(start.duration_since(end), Duration::ZERO);

        let platform = HeadlessPlatform::new();
        let backend: &dyn PlatformBackend = &platform;
        assert!(!backend.wait_events(Duration::from_millis(4)));
        assert_eq!(backend.mono_now(), MonoTime::from_nanos(4_000_000));
        platform.wake();
        assert!(backend.wait_events(Duration::from_millis(4)));
        assert_eq!(backend.mono_now(), MonoTime::from_nanos(4_000_000));
    }
}
