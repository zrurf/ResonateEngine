use std::path::PathBuf;

use resonate_platform::PlatformError;
use thiserror::Error;

/// Errors from CoreCLR discovery, initialization, and callback binding.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClrError {
    #[error("hostfxr library was not found (searched: {searched})")]
    HostFxrNotFound { searched: String },
    #[error("runtimeconfig file was not found: {path}")]
    RuntimeConfigNotFound { path: PathBuf },
    #[error("failed to read runtimeconfig '{path}': {message}")]
    RuntimeConfigReadFailed { path: PathBuf, message: String },
    #[error("invalid runtimeconfig '{path}': {message}")]
    RuntimeConfigInvalid { path: PathBuf, message: String },
    #[error("entry assembly for self-contained runtime was not found: {path}")]
    EntryAssemblyNotFound { path: PathBuf },
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error("hostfxr initialization failed (code 0x{code:08x})")]
    InitializationFailed { code: i32 },
    #[error("hostfxr runtime delegate lookup failed (code 0x{code:08x}, close 0x{close_code:08x})")]
    DelegateFailed { code: i32, close_code: i32 },
    #[error("hostfxr returned a null runtime delegate")]
    NullDelegate,
    #[error(
        "failed to bind managed method {type_name}::{method_name} from '{}' (code 0x{code:08x})",
        assembly.display()
    )]
    FunctionLoadFailed {
        code: i32,
        assembly: PathBuf,
        type_name: String,
        method_name: String,
    },
    #[error("function pointer and target signature have different sizes")]
    InvalidFunctionPointerType,
    #[error("path is not valid UTF-8 or cannot be converted: {path}")]
    InvalidPath { path: PathBuf },
    #[error("text contains an interior NUL byte: {text}")]
    InvalidCString { text: String },
    #[error("update-unit manifest '{path}' is invalid: {reason}")]
    UpdateManifestInvalid { path: PathBuf, reason: String },
    #[error(
        "update-unit manifest '{path}' does not match expected {field}: expected '{expected}', got '{actual}'"
    )]
    UpdateManifestMismatch {
        path: PathBuf,
        field: &'static str,
        expected: String,
        actual: String,
    },
    #[error(
        "update-unit assembly '{path}' hash mismatch: manifest has '{expected}', computed '{actual}'"
    )]
    UpdateAssemblyHashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
}
