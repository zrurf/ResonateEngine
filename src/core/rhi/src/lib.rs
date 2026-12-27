//! Resonate RHI core contract: explicit GPU objects, handles, and validation.

mod backend;
mod commands;
mod device;
mod encoder;
mod error;
mod handles;
mod mapping;
mod memory;
mod pipeline;
mod pipeline_commands;
mod queries;
mod render_pass;
mod state;
mod swapchain;
mod sync;
mod transfer;
mod types;

pub use backend::{BackendDevice, BackendFactory, BackendInstance, register_backend};
pub use device::{Device, Instance};
pub use encoder::{ComputeEncoder, RenderPassEncoder, TransferEncoder};
pub use error::{BackendKind, RhiError};
pub use handles::{
    AllocationHandle, BindingLayoutHandle, BindingSetHandle, BufferHandle, CommandListHandle,
    CommandPoolHandle, ComputePipelineHandle, FenceHandle, FramebufferHandle,
    GraphicsPipelineHandle, PipelineCacheHandle, PipelineLayoutHandle, QueryPoolHandle,
    QueueHandle, RenderPassHandle, SamplerHandle, ShaderModuleHandle, SurfaceHandle,
    SwapchainHandle, TextureHandle, TextureViewHandle,
};
pub use mapping::MappedBuffer;
pub use memory::{
    AllocationDesc, AllocationInfo, DefragmentationOptions, DefragmentationStats,
    DefragmentationStrategy, MappedAllocation, MemoryBudgetMonitor, MemoryBudgetPolicy,
    MemoryHeapPressure, MemoryManager, MemoryPressureEvent, MemoryPressureLevel,
    MemoryPressureStatus,
};
pub use pipeline::{
    AddressMode, BindingDesc, BindingLayoutDesc, BindingResource, BindingSetWrite, BindingType,
    BlendComponent, BlendFactor, BlendOperation, BlendState, BorderColor, ColorTargetState,
    ColorWriteMask, CompareOp, ComputePipelineDesc, CullMode, DepthStencilState, DynamicState,
    FilterMode, FrontFace, GraphicsPipelineDesc, MultisampleState, PipelineCacheDesc,
    PipelineLayoutDesc, PolygonMode, PrimitiveState, PrimitiveTopology, PushConstantRange,
    RasterizationState, SamplerDesc, ShaderModuleDesc, ShaderStage, ShaderStageFlags,
    VertexAttribute, VertexBufferLayout, VertexFormat, VertexStepMode,
};
pub use swapchain::{
    AcquireResult, AlphaMode, ColorSpace, PresentInfo, PresentMode, PresentResult,
    PresentWaitResult, SurfaceCaps, SurfaceDesc, SwapchainDesc, SwapchainInfo,
};
pub use sync::{
    AccessFlags, Barrier, BarrierFlags, BufferBarrier, BufferState, GlobalBarrier, PipelineStage,
    SubresourceRange, TextureBarrier, TextureLayout, TextureState,
};
pub use types::{
    AdapterInfo, AttachmentLoadOp, AttachmentStoreOp, BindlessCaps, BufferCopy, BufferDesc,
    BufferFill, BufferTextureCopy, BufferUsage, ClearColorValue, ClearDepthStencilValue,
    ColorAttachmentDesc, CommandListState, CommandPoolDesc, DepthStencilAttachmentDesc,
    DepthStencilResolveCaps, DepthStencilResolveMode, DepthStencilResolveModeSet, DeviceCaps,
    DeviceDesc, DeviceFeatures, DeviceLimits, DeviceType, DispatchCommand, DrawCommand,
    EncoderKind, FenceSignal, FenceWait, FormatFeatureSet, FormatFeatures, FramebufferAttachment,
    FramebufferDesc, IndexFormat, IndirectDispatch, IndirectDraw, IndirectDrawBatch,
    IndirectDrawKind, InputAttachmentDesc, InstanceDesc, MemoryHeapBudget, MemoryHeapInfo,
    MemoryInfo, MemoryKind, MemoryStatistics, PipelineStatisticFlags, PresentationCaps,
    PresentationSubmit, QueryPoolDesc, QueryType, QueueKind, QueueSupport, RecordedCommand, Rect2D,
    RenderPassBeginInfo, RenderPassDesc, RenderPassRecord, ResolveAttachmentDesc, RhiDiagnostic,
    RhiDiagnosticSeverity, SampleCounts, SubmissionIndex, SubmitInfo, SubpassAttachmentBindings,
    SubpassDependencyDesc, SubpassDependencyEndpoint, SubpassDependencyRegion, TextureAspect,
    TextureClear, TextureClearValue, TextureCopy, TextureDesc, TextureDimension, TextureExtent,
    TextureFormat, TextureOrigin, TextureResolve, TextureSubresourceRegion, TextureUsage,
    TextureViewDesc, TextureViewType, Viewport,
};
