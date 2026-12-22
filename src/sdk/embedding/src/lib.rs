//! Shared platform embedding contract and native hosts for SDK wrappers.
//!
//! Android wrappers bind to the exported JNI entry points in [`android`];
//! the application native library registers its engine runner through
//! [`android::install_android_runner_factory`] from `JNI_OnLoad`.

use std::path::PathBuf;

#[cfg(target_os = "android")]
pub mod android;

/// Platform-neutral embedding ABI version (kept at 1 until release).
pub const EMBEDDING_ABI_VERSION: u32 = 1;

/// Configuration shared by platform wrappers and the native engine host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingConfig {
    /// Root directory for content sources created/staged by the wrapper.
    pub content_root: PathBuf,
}

impl EmbeddingConfig {
    pub fn new(content_root: impl Into<PathBuf>) -> Self {
        Self {
            content_root: content_root.into(),
        }
    }
}

/// Returns the embedding ABI version implemented by this runtime.
#[unsafe(no_mangle)]
pub extern "C" fn resonate_embedding_abi_version() -> u32 {
    EMBEDDING_ABI_VERSION
}
