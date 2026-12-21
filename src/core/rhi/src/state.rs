//! Internal device state and resource records.

use std::collections::{BTreeMap, BTreeSet};
use std::thread::ThreadId;

use crate::handles::{
    AllocationHandle, BindingLayoutHandle, BindingSetHandle, BufferHandle, CommandPoolHandle,
    ComputePipelineHandle, FramebufferHandle, GraphicsPipelineHandle, HandleTable, QueryPoolHandle,
    QueueHandle, TextureHandle,
};
use crate::pipeline::{
    BindingLayoutDesc, BindingResource, ComputePipelineDesc, GraphicsPipelineDesc,
    PipelineCacheDesc, PipelineLayoutDesc, SamplerDesc, ShaderModuleDesc,
};
use crate::sync::{Barrier, TextureLayout};
use crate::types::{
    BufferCopy, BufferDesc, BufferFill, BufferTextureCopy, CommandListState, CommandPoolDesc,
    EncoderKind, FramebufferDesc, IndexFormat, QueryPoolDesc, RecordedCommand, Rect2D,
    RenderPassDesc, RenderPassRecord, TextureClear, TextureCopy, TextureDesc, TextureFormat,
    TextureResolve, TextureViewDesc, Viewport,
};

pub(crate) struct QueryPoolResource {
    pub(crate) desc: QueryPoolDesc,
    pub(crate) results: Vec<Option<u64>>,
    pub(crate) statistic_results: Vec<Option<Vec<u64>>>,
    pub(crate) next_timestamp: u64,
}

pub(crate) struct SamplerResource {
    pub(crate) desc: SamplerDesc,
}

pub(crate) struct ShaderModuleResource {
    pub(crate) desc: ShaderModuleDesc,
}

pub(crate) struct BindingLayoutResource {
    pub(crate) desc: BindingLayoutDesc,
}

pub(crate) struct PipelineLayoutResource {
    pub(crate) desc: PipelineLayoutDesc,
}

pub(crate) struct BindingSetResource {
    pub(crate) layout: BindingLayoutHandle,
    pub(crate) writes: BTreeMap<(u32, u32, u32), BindingResource>,
}

pub(crate) struct GraphicsPipelineResource {
    pub(crate) desc: GraphicsPipelineDesc,
}

pub(crate) struct ComputePipelineResource {
    pub(crate) desc: ComputePipelineDesc,
}

pub(crate) struct PipelineCacheResource {
    pub(crate) desc: PipelineCacheDesc,
}

pub(crate) struct BufferResource {
    pub(crate) desc: BufferDesc,
    pub(crate) mapped: bool,
    pub(crate) host_data: Option<Vec<u8>>,
    pub(crate) allocation: Option<AllocationHandle>,
}

pub(crate) struct TextureResource {
    pub(crate) desc: TextureDesc,
    pub(crate) layouts: Vec<TextureLayout>,
    pub(crate) swapchain_owned: bool,
    pub(crate) allocation: Option<AllocationHandle>,
}

pub(crate) struct AllocationResource {
    pub(crate) desc: crate::memory::AllocationDesc,
    pub(crate) mapped: bool,
    pub(crate) bound: bool,
    pub(crate) host_data: Option<Vec<u8>>,
}

pub(crate) struct TextureViewResource {
    pub(crate) desc: TextureViewDesc,
    pub(crate) format: TextureFormat,
}

pub(crate) struct RenderPassResource {
    pub(crate) desc: RenderPassDesc,
}

pub(crate) struct FramebufferResource {
    pub(crate) desc: FramebufferDesc,
}

pub(crate) struct CommandPoolResource {
    pub(crate) desc: CommandPoolDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenEncoder {
    RenderPass { framebuffer: FramebufferHandle },
    Compute,
    Transfer,
}

impl OpenEncoder {
    pub(crate) const fn kind(self) -> EncoderKind {
        match self {
            Self::RenderPass { .. } => EncoderKind::RenderPass,
            Self::Compute => EncoderKind::Compute,
            Self::Transfer => EncoderKind::Transfer,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BoundBindingSet {
    pub(crate) set: BindingSetHandle,
    pub(crate) dynamic_offsets: Vec<u32>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct VertexBufferBinding {
    pub(crate) buffer: BufferHandle,
    pub(crate) offset: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct IndexBufferBinding {
    pub(crate) buffer: BufferHandle,
    pub(crate) offset: u64,
    pub(crate) format: IndexFormat,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct EncoderState {
    pub(crate) graphics_pipeline: Option<GraphicsPipelineHandle>,
    pub(crate) compute_pipeline: Option<ComputePipelineHandle>,
    pub(crate) bound_sets: [Option<BoundBindingSet>; 4],
    pub(crate) vertex_buffers: BTreeMap<u32, VertexBufferBinding>,
    pub(crate) index_buffer: Option<IndexBufferBinding>,
    pub(crate) viewport: Option<Viewport>,
    pub(crate) scissor: Option<Rect2D>,
    pub(crate) active_queries: BTreeSet<(QueryPoolHandle, u32)>,
    pub(crate) debug_label_depth: u32,
    pub(crate) subpass: u32,
}

pub(crate) struct CommandListResource {
    pub(crate) pool: CommandPoolHandle,
    pub(crate) state: CommandListState,
    /// True while the backend submission for this list is in flight.
    pub(crate) submitting: bool,
    /// Thread that began the current recording session.
    pub(crate) recording_thread: Option<ThreadId>,
    pub(crate) copies: Vec<BufferCopy>,
    pub(crate) fills: Vec<BufferFill>,
    pub(crate) buffer_to_texture_copies: Vec<BufferTextureCopy>,
    pub(crate) texture_to_buffer_copies: Vec<BufferTextureCopy>,
    pub(crate) texture_copies: Vec<TextureCopy>,
    pub(crate) texture_resolves: Vec<TextureResolve>,
    pub(crate) texture_clears: Vec<TextureClear>,
    pub(crate) barriers: Vec<Barrier>,
    pub(crate) simulated_layouts: BTreeMap<TextureHandle, Vec<TextureLayout>>,
    pub(crate) render_passes: Vec<RenderPassRecord>,
    pub(crate) commands: Vec<RecordedCommand>,
    pub(crate) encoder: Option<OpenEncoder>,
    pub(crate) encoder_state: EncoderState,
}

impl CommandListResource {
    pub(crate) fn new(pool: CommandPoolHandle) -> Self {
        Self {
            pool,
            state: CommandListState::Initial,
            submitting: false,
            recording_thread: None,
            copies: Vec::new(),
            fills: Vec::new(),
            buffer_to_texture_copies: Vec::new(),
            texture_to_buffer_copies: Vec::new(),
            texture_copies: Vec::new(),
            texture_resolves: Vec::new(),
            texture_clears: Vec::new(),
            barriers: Vec::new(),
            simulated_layouts: BTreeMap::new(),
            render_passes: Vec::new(),
            commands: Vec::new(),
            encoder: None,
            encoder_state: EncoderState::default(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.state = CommandListState::Initial;
        self.submitting = false;
        self.recording_thread = None;
        self.copies.clear();
        self.fills.clear();
        self.buffer_to_texture_copies.clear();
        self.texture_to_buffer_copies.clear();
        self.texture_copies.clear();
        self.texture_resolves.clear();
        self.texture_clears.clear();
        self.barriers.clear();
        self.simulated_layouts.clear();
        self.render_passes.clear();
        self.commands.clear();
        self.encoder = None;
        self.encoder_state = EncoderState::default();
    }
}

pub(crate) struct QueueResource {
    pub(crate) kind: crate::QueueKind,
}

pub(crate) struct FenceResource {
    pub(crate) timeline: bool,
    pub(crate) signaled: bool,
    pub(crate) value: u64,
}

pub(crate) struct SurfaceResource {
    pub(crate) desc: crate::swapchain::SurfaceDesc,
}

pub(crate) struct SwapchainResource {
    pub(crate) desc: crate::swapchain::SwapchainDesc,
    pub(crate) info: crate::swapchain::SwapchainInfo,
    pub(crate) images: Vec<crate::TextureHandle>,
    pub(crate) acquired: Option<u32>,
    pub(crate) next_image: u32,
    pub(crate) out_of_date: bool,
    /// Last submitted present ID for this swapchain; zero when none.
    pub(crate) last_present_id: u64,
    /// True while `acquire_next_image` is waiting in the backend.
    pub(crate) acquiring: bool,
}

#[derive(Default)]
pub(crate) struct DeviceState {
    pub(crate) buffers: HandleTable<BufferResource>,
    pub(crate) textures: HandleTable<TextureResource>,
    pub(crate) allocations: HandleTable<AllocationResource>,
    pub(crate) texture_views: HandleTable<TextureViewResource>,
    pub(crate) samplers: HandleTable<SamplerResource>,
    pub(crate) shader_modules: HandleTable<ShaderModuleResource>,
    pub(crate) binding_layouts: HandleTable<BindingLayoutResource>,
    pub(crate) pipeline_layouts: HandleTable<PipelineLayoutResource>,
    pub(crate) binding_sets: HandleTable<BindingSetResource>,
    pub(crate) graphics_pipelines: HandleTable<GraphicsPipelineResource>,
    pub(crate) compute_pipelines: HandleTable<ComputePipelineResource>,
    pub(crate) pipeline_caches: HandleTable<PipelineCacheResource>,
    pub(crate) query_pools: HandleTable<QueryPoolResource>,
    pub(crate) render_passes: HandleTable<RenderPassResource>,
    pub(crate) framebuffers: HandleTable<FramebufferResource>,
    pub(crate) command_pools: HandleTable<CommandPoolResource>,
    pub(crate) command_lists: HandleTable<CommandListResource>,
    pub(crate) queues: HandleTable<QueueResource>,
    pub(crate) fences: HandleTable<FenceResource>,
    pub(crate) surfaces: HandleTable<SurfaceResource>,
    pub(crate) swapchains: HandleTable<SwapchainResource>,
    pub(crate) next_submission: u64,
}

impl DeviceState {
    pub(crate) fn queue_kind(&self, handle: QueueHandle) -> Option<crate::QueueKind> {
        self.queues.get(handle).map(|queue| queue.kind)
    }
}
