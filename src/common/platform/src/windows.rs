//! Windows Win32 platform backend: minimal window, message pump, and input events.

use parking_lot::{Condvar, Mutex, MutexGuard};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, RECT, WIN32_ERROR,
};
use windows_sys::Win32::Graphics::Gdi::HBRUSH;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, GetClientRect, HWND_MESSAGE, IDC_ARROW, LoadCursorW, MSG,
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW,
    QS_ALLINPUT, RegisterClassExW, SC_CLOSE, SW_HIDE, SW_SHOW, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFOCUS, WM_SIZE, WM_SYSCOMMAND,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_CAPTION,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_OVERLAPPEDWINDOW, WS_SYSMENU,
};

use crate::{
    AppLifecycle, EventSource, MonoTime, PlatformBackend, PlatformError, PlatformEvent,
    PlatformEventKind, PlatformStateSnapshot,
};

const WINDOW_CLASS_NAME: &str = "ResonateWindowClass";
const DEFAULT_QUEUE_CAPACITY: usize = 4096;
const WM_APP_WAKE: u32 = WM_APP + 1;
const MOUSE_POINTER: u32 = 0;
const MOUSE_DEVICE: u64 = 2;

/// Description of a native top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowDesc {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub visible: bool,
    pub resizable: bool,
}

impl WindowDesc {
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            title: title.into(),
            width,
            height,
            visible: false,
            resizable: true,
        }
    }

    pub fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    pub fn with_resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }
}

struct WindowsState {
    start: Instant,
    next_sequence: u64,
    events: VecDeque<PlatformEvent>,
    snapshot: PlatformStateSnapshot,
    capacity: usize,
    overflow_count: u64,
    woken: bool,
}

struct SharedWindowsState {
    state: Mutex<WindowsState>,
    wake: Condvar,
}

impl SharedWindowsState {
    fn lock_state(&self) -> MutexGuard<'_, WindowsState> {
        self.state.lock()
    }
}

/// Win32 platform backend owning one window, its message pump, and input events.
///
/// The window has thread affinity to the thread that created it; `pump_events`
/// must be called on that thread. `wake` and message posting may be called from
/// other threads.
pub struct WindowsPlatform {
    hwnd: isize,
    shared: Arc<SharedWindowsState>,
}

impl std::fmt::Debug for WindowsPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsPlatform")
            .field("hwnd", &self.hwnd)
            .finish_non_exhaustive()
    }
}

impl WindowsPlatform {
    /// Create a normal top-level window with an initial event queue.
    pub fn create_window(desc: WindowDesc) -> Result<Self, PlatformError> {
        Self::create(desc, false, DEFAULT_QUEUE_CAPACITY)
    }

    /// Create a message-only window for tests and headless tools.
    pub fn create_message_window() -> Result<Self, PlatformError> {
        Self::create(
            WindowDesc::new("Resonate", 1, 1),
            true,
            DEFAULT_QUEUE_CAPACITY,
        )
    }

    fn create(
        desc: WindowDesc,
        message_only: bool,
        capacity: usize,
    ) -> Result<Self, PlatformError> {
        ensure_window_class()?;
        let width = validate_dimension("width", desc.width)?;
        let height = validate_dimension("height", desc.height)?;
        let hinstance = module_handle()?;
        let title = wide_null(&desc.title);
        let style: WINDOW_STYLE = if message_only {
            0
        } else if desc.resizable {
            WS_OVERLAPPEDWINDOW
        } else {
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        };
        let ex_style: WINDOW_EX_STYLE = 0;
        let (mut window_width, mut window_height) = (width, height);
        if !message_only {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let adjusted = unsafe { AdjustWindowRectEx(&mut rect, style, 0, ex_style) };
            if adjusted == 0 {
                return Err(last_native_error("AdjustWindowRectEx"));
            }
            window_width = rect.right - rect.left;
            window_height = rect.bottom - rect.top;
        }
        let parent: HWND = if message_only {
            HWND_MESSAGE
        } else {
            std::ptr::null_mut()
        };
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name().as_ptr(),
                title.as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                window_width,
                window_height,
                parent,
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(last_native_error("CreateWindowExW"));
        }
        let visible = desc.visible && !message_only;
        if visible {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
            }
        }
        let initial_dpi = unsafe { GetDpiForWindow(hwnd) };
        let initial_scale = if initial_dpi == 0 {
            1.0
        } else {
            initial_dpi as f32 / 96.0
        };
        let snapshot = PlatformStateSnapshot {
            lifecycle: AppLifecycle::Active,
            focused: false,
            visible,
            surface_width: width as u32,
            surface_height: height as u32,
            scale_factor: initial_scale,
            ..PlatformStateSnapshot::default()
        };
        Ok(Self {
            hwnd: hwnd as isize,
            shared: Arc::new(SharedWindowsState {
                state: Mutex::new(WindowsState {
                    start: Instant::now(),
                    next_sequence: 1,
                    events: VecDeque::new(),
                    snapshot,
                    capacity: capacity.max(1),
                    overflow_count: 0,
                    woken: false,
                }),
                wake: Condvar::new(),
            }),
        })
    }

    fn hwnd(&self) -> HWND {
        self.hwnd as HWND
    }

    /// Raw native window handle for surface creation by the RHI/presentation layer.
    pub fn raw_handle(&self) -> isize {
        self.hwnd
    }

    /// Current client area size in physical pixels.
    pub fn client_size(&self) -> (u32, u32) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let ok = unsafe { GetClientRect(self.hwnd(), &mut rect) };
        if ok == 0 {
            return (0, 0);
        }
        (
            (rect.right - rect.left).max(0) as u32,
            (rect.bottom - rect.top).max(0) as u32,
        )
    }

    /// Window DPI (96 when the platform cannot report it).
    pub fn dpi(&self) -> u32 {
        let dpi = unsafe { GetDpiForWindow(self.hwnd()) };
        if dpi == 0 { 96 } else { dpi }
    }

    /// Show or hide the window and publish a visibility change when it changes.
    pub fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        if self.hwnd == 0 {
            return Ok(());
        }
        {
            let mut state = self.shared.lock_state();
            if state.snapshot.visible != visible {
                state.snapshot.visible = visible;
                state.snapshot.generation = state.snapshot.generation.saturating_add(1);
                push_event_locked(
                    &mut state,
                    EventSource::Visibility,
                    PlatformEventKind::VisibilityChanged(visible),
                );
            }
        }
        unsafe {
            ShowWindow(self.hwnd(), if visible { SW_SHOW } else { SW_HIDE });
        }
        Ok(())
    }

    /// Ask the window to close through the normal message path.
    pub fn request_close(&self) -> Result<(), PlatformError> {
        let posted = unsafe { PostMessageW(self.hwnd(), WM_CLOSE, 0, 0) };
        if posted == 0 {
            Err(last_native_error("PostMessageW"))
        } else {
            Ok(())
        }
    }

    /// Number of events rejected because the bounded queue was full.
    pub fn overflow_count(&self) -> u64 {
        self.shared.lock_state().overflow_count
    }

    /// Wait until `wake` is called or the timeout expires; returns whether woken.
    pub fn wait_for_wake(&self, timeout: Duration) -> bool {
        let mut state = self.shared.lock_state();
        if !state.woken {
            self.shared
                .wake
                .wait_while_for(&mut state, |state| !state.woken, timeout);
        }
        let woken = state.woken;
        state.woken = false;
        woken
    }

    fn pump_os_messages(&self) {
        let hwnd = self.hwnd();
        let mut msg = MSG::default();
        loop {
            let has_message = unsafe { PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) };
            if has_message == 0 {
                break;
            }
            if self.handle_message(&msg) {
                continue;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Emit the stopping lifecycle transition and a single quit request.
    fn request_quit(&self) {
        let mut state = self.shared.lock_state();
        if state.snapshot.lifecycle != AppLifecycle::Stopping {
            state.snapshot.lifecycle = AppLifecycle::Stopping;
            state.snapshot.generation = state.snapshot.generation.saturating_add(1);
            push_event_locked(
                &mut state,
                EventSource::Lifecycle,
                PlatformEventKind::LifecycleChanged(AppLifecycle::Stopping),
            );
            push_event_locked(
                &mut state,
                EventSource::Host,
                PlatformEventKind::QuitRequested,
            );
        }
    }

    fn handle_message(&self, msg: &MSG) -> bool {
        match msg.message {
            WM_CLOSE => {
                self.request_quit();
                true
            }
            // The title-bar close button arrives as WM_SYSCOMMAND(SC_CLOSE).
            // Intercepting it keeps DefWindowProc from destroying the window
            // before the renderer has shut down its surface and swapchain.
            WM_SYSCOMMAND if (msg.wParam & 0xFFF0) == SC_CLOSE as usize => {
                self.request_quit();
                true
            }
            WM_APP_WAKE => true,
            WM_ERASEBKGND => true,
            WM_DESTROY => {
                let mut state = self.shared.lock_state();
                if state.snapshot.lifecycle != AppLifecycle::Destroyed {
                    let was_stopping = state.snapshot.lifecycle == AppLifecycle::Stopping;
                    state.snapshot.lifecycle = AppLifecycle::Destroyed;
                    state.snapshot.generation = state.snapshot.generation.saturating_add(1);
                    push_event_locked(
                        &mut state,
                        EventSource::Lifecycle,
                        PlatformEventKind::LifecycleChanged(AppLifecycle::Destroyed),
                    );
                    if !was_stopping {
                        push_event_locked(
                            &mut state,
                            EventSource::Host,
                            PlatformEventKind::QuitRequested,
                        );
                    }
                }
                false
            }
            WM_SETFOCUS => {
                self.update_focus(true);
                false
            }
            WM_KILLFOCUS => {
                self.update_focus(false);
                false
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let pressed = msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN;
                let repeat = pressed && (msg.lParam & 0x4000_0000) != 0;
                let scan_code = ((msg.lParam >> 16) & 0xFF) as u16;
                let extended = (msg.lParam & 0x0100_0000) != 0;
                let virtual_key = (msg.wParam & 0xFFFF) as u16;
                let mut state = self.shared.lock_state();
                push_event_locked(
                    &mut state,
                    EventSource::Input,
                    PlatformEventKind::Key {
                        scan_code,
                        virtual_key,
                        extended,
                        pressed,
                        repeat,
                    },
                );
                false
            }
            WM_MOUSEMOVE => {
                let packed = msg.lParam as u32;
                let x = (packed & 0xFFFF) as u16 as i16 as f32;
                let y = (packed >> 16) as u16 as i16 as f32;
                let mut state = self.shared.lock_state();
                push_event_locked(
                    &mut state,
                    EventSource::Input,
                    PlatformEventKind::PointerMoved {
                        pointer: MOUSE_POINTER,
                        device: MOUSE_DEVICE,
                        x,
                        y,
                    },
                );
                false
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
            | WM_MBUTTONUP => {
                let (button, pressed) = match msg.message {
                    WM_LBUTTONDOWN => (0u8, true),
                    WM_LBUTTONUP => (0u8, false),
                    WM_RBUTTONDOWN => (1u8, true),
                    WM_RBUTTONUP => (1u8, false),
                    WM_MBUTTONDOWN => (2u8, true),
                    _ => (2u8, false),
                };
                self.push_pointer_button(button, pressed);
                false
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let pressed = msg.message == WM_XBUTTONDOWN;
                let high = ((msg.wParam >> 16) & 0xFFFF) as u8;
                let button = 2u8.saturating_add(high);
                self.push_pointer_button(button, pressed);
                false
            }
            WM_SIZE => {
                let width = (msg.lParam & 0xFFFF) as u32;
                let height = ((msg.lParam >> 16) & 0xFFFF) as u32;
                if width > 0 && height > 0 {
                    let dpi = unsafe { GetDpiForWindow(self.hwnd()) };
                    let scale_factor = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
                    let mut state = self.shared.lock_state();
                    if state.snapshot.surface_width != width
                        || state.snapshot.surface_height != height
                        || (state.snapshot.scale_factor - scale_factor).abs() > f32::EPSILON
                    {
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
                    }
                }
                false
            }
            WM_PAINT => false,
            _ => false,
        }
    }

    fn push_pointer_button(&self, button: u8, pressed: bool) {
        let mut state = self.shared.lock_state();
        push_event_locked(
            &mut state,
            EventSource::Input,
            PlatformEventKind::PointerButton {
                pointer: MOUSE_POINTER,
                device: MOUSE_DEVICE,
                button,
                pressed,
            },
        );
    }

    fn update_focus(&self, focused: bool) {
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
    }
}

impl Drop for WindowsPlatform {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                DestroyWindow(self.hwnd());
            }
            self.hwnd = 0;
        }
    }
}

impl PlatformBackend for WindowsPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn pump_events(&self, max_events: usize) -> Vec<PlatformEvent> {
        self.pump_os_messages();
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
        {
            let mut state = self.shared.lock_state();
            state.woken = true;
        }
        self.shared.wake.notify_all();
        unsafe {
            PostMessageW(self.hwnd(), WM_APP_WAKE, 0, 0);
        }
    }

    fn wait_events(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump_os_messages();
            {
                let mut state = self.shared.lock_state();
                if state.woken {
                    state.woken = false;
                    return true;
                }
                if !state.events.is_empty() {
                    return true;
                }
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let timeout_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
            // SAFETY: passing zero handles waits only for messages queued to
            // the calling thread's message queue.
            unsafe {
                MsgWaitForMultipleObjectsEx(
                    0,
                    std::ptr::null(),
                    timeout_ms,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
        }
    }
}

fn push_event_locked(state: &mut WindowsState, source: EventSource, kind: PlatformEventKind) {
    if state.events.len() >= state.capacity {
        let critical = source != EventSource::Input;
        state.overflow_count = state.overflow_count.saturating_add(1);
        if !critical {
            return;
        }
        // Critical lifecycle/display events must not be dropped: evict an
        // input event first, otherwise replace the oldest queued event.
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
    state.events.push_back(PlatformEvent {
        timestamp: elapsed_nanos(state),
        source,
        sequence,
        kind,
    });
}

fn elapsed_nanos(state: &WindowsState) -> MonoTime {
    let nanos = state.start.elapsed().as_nanos();
    MonoTime::from_nanos(nanos.min(u64::MAX as u128) as u64)
}

fn validate_dimension(label: &str, value: u32) -> Result<i32, PlatformError> {
    if value == 0 {
        return Err(PlatformError::InvalidWindowDesc(format!(
            "window {label} must be greater than zero"
        )));
    }
    i32::try_from(value).map_err(|_| {
        PlatformError::InvalidWindowDesc(format!(
            "window {label} {value} exceeds the Win32 coordinate range"
        ))
    })
}

fn module_handle() -> Result<*mut core::ffi::c_void, PlatformError> {
    let handle = unsafe { GetModuleHandleW(std::ptr::null()) };
    if handle.is_null() {
        Err(last_native_error("GetModuleHandleW"))
    } else {
        Ok(handle)
    }
}

fn class_name() -> &'static [u16] {
    static NAME: OnceLock<Vec<u16>> = OnceLock::new();
    NAME.get_or_init(|| wide_null(WINDOW_CLASS_NAME))
}

fn wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_window_class() -> Result<(), PlatformError> {
    static REGISTERED: OnceLock<Result<(), PlatformError>> = OnceLock::new();
    REGISTERED
        .get_or_init(|| {
            let hinstance = module_handle()?;
            let cursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: cursor,
                hbrBackground: std::ptr::null_mut::<core::ffi::c_void>() as HBRUSH,
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name().as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            let atom = unsafe { RegisterClassExW(&class) };
            if atom == 0 {
                let code = unsafe { GetLastError() };
                if code != ERROR_CLASS_ALREADY_EXISTS {
                    return Err(native_error("RegisterClassExW", code));
                }
            }
            Ok(())
        })
        .clone()
}

fn last_native_error(operation: &'static str) -> PlatformError {
    let code = unsafe { GetLastError() };
    native_error(operation, code)
}

fn native_error(operation: &'static str, code: WIN32_ERROR) -> PlatformError {
    PlatformError::Native {
        operation,
        code,
        message: std::io::Error::from_raw_os_error(code as i32).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn message_window_pumps_focus_key_mouse_and_close_events() {
        let platform = WindowsPlatform::create_message_window().unwrap();
        assert_eq!(platform.name(), "windows");
        assert_ne!(platform.raw_handle(), 0);
        assert_eq!(platform.snapshot().lifecycle, AppLifecycle::Active);

        unsafe {
            PostMessageW(platform.hwnd(), WM_SETFOCUS, 0, 0);
            let key_lparam = 0x11isize << 16;
            PostMessageW(platform.hwnd(), WM_KEYDOWN, 0x57, key_lparam);
            let move_lparam = (12isize) | (34isize << 16);
            PostMessageW(platform.hwnd(), WM_MOUSEMOVE, 0, move_lparam);
            PostMessageW(platform.hwnd(), WM_LBUTTONDOWN, 0, move_lparam);
            PostMessageW(platform.hwnd(), WM_LBUTTONUP, 0, move_lparam);
            let release_lparam = (0x11isize << 16) | (1isize << 30);
            PostMessageW(platform.hwnd(), WM_KEYUP, 0x57, release_lparam);
        }
        let events = platform.pump_events(0);
        assert_eq!(events.len(), 6);
        assert_eq!(events[0].source, EventSource::Focus);
        assert_eq!(events[0].kind, PlatformEventKind::FocusChanged(true));
        assert_eq!(
            events[1].kind,
            PlatformEventKind::Key {
                scan_code: 0x11,
                virtual_key: 0x57,
                extended: false,
                pressed: true,
                repeat: false,
            }
        );
        assert_eq!(
            events[2].kind,
            PlatformEventKind::PointerMoved {
                pointer: 0,
                device: 2,
                x: 12.0,
                y: 34.0,
            }
        );
        assert_eq!(
            events[3].kind,
            PlatformEventKind::PointerButton {
                pointer: 0,
                device: 2,
                button: 0,
                pressed: true,
            }
        );
        assert_eq!(
            events[4].kind,
            PlatformEventKind::PointerButton {
                pointer: 0,
                device: 2,
                button: 0,
                pressed: false,
            }
        );
        assert_eq!(
            events[5].kind,
            PlatformEventKind::Key {
                scan_code: 0x11,
                virtual_key: 0x57,
                extended: false,
                pressed: false,
                repeat: false,
            }
        );
        assert!(platform.snapshot().focused);
        let earlier = platform.mono_now();
        let later = platform.mono_now();
        assert!(later >= earlier);

        unsafe {
            PostMessageW(platform.hwnd(), WM_KILLFOCUS, 0, 0);
            PostMessageW(platform.hwnd(), WM_CLOSE, 0, 0);
        }
        let events = platform.pump_events(0);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].kind, PlatformEventKind::FocusChanged(false));
        assert_eq!(
            events[1].kind,
            PlatformEventKind::LifecycleChanged(AppLifecycle::Stopping)
        );
        assert_eq!(events[2].kind, PlatformEventKind::QuitRequested);
        let snapshot = platform.snapshot();
        assert!(!snapshot.focused);
        assert_eq!(snapshot.lifecycle, AppLifecycle::Stopping);
        assert_eq!(platform.overflow_count(), 0);
    }

    #[test]
    fn normal_hidden_window_reports_client_size_dpi_and_visibility() {
        let platform =
            WindowsPlatform::create_window(WindowDesc::new("Resonate hidden test", 320, 200))
                .unwrap();
        assert_eq!(platform.client_size(), (320, 200));
        assert!(platform.dpi() >= 48);
        assert!(!platform.snapshot().visible);
        assert_eq!(platform.snapshot().surface_width, 320);
        assert_eq!(platform.snapshot().surface_height, 200);
        assert!(platform.snapshot().scale_factor > 0.0);
        platform.set_visible(true).unwrap();
        assert!(platform.snapshot().visible);
        let resize_lparam: isize = 400 | (240 << 16);
        unsafe {
            PostMessageW(platform.hwnd(), WM_SIZE, 0, resize_lparam);
        }
        let events = platform.pump_events(0);
        assert!(
            events
                .iter()
                .any(|event| event.kind == PlatformEventKind::VisibilityChanged(true))
        );
        assert_eq!(platform.snapshot().surface_width, 400);
        assert_eq!(platform.snapshot().surface_height, 240);
        assert!(
            events
                .iter()
                .any(|event| event.source == EventSource::Display
                    && matches!(
                        event.kind,
                        PlatformEventKind::SurfaceResized {
                            width: 400,
                            height: 240,
                            ..
                        }
                    ))
        );
        platform.request_close().unwrap();
        let events = platform.pump_events(0);
        assert!(
            events
                .iter()
                .any(|event| event.kind == PlatformEventKind::QuitRequested)
        );
    }

    #[test]
    fn system_close_command_requests_quit_without_destroying_window() {
        let platform =
            WindowsPlatform::create_window(WindowDesc::new("Resonate sc close test", 320, 200))
                .unwrap();
        unsafe {
            PostMessageW(platform.hwnd(), WM_SYSCOMMAND, SC_CLOSE as usize, 0);
        }
        let events = platform.pump_events(0);
        assert!(
            events
                .iter()
                .any(|event| event.kind == PlatformEventKind::QuitRequested),
            "SC_CLOSE must request quit: {events:?}"
        );
        assert_eq!(platform.snapshot().lifecycle, AppLifecycle::Stopping);

        // The window must still be alive so the renderer can tear down its
        // swapchain and surface cleanly.
        let resize_lparam: isize = 360 | (240 << 16);
        unsafe {
            PostMessageW(platform.hwnd(), WM_SIZE, 0, resize_lparam);
        }
        let events = platform.pump_events(0);
        assert!(
            events.iter().any(|event| matches!(
                event.kind,
                PlatformEventKind::SurfaceResized {
                    width: 360,
                    height: 240,
                    ..
                }
            )),
            "window should still process messages after SC_CLOSE: {events:?}"
        );
    }

    #[test]
    fn wake_posts_and_signals_waiters_without_emitting_events() {
        let platform = Arc::new(WindowsPlatform::create_message_window().unwrap());
        let waker = Arc::clone(&platform);
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            waker.wake();
        });
        assert!(platform.wait_for_wake(Duration::from_secs(2)));
        assert!(!platform.wait_for_wake(Duration::from_millis(1)));
        handle.join().unwrap();
        platform.wake();
        let backend: &dyn PlatformBackend = platform.as_ref();
        assert!(backend.wait_events(Duration::from_millis(20)));
        let events = platform.pump_events(0);
        assert!(events.is_empty());
        assert_eq!(platform.overflow_count(), 0);
    }

    #[test]
    fn wait_events_honors_timeout_for_visible_window() {
        let platform = WindowsPlatform::create_window(
            WindowDesc::new("Resonate wait timeout test", 320, 200).with_visible(true),
        )
        .unwrap();
        let backend: &dyn PlatformBackend = &platform;
        let started = Instant::now();
        let woken = backend.wait_events(Duration::from_millis(50));
        let elapsed = started.elapsed();
        assert!(!woken, "unexpected woken flag after {elapsed:?}");
        assert!(
            elapsed >= Duration::from_millis(35),
            "wait_events returned too early: {elapsed:?}"
        );
    }

    #[test]
    fn wait_events_wakes_for_window_messages() {
        let platform =
            WindowsPlatform::create_window(WindowDesc::new("Resonate wait test", 320, 200))
                .unwrap();
        let backend: &dyn PlatformBackend = &platform;
        assert!(!backend.wait_events(Duration::from_millis(1)));
        let resize_lparam: isize = 480 | (270 << 16);
        unsafe {
            PostMessageW(platform.hwnd(), WM_SIZE, 0, resize_lparam);
        }
        let started = Instant::now();
        assert!(backend.wait_events(Duration::from_secs(2)));
        assert!(started.elapsed() < Duration::from_millis(1500));
        let events = platform.pump_events(0);
        assert!(events.iter().any(|event| matches!(
            event.kind,
            PlatformEventKind::SurfaceResized {
                width: 480,
                height: 270,
                ..
            }
        )));
    }

    #[test]
    fn drain_limit_and_invalid_dimensions_are_handled() {
        let platform = WindowsPlatform::create_message_window().unwrap();
        for _ in 0..3 {
            unsafe {
                PostMessageW(platform.hwnd(), WM_KEYDOWN, 0x41, 0x1Eisize << 16);
            }
        }
        assert_eq!(platform.pump_events(1).len(), 1);
        assert_eq!(platform.pump_events(0).len(), 2);
        assert!(matches!(
            WindowsPlatform::create_window(WindowDesc::new("bad", 0, 10)),
            Err(PlatformError::InvalidWindowDesc(_))
        ));
    }
}
