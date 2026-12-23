//! RenderGraph execution: GPU resource table, command recording, and frame
//! data preparation.

mod cache;
mod command_slots;
mod driver;
mod executor;
mod frame_data;
mod resources;

pub use cache::RenderFrameCache;
pub use command_slots::{CommandSlotLease, CommandSlotPool};
pub use driver::RenderFrameDriver;
pub use executor::{
    ComputeRecordContext, ExecutedCommands, ExecutedFrame, PassGpuTiming, PassRecorder,
    PassTimingKind, QueueSubmissionRecord, RenderExecutionError, RenderExecutor,
    RenderPassRecordContext, RenderQueues, RenderTiming, TimingBracket, TransferRecordContext,
};
pub use frame_data::{FrameDataPrepareContext, FrameDataPrepareRecorder, prepare_frame_data};
pub use resources::{
    GpuResource, RenderError, RenderResources, buffer_state_for, preferred_texture_format,
    texture_state_for, texture_state_for_format,
};
