//! Android JNI embedding host shared by all Kotlin wrapper applications.
//!
//! The Kotlin `dev.resonate.wrapper.ResonateEngine` class calls the exported
//! JNI methods below. The native engine library registers a runner factory in
//! `JNI_OnLoad`; the host manages engine handles, surface lifecycle, and the
//! native engine thread identically for every application.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use resonate_platform::{
    ANDROID_LOG_ERROR, ANDROID_LOG_INFO, AndroidPlatform, AppLifecycle, android_jstring_to_string,
    android_log,
};

use crate::EmbeddingConfig;

const LOG_TAG: &str = "ResonateEmbedding";

/// Engine runner implemented by the application native runtime.
pub trait AndroidEngineRunner: Send + 'static {
    /// Run the engine frame loop until the platform requests quit or the
    /// surface is destroyed. Called on the dedicated `resonate-engine` thread.
    fn run(
        self: Box<Self>,
        platform: Arc<AndroidPlatform>,
        width: u32,
        height: u32,
        config: EmbeddingConfig,
    ) -> Result<(), String>;
}

/// Factory that creates one runner from the wrapper-supplied config.
pub type AndroidRunnerFactory = fn(EmbeddingConfig) -> Result<Box<dyn AndroidEngineRunner>, String>;

static FACTORY: OnceLock<AndroidRunnerFactory> = OnceLock::new();
static ENGINES: OnceLock<Mutex<BTreeMap<u64, EngineSlot>>> = OnceLock::new();
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

struct EngineSlot {
    config: EmbeddingConfig,
    platform: Option<Arc<AndroidPlatform>>,
    thread: Option<JoinHandle<()>>,
}

fn log_info(message: &str) {
    android_log(ANDROID_LOG_INFO, LOG_TAG, message);
}

fn log_error(message: &str) {
    android_log(ANDROID_LOG_ERROR, LOG_TAG, message);
}

fn engines() -> &'static Mutex<BTreeMap<u64, EngineSlot>> {
    ENGINES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Install the native runtime runner factory. Must be called once from
/// `JNI_OnLoad`; calling it a second time returns false without replacing it.
pub fn install_android_runner_factory(factory: AndroidRunnerFactory) -> bool {
    FACTORY.set(factory).is_ok()
}

fn stop_slot(slot: &mut EngineSlot) {
    if let Some(platform) = slot.platform.take() {
        platform.request_quit();
    }
    if let Some(thread) = slot.thread.take()
        && thread.join().is_err()
    {
        log_error("engine thread panicked");
    }
}

/// Kotlin `ResonateEngine.nativeCreate(String): Long`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread with a valid `String` argument.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativeCreate(
    jni_env: *mut c_void,
    _engine: *mut c_void,
    content_root: *mut c_void,
) -> i64 {
    // SAFETY: `jni_env` and `content_root` are valid JNI callback arguments.
    let root = match unsafe { android_jstring_to_string(jni_env, content_root) } {
        Ok(path) => path,
        Err(error) => {
            log_error(&format!("failed to read content root string: {error}"));
            return 0;
        }
    };
    let config = EmbeddingConfig::new(root);
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    if handle == 0 {
        log_error("engine handle overflow");
        return 0;
    }
    engines()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(
            handle,
            EngineSlot {
                config,
                platform: None,
                thread: None,
            },
        );
    handle as i64
}

/// Kotlin `ResonateEngine.nativeSurfaceChanged(long, Surface, int, int, float)`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread with valid surface arguments.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativeSurfaceChanged(
    jni_env: *mut c_void,
    _engine: *mut c_void,
    handle: i64,
    surface: *mut c_void,
    width: i32,
    height: i32,
    density: f32,
) {
    let Ok(width) = u32::try_from(width) else {
        log_error("surface width must be positive");
        return;
    };
    let Ok(height) = u32::try_from(height) else {
        log_error("surface height must be positive");
        return;
    };
    if width == 0 || height == 0 || !density.is_finite() || density <= 0.0 {
        log_error("invalid surface dimensions or density");
        return;
    }
    let handle = handle as u64;
    let mut map = engines().lock().unwrap_or_else(|error| error.into_inner());
    let Some(slot) = map.get_mut(&handle) else {
        log_error("surface event for unknown engine handle");
        return;
    };
    if let Some(platform) = slot.platform.as_ref() {
        let running = slot
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished());
        if running {
            if let Err(error) = platform.resize_surface(width, height, density) {
                log_error(&format!("surface resize failed: {error}"));
            }
            return;
        }
        stop_slot(slot);
    }

    let Some(factory) = FACTORY.get().copied() else {
        log_error("no Android engine runner factory registered; missing JNI_OnLoad?");
        return;
    };
    let config = slot.config.clone();
    let runner = match factory(config.clone()) {
        Ok(runner) => runner,
        Err(error) => {
            log_error(&format!("failed to create engine runner: {error}"));
            return;
        }
    };
    // SAFETY: `jni_env` and `surface` are valid JNI callback arguments while
    // this UI-thread callback executes.
    let platform = match unsafe {
        AndroidPlatform::from_android_surface(jni_env, surface, width, height, density)
    } {
        Ok(platform) => Arc::new(platform),
        Err(error) => {
            log_error(&format!("failed to acquire ANativeWindow: {error}"));
            return;
        }
    };
    let thread_platform = Arc::clone(&platform);
    match std::thread::Builder::new()
        .name("resonate-engine".to_string())
        .spawn(move || {
            log_info("engine thread started");
            if let Err(error) = runner.run(thread_platform, width, height, config) {
                log_error(&format!("engine failed: {error}"));
            }
            log_info("engine thread stopped");
        }) {
        Ok(thread) => {
            slot.platform = Some(platform);
            slot.thread = Some(thread);
            log_info(&format!("surface started {width}x{height}"));
        }
        Err(error) => log_error(&format!("failed to spawn engine thread: {error}")),
    }
}

/// Kotlin `ResonateEngine.nativeSurfaceDestroyed(long)`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativeSurfaceDestroyed(
    _jni_env: *mut c_void,
    _engine: *mut c_void,
    handle: i64,
) {
    let mut map = engines().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(slot) = map.get_mut(&(handle as u64)) {
        stop_slot(slot);
        log_info("surface destroyed");
    }
}

/// Kotlin `ResonateEngine.nativePause(long)`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativePause(
    _jni_env: *mut c_void,
    _engine: *mut c_void,
    handle: i64,
) {
    let map = engines().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(platform) = map
        .get(&(handle as u64))
        .and_then(|slot| slot.platform.as_ref())
    {
        platform.set_lifecycle(AppLifecycle::Inactive);
        platform.set_focus(false);
    }
}

/// Kotlin `ResonateEngine.nativeResume(long)`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativeResume(
    _jni_env: *mut c_void,
    _engine: *mut c_void,
    handle: i64,
) {
    let map = engines().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(platform) = map
        .get(&(handle as u64))
        .and_then(|slot| slot.platform.as_ref())
    {
        platform.set_lifecycle(AppLifecycle::Active);
        platform.set_visible(true);
        platform.set_focus(true);
    }
}

/// Kotlin `ResonateEngine.nativeDestroy(long)`.
///
/// # Safety
/// Must be called by JNI on the Java UI thread.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_resonate_wrapper_ResonateEngine_nativeDestroy(
    _jni_env: *mut c_void,
    _engine: *mut c_void,
    handle: i64,
) {
    let slot = engines()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&(handle as u64));
    if let Some(mut slot) = slot {
        stop_slot(&mut slot);
    }
}
