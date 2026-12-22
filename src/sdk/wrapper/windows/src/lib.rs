//! Windows embedding wrapper: reusable Win32 window and message-loop host.
//!
//! Applications depend on this crate instead of calling `resonate-platform`
//! window APIs directly. The wrapper owns the native top-level window and
//! exposes platform events/surface handles to the engine host.

use resonate_platform::{PlatformBackend, PlatformError, WindowDesc, WindowsPlatform};

/// Embedding ABI version expected by this wrapper.
pub const EMBEDDING_ABI_VERSION: u32 = resonate_embedding::EMBEDDING_ABI_VERSION;

/// Configuration for a Resonate top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub visible: bool,
    pub resizable: bool,
}

impl WindowConfig {
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            title: title.into(),
            width,
            height,
            visible: true,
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

/// Reusable Win32 window host for a Resonate engine instance.
pub struct ResonateWindow {
    platform: WindowsPlatform,
}

impl std::fmt::Debug for ResonateWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResonateWindow")
            .field("platform", &self.platform)
            .finish()
    }
}

impl ResonateWindow {
    /// Create the native top-level window and its message event source.
    pub fn create(config: WindowConfig) -> Result<Self, PlatformError> {
        let desc = WindowDesc::new(config.title, config.width, config.height)
            .with_visible(config.visible)
            .with_resizable(config.resizable);
        Ok(Self {
            platform: WindowsPlatform::create_window(desc)?,
        })
    }

    /// Borrow the platform event/snapshot backend for the engine frame loop.
    pub fn platform(&self) -> &WindowsPlatform {
        &self.platform
    }

    /// Borrow the platform backend as a trait object.
    pub fn backend(&self) -> &dyn PlatformBackend {
        &self.platform
    }

    /// Raw `HWND` as an `isize` native surface handle.
    pub fn native_handle(&self) -> usize {
        self.platform.raw_handle() as usize
    }

    /// Current client area size in physical pixels.
    pub fn client_size(&self) -> (u32, u32) {
        self.platform.client_size()
    }
}
