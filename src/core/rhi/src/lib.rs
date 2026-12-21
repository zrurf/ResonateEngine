//! Resonate RHI core contract: explicit GPU objects, handles, and validation.

mod backend;
mod commands;
mod device;
mod encoder;
mod error;
mod handles;
mod mapping;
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
    BindingLayoutHandle, BindingSetHandle, BufferHandle, CommandListHandle, CommandPoolHandle,
    ComputePipelineHandle, FenceHandle, FramebufferHandle, GraphicsPipelineHandle,
    PipelineCacheHandle, PipelineLayoutHandle, QueryPoolHandle, QueueHandle, RenderPassHandle,
    SamplerHandle, ShaderModuleHandle, SurfaceHandle, SwapchainHandle, TextureHandle,
    TextureViewHandle,
};
pub use mapping::MappedBuffer;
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
    AcquireResult, AlphaMode, ColorSpace, PresentMode, PresentResult, SurfaceCaps, SurfaceDesc,
    SwapchainDesc, SwapchainInfo,
};
pub use sync::{
    AccessFlags, Barrier, BarrierFlags, BufferBarrier, BufferState, GlobalBarrier, PipelineStage,
    SubresourceRange, TextureBarrier, TextureLayout, TextureState,
};
pub use types::{
    AdapterInfo, AttachmentLoadOp, AttachmentStoreOp, BufferCopy, BufferDesc, BufferFill,
    BufferTextureCopy, BufferUsage, ClearColorValue, ClearDepthStencilValue, ColorAttachmentDesc,
    CommandListState, CommandPoolDesc, DepthStencilAttachmentDesc, DeviceCaps, DeviceDesc,
    DeviceFeatures, DeviceLimits, DeviceType, DispatchCommand, DrawCommand, EncoderKind,
    FenceSignal, FenceWait, FramebufferAttachment, FramebufferDesc, IndexFormat, IndirectDispatch,
    IndirectDraw, IndirectDrawKind, InputAttachmentDesc, InstanceDesc, MemoryHeapInfo, MemoryInfo,
    MemoryKind, PresentationCaps, PresentationSubmit, QueryPoolDesc, QueryType, QueueKind,
    QueueSupport, RecordedCommand, Rect2D, RenderPassBeginInfo, RenderPassDesc, RenderPassRecord,
    SubmissionIndex, SubmitInfo, SubpassDependencyDesc, SubpassDependencyEndpoint,
    SubpassDependencyRegion, TextureAspect, TextureClear, TextureClearValue, TextureCopy,
    TextureDesc, TextureDimension, TextureExtent, TextureFormat, TextureOrigin, TextureResolve,
    TextureSubresourceRegion, TextureUsage, TextureViewDesc, TextureViewType, Viewport,
};
