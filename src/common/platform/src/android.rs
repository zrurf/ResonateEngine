//! Android platform backend: native window surface state, lifecycle events,
//! and a wakeable event queue for a native engine thread.

use std::collections::VecDeque;
use std::ffi::{CString, c_char, c_void};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::{
    AppLifecycle, EventSource, MonoTime, PlatformBackend, PlatformError, PlatformEvent,
    PlatformEventKind, PlatformStateSnapshot,
};

const DEFAULT_QUEUE_CAPACITY: usize = 4096;
const MAX_JNI_STRING_BYTES: i32 = 4096;

/// Android log priority values matching `android/log.h`.
pub const ANDROID_LOG_WARN: i32 = 5;
pub const ANDROID_LOG_INFO: i32 = 4;
pub const ANDROID_LOG_ERROR: i32 = 6;

unsafe extern "C" {
    fn resonate_android_window_from_surface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn resonate_android_window_release(window: *mut c_void);
    fn resonate_android_copy_string(
        env: *mut c_void,
        string: *mut c_void,
        out: *mut c_char,
        capacity: i32,
    ) -> i32;
    fn resonate_android_log_write(priority: i32, tag: *const c_char, message: *const c_char);
}

struct AndroidState {
    start: Instant,
    next_sequence: u64,
    events: VecDeque<PlatformEvent>,
    snapshot: PlatformStateSnapshot,
    capacity: usize,
    overflow_count: u64,
    woken: bool,
}

struct SharedAndroidState {
    state: Mutex<AndroidState>,
    wake: Condvar,
}

impl SharedAndroidState {
    fn lock_state(&self) -> MutexGuard<'_, AndroidState> {
        self.state.lock()
    }
}

/// Android platform backend owning one `ANativeWindow` handle and its event
/// queue. The Java UI thread updates lifecycle/surface facts; the engine main
/// loop runs on a separate native thread and waits on `wait_events`.
pub struct AndroidPlatform {
    window: usize,
    shared: Arc<SharedAndroidState>,
}

impl std::fmt::Debug for AndroidPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndroidPlatform")
            .field("window", &format_args!("0x{:x}", self.window))
            .finish_non_exhaustive()
    }
}

impl Drop for AndroidPlatform {
    fn drop(&mut self) {
        if self.window != 0 {
            // SAFETY: the handle was acquired with ANativeWindow_fromSurface
            // and is released exactly once when the platform is dropped.
            unsafe { resonate_android_window_release(self.window as *mut c_void) };
        }
    }
}

impl AndroidPlatform {
    /// Acquire an `ANativeWindow` from a JNI `Surface` argument on the Java UI
    /// thread and initialize surface/lifecycle state for the engine thread.
    ///
    /// # Safety
    /// `jni_env` and `surface` must be the arguments passed to a JNI native
    /// callback on the current UI thread and remain valid for this call.
    pub unsafe fn from_android_surface(
        jni_env: *mut c_void,
        surface: *mut c_void,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<Self, PlatformError> {
        if jni_env.is_null() || surface.is_null() {
            return Err(PlatformError::Native {
                operation: "ANativeWindow_fromSurface",
                code: 0,
                message: "JNIEnv or Surface argument is null".to_string(),
            });
        }
        validate_surface_metrics(width, height, scale_factor)?;
        // SAFETY: caller guarantees `jni_env` and `surface` are valid JNI
        // callback arguments on this thread.
        let window = unsafe { resonate_android_window_from_surface(jni_env, surface) };
        if window.is_null() {
            return Err(PlatformError::Native {
                operation: "ANativeWindow_fromSurface",
                code: 0,
                message: "ANativeWindow_fromSurface returned null".to_string(),
            });
        }
        Ok(Self {
            window: window as usize,
            shared: Arc::new(SharedAndroidState {
                state: Mutex::new(AndroidState {
                    start: Instant::now(),
                    next_sequence: 1,
                    events: VecDeque::new(),
                    snapshot: initial_snapshot(width, height, scale_factor),
                    capacity: DEFAULT_QUEUE_CAPACITY,
                    overflow_count: 0,
                    woken: false,
                }),
                wake: Condvar::new(),
            }),
        })
    }

    /// Raw `ANativeWindow*` for `SurfaceDesc::native_handle`.
    pub fn raw_handle(&self) -> isize {
        self.window as isize
    }

    /// Current surface size in physical pixels.
    pub fn client_size(&self) -> (u32, u32) {
        let snapshot = self.shared.lock_state().snapshot;
        (snapshot.surface_width, snapshot.surface_height)
    }

    /// Update surface dimensions when the Java surface changes size.
    pub fn resize_surface(
        &self,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<(), PlatformError> {
        validate_surface_metrics(width, height, scale_factor)?;
        let mut state = self.shared.lock_state();
        if state.snapshot.surface_width == width
            && state.snapshot.surface_height == height
            && state.snapshot.scale_factor == scale_factor
        {
            return Ok(());
        }
        state.snapshot.surface_width = width;
        state.snapshot.surface_height = height;
        state.snapshot.scale_factor = scale_factor;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        push_event_locked(
            &mut state,
            EventSource::Display,
            PlatformEventKind::SurfaceResized {
                width,
                height,
                scale_factor,
            },
        );
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    /// Report a lifecycle transition from the Java host.
    pub fn set_lifecycle(&self, lifecycle: AppLifecycle) {
        let mut state = self.shared.lock_state();
        state.snapshot.lifecycle = lifecycle;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        push_event_locked(
            &mut state,
            EventSource::Lifecycle,
            PlatformEventKind::LifecycleChanged(lifecycle),
        );
        drop(state);
        self.shared.wake.notify_all();
    }

    /// Report focus changes from the Java host.
    pub fn set_focus(&self, focused: bool) {
        let mut state = self.shared.lock_state();
        if state.snapshot.focused == focused {
            return;
        }
        state.snapshot.focused = focused;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        push_event_locked(
            &mut state,
            EventSource::Focus,
            PlatformEventKind::FocusChanged(focused),
        );
        drop(state);
        self.shared.wake.notify_all();
    }

    /// Report visibility changes from the Java host.
    pub fn set_visible(&self, visible: bool) {
        let mut state = self.shared.lock_state();
        if state.snapshot.visible == visible {
            return;
        }
        state.snapshot.visible = visible;
        state.snapshot.generation = state.snapshot.generation.saturating_add(1);
        push_event_locked(
            &mut state,
            EventSource::Visibility,
            PlatformEventKind::VisibilityChanged(visible),
        );
        drop(state);
        self.shared.wake.notify_all();
    }

    /// Enqueue a quit request so the engine loop tears down its surface and
    /// exits before the Android surface is invalidated.
    pub fn request_quit(&self) {
        let mut state = self.shared.lock_state();
        push_event_locked(
            &mut state,
            EventSource::Host,
            PlatformEventKind::QuitRequested,
        );
        drop(state);
        self.shared.wake.notify_all();
    }

    pub fn overflow_count(&self) -> u64 {
        self.shared.lock_state().overflow_count
    }
}

impl PlatformBackend for AndroidPlatform {
    fn name(&self) -> &'static str {
        "android"
    }

    fn pump_events(&self, max_events: usize) -> Vec<PlatformEvent> {
        let mut state = self.shared.lock_state();
        let count = if max_events == 0 {
            state.events.len()
        } else {
            max_events.min(state.events.len())
        };
        state.events.drain(..count).collect()
    }

    fn snapshot(&self) -> PlatformStateSnapshot {
        self.shared.lock_state().snapshot
    }

    fn mono_now(&self) -> MonoTime {
        let state = self.shared.lock_state();
        elapsed_nanos(&state)
    }

    fn wake(&self) {
        self.shared.lock_state().woken = true;
        self.shared.wake.notify_all();
    }

    fn wait_events(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock_state();
        loop {
            if state.woken || !state.events.is_empty() {
                state.woken = false;
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            self.shared.wake.wait_for(&mut state, remaining);
        }
    }
}

fn initial_snapshot(width: u32, height: u32, scale_factor: f32) -> PlatformStateSnapshot {
    PlatformStateSnapshot {
        lifecycle: AppLifecycle::Active,
        focused: true,
        visible: true,
        surface_width: width,
        surface_height: height,
        scale_factor,
        storage_available: true,
        generation: 1,
        ..PlatformStateSnapshot::default()
    }
}

fn validate_surface_metrics(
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
    Ok(())
}

fn push_event_locked(state: &mut AndroidState, source: EventSource, kind: PlatformEventKind) {
    if state.events.len() >= state.capacity {
        let critical = source != EventSource::Input;
        state.overflow_count = state.overflow_count.saturating_add(1);
        if !critical {
            return;
        }
        if let Some(index) = state
            .events
            .iter()
            .position(|event| event.source == EventSource::Input)
        {
            state.events.remove(index);
        } else if !state.events.is_empty() {
            state.events.remove(0);
        }
    }
    let sequence = state.next_sequence;
    state.next_sequence = state.next_sequence.saturating_add(1);
    let timestamp = elapsed_nanos(state);
    state.events.push_back(PlatformEvent {
        timestamp,
        source,
        sequence,
        kind,
    });
}

fn elapsed_nanos(state: &AndroidState) -> MonoTime {
    let nanos = state.start.elapsed().as_nanos();
    MonoTime::from_nanos(nanos.min(u64::MAX as u128) as u64)
}

/// Copy a Java UTF-8 string argument received in a JNI callback.
///
/// # Safety
/// `jni_env` and `jstring` must belong to the active JNI callback on the
/// calling thread.
pub unsafe fn android_jstring_to_string(
    jni_env: *mut c_void,
    jstring: *mut c_void,
) -> Result<String, PlatformError> {
    if jni_env.is_null() || jstring.is_null() {
        return Err(PlatformError::Native {
            operation: "JNI GetStringUTFChars",
            code: 0,
            message: "JNIEnv or jstring argument is null".to_string(),
        });
    }
    // SAFETY: caller guarantees valid JNI callback arguments; a null buffer
    // queries the required length including the trailing NUL.
    let needed = unsafe { resonate_android_copy_string(jni_env, jstring, std::ptr::null_mut(), 0) };
    if needed <= 0 || needed > MAX_JNI_STRING_BYTES {
        return Err(PlatformError::Native {
            operation: "JNI GetStringUTFChars",
            code: 0,
            message: format!("JNI string length {needed} is invalid or too large"),
        });
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: buffer has room for the requested UTF-8 bytes and NUL.
    let copied = unsafe {
        resonate_android_copy_string(
            jni_env,
            jstring,
            buffer.as_mut_ptr().cast::<c_char>(),
            needed,
        )
    };
    if copied != needed {
        return Err(PlatformError::Native {
            operation: "JNI GetStringUTFChars",
            code: 0,
            message: format!("JNI string copy failed ({copied} != {needed})"),
        });
    }
    if buffer.last() == Some(&0) {
        buffer.pop();
    }
    String::from_utf8(buffer).map_err(|error| PlatformError::Native {
        operation: "JNI string UTF-8 conversion",
        code: 0,
        message: error.to_string(),
    })
}

/// Write one line to Android logcat.
pub fn android_log(priority: i32, tag: &str, message: &str) {
    let tag = CString::new(tag).unwrap_or_else(|_| CString::new("Resonate").unwrap());
    let message =
        CString::new(message).unwrap_or_else(|_| CString::new("invalid log message").unwrap());
    // SAFETY: both C strings are live for the call and NUL-terminated.
    unsafe { resonate_android_log_write(priority, tag.as_ptr(), message.as_ptr()) };
}
