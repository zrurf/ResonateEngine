use thiserror::Error;

/// Graphics backend kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackendKind {
    Null,
    D3D12,
    Vulkan,
    Metal,
}

/// Errors returned by RHI object creation and command recording.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RhiError {
    #[error("RHI backend {0:?} is not available")]
    UnsupportedBackend(BackendKind),
    #[error("RHI backend is unavailable: {0}")]
    BackendUnavailable(String),
    #[error("RHI backend initialization failed: {0}")]
    BackendInitFailed(String),
    #[error("adapter index {index} is out of range (adapter count {count})")]
    AdapterNotFound { index: usize, count: usize },
    #[error("RHI capability is not supported: {feature}")]
    UnsupportedFeature { feature: &'static str },
    #[error("queue kind {0:?} is not supported by this device")]
    UnsupportedQueue(crate::QueueKind),
    #[error("invalid RHI argument: {0}")]
    InvalidArgument(String),
    #[error("swapchain format {0:?} is not supported by the surface")]
    UnsupportedSwapchainFormat(crate::TextureFormat),
    #[error("swapchain usage {0:?} is not supported by the surface")]
    UnsupportedSwapchainUsage(crate::TextureUsage),
    #[error("stale or invalid RHI handle: {0}")]
    InvalidHandle(&'static str),
    #[error("command list is not in the recording state")]
    CommandListNotRecording,
    #[error("command list has already been used")]
    CommandListAlreadyUsed,
    #[error("command list is not executable; call end_command_list before submit")]
    CommandListNotExecutable,
    #[error("command list is owned by another recording thread")]
    CommandListWrongThread,
    #[error("command buffer copy range [{offset}, {end}) is out of bounds for buffer size {size}")]
    CopyOutOfBounds { offset: u64, end: u64, size: u64 },
    #[error("resource is still in use: {0}")]
    ResourceInUse(&'static str),
    #[error("resource state validation failed: {0}")]
    InvalidResourceState(String),
    #[error("a command encoder is already open on the command list")]
    EncoderAlreadyOpen,
    #[error("no command encoder is open on the command list")]
    EncoderNotOpen,
    #[error("{encoder} encoder is not supported by the command pool's {queue:?} queue")]
    EncoderUnsupportedForQueue {
        encoder: &'static str,
        queue: crate::QueueKind,
    },
    #[error("encoder scope is unbalanced: {0}")]
    UnbalancedEncoderScope(String),
    #[error("command list still has an open encoder; end it before ending the command list")]
    EncoderStillOpen,
    #[error("command {command} is not valid inside the {encoder} encoder")]
    InvalidCommandForEncoder {
        encoder: &'static str,
        command: &'static str,
    },
    #[error("fence value {requested} has not been reached (completed {completed})")]
    FenceNotSignaled { requested: u64, completed: u64 },
}
