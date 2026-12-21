//! Presentation-chain control logic and RHI surface/swapchain coordination.
//!
//! This crate owns deterministic pacing and dynamic-resolution control
//! algorithms plus a `Presenter` that drives RHI surface/swapchain acquire,
//! present, resize, and recreation. Platform waits and GPU timestamps are
//! supplied by callers from platform/runtime integration.

mod dynamic_resolution;
mod frame_pacing;

pub use dynamic_resolution::{
    DynamicResolutionConfig, DynamicResolutionController, DynamicResolutionError,
    ResolutionDecision, ResolutionReason,
};
pub use frame_pacing::{
    FramePacer, FramePacerConfig, FramePacingError, FramePlan, FrameStartDecision, PacingMode,
};

mod presenter;
pub use presenter::{
    AcquireOutcome, AcquiredFrame, FramePoll, PendingFrameCompletion, Presenter, PresenterError,
};
