//! Backend plugin contract and registration for non-null RHI backends.
//!
//! The core RHI crate owns handles, descriptors, and validation state. Native
//! backends live in separate crates and register a factory for their backend
//! kind before instances are created. Calls are forwarded to the backend after
//! core validation succeeds; backend failures roll back the core handle table.

use parking_lot::Mutex;
use std::any::Any;
use std::sync::{Arc, OnceLock};

use crate::error::{BackendKind, RhiError};
use crate::handles::{
    AllocationHandle, BindingLayoutHandle, BindingSetHandle, BufferHandle, CommandListHandle,
    CommandPoolHandle, ComputePipelineHandle, FenceHandle, FramebufferHandle,
    GraphicsPipelineHandle, PipelineCacheHandle, PipelineLayoutHandle, QueryPoolHandle,
    QueueHandle, RenderPassHandle, SamplerHandle, ShaderModuleHandle, SurfaceHandle,
    SwapchainHandle, TextureHandle, TextureViewHandle,
};
use crate::pipeline::{
    BindingLayoutDesc, BindingSetWrite, ComputePipelineDesc, GraphicsPipelineDesc,
    PipelineCacheDesc, PipelineLayoutDesc, SamplerDesc, ShaderModuleDesc, ShaderStageFlags,
};
use crate::swapchain::{
    AcquireResult, PresentResult, PresentWaitResult, SurfaceCaps, SurfaceDesc, SwapchainDesc,
    SwapchainInfo,
};
use crate::sync::{Barrier, PipelineStage};
use crate::types::{
    AdapterInfo, BufferDesc, BufferTextureCopy, CommandPoolDesc, DeviceDesc, EncoderKind,
    FramebufferDesc, IndexFormat, InstanceDesc, MemoryInfo, QueryPoolDesc, QueueKind, Rect2D,
    RenderPassBeginInfo, RenderPassDesc, SubmitInfo, TextureClear, TextureCopy, TextureDesc,
    TextureFormat, TextureResolve, TextureViewDesc, Viewport,
};

/// Instance-level backend implementation.
pub trait BackendInstance: Send + Sync + std::fmt::Debug {
    fn as_any(&self) -> &dyn Any;

    fn adapters(&self) -> &[AdapterInfo];

    fn create_device(
        &self,
        adapter_index: usize,
        desc: DeviceDesc,
    ) -> Result<Arc<dyn BackendDevice>, RhiError>;
}

/// Device-level backend implementation.
///
/// Hooks default to returning [`RhiError::UnsupportedFeature`] so a backend
/// can be brought up incrementally without silently accepting unsupported
/// operations.
pub trait BackendDevice: Send + Sync + std::fmt::Debug {
    fn as_any(&self) -> &dyn Any;

    fn backend_kind(&self) -> BackendKind;

    /// Return backend memory statistics and heap budgets, or `None` to let the
    /// core compute a conservative snapshot from tracked resources.
    fn memory_info(&self) -> Result<Option<MemoryInfo>, RhiError> {
        Ok(None)
    }

    /// Return allocator-wide block/allocation statistics when the backend
    /// memory manager can report them.
    fn memory_statistics(&self) -> Result<Option<crate::MemoryStatistics>, RhiError> {
        Ok(None)
    }

    /// Return per-heap allocator statistics and budget estimates when the
    /// backend memory manager can report them.
    fn memory_heap_budgets(&self) -> Result<Option<Vec<crate::MemoryHeapBudget>>, RhiError> {
        Ok(None)
    }

    /// Run backend memory defragmentation with the supplied limits.
    fn defragment_memory(
        &self,
        _options: &crate::DefragmentationOptions,
    ) -> Result<Option<crate::DefragmentationStats>, RhiError> {
        Ok(None)
    }

    /// Drain queued backend or validation-layer diagnostics since the last call.
    fn drain_diagnostics(&self) -> Vec<crate::RhiDiagnostic> {
        Vec::new()
    }

    /// Create an explicit allocation described by `desc`.
    fn create_allocation(
        &self,
        _handle: AllocationHandle,
        _desc: &crate::AllocationDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend explicit allocation",
        })
    }

    fn destroy_allocation(&self, _handle: AllocationHandle) -> Result<(), RhiError> {
        Ok(())
    }

    /// Map a host-visible explicit allocation range and return a pointer to
    /// its first byte. The pointer stays valid until unmapped.
    fn map_allocation(
        &self,
        _handle: AllocationHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<*mut u8, RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend allocation mapping",
        })
    }

    fn unmap_allocation(&self, _handle: AllocationHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn flush_allocation_range(
        &self,
        _handle: AllocationHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend allocation flush",
        })
    }

    fn invalidate_allocation_range(
        &self,
        _handle: AllocationHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend allocation invalidation",
        })
    }

    fn create_buffer(&self, _handle: BufferHandle, _desc: &BufferDesc) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer creation",
        })
    }

    /// Create a buffer bound to a caller-owned explicit allocation.
    fn create_buffer_with_allocation(
        &self,
        _handle: BufferHandle,
        _desc: &BufferDesc,
        _allocation: AllocationHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer creation with explicit allocation",
        })
    }

    fn destroy_buffer(&self, _handle: BufferHandle) -> Result<(), RhiError> {
        Ok(())
    }

    /// Map a host-visible buffer range and return a pointer to its first byte.
    ///
    /// The returned pointer remains valid until [`BackendDevice::unmap_buffer`]
    /// is called for the same handle.
    fn map_buffer(
        &self,
        _handle: BufferHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<*mut u8, RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer mapping",
        })
    }

    fn unmap_buffer(&self, _handle: BufferHandle) -> Result<(), RhiError> {
        Ok(())
    }

    /// Flush a mapped buffer range to the device. Offsets are relative to the
    /// start of the buffer, not to the mapped subrange.
    fn flush_buffer_range(
        &self,
        _handle: BufferHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer flush",
        })
    }

    /// Invalidate a mapped buffer range from the device so host reads observe
    /// device writes. Offsets are relative to the start of the buffer.
    fn invalidate_buffer_range(
        &self,
        _handle: BufferHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer invalidation",
        })
    }

    fn create_texture(&self, _handle: TextureHandle, _desc: &TextureDesc) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture creation",
        })
    }

    /// Create a texture bound to a caller-owned explicit allocation.
    fn create_texture_with_allocation(
        &self,
        _handle: TextureHandle,
        _desc: &TextureDesc,
        _allocation: AllocationHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture creation with explicit allocation",
        })
    }

    fn destroy_texture(&self, _handle: TextureHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_texture_view(
        &self,
        _handle: TextureViewHandle,
        _desc: &TextureViewDesc,
        _format: TextureFormat,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture view creation",
        })
    }

    fn destroy_texture_view(&self, _handle: TextureViewHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_sampler(&self, _handle: SamplerHandle, _desc: &SamplerDesc) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend sampler creation",
        })
    }

    fn destroy_sampler(&self, _handle: SamplerHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_queue(&self, _handle: QueueHandle, _kind: QueueKind) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend queue creation",
        })
    }

    fn destroy_queue(&self, _handle: QueueHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_command_pool(
        &self,
        _handle: CommandPoolHandle,
        _desc: &CommandPoolDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend command pool creation",
        })
    }

    fn destroy_command_pool(&self, _handle: CommandPoolHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn reset_command_pool(&self, _handle: CommandPoolHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_command_list(
        &self,
        _handle: CommandListHandle,
        _pool: CommandPoolHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend command list creation",
        })
    }

    fn destroy_command_list(&self, _handle: CommandListHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_query_pool(
        &self,
        _handle: QueryPoolHandle,
        _desc: &QueryPoolDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend query pool creation",
        })
    }

    fn destroy_query_pool(&self, _handle: QueryPoolHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn reset_query_pool(
        &self,
        _handle: QueryPoolHandle,
        _first: u32,
        _count: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend query pool reset",
        })
    }

    /// Read query results from the backend, or return `None` to let the core
    /// use its simulated results.
    fn query_pool_results(
        &self,
        _handle: QueryPoolHandle,
        _first: u32,
        _count: u32,
    ) -> Result<Option<Vec<Option<u64>>>, RhiError> {
        Ok(None)
    }

    /// Read pipeline statistics query results, or return `None` to let the core
    /// use its simulated results. Each value vector follows the flag order in
    /// [`crate::PipelineStatisticFlags`] from lowest to highest bit.
    fn query_pool_statistics_results(
        &self,
        _handle: QueryPoolHandle,
        _first: u32,
        _count: u32,
    ) -> Result<Option<Vec<Option<Vec<u64>>>>, RhiError> {
        Ok(None)
    }

    fn command_write_timestamp(
        &self,
        _list: CommandListHandle,
        _pool: QueryPoolHandle,
        _query: u32,
        _stage: PipelineStage,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend timestamp recording",
        })
    }

    fn command_begin_query(
        &self,
        _list: CommandListHandle,
        _pool: QueryPoolHandle,
        _query: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend query begin recording",
        })
    }

    fn command_end_query(
        &self,
        _list: CommandListHandle,
        _pool: QueryPoolHandle,
        _query: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend query end recording",
        })
    }

    /// Debug labels are optional diagnostics: backends without marker support
    /// accept and ignore them.
    fn command_begin_debug_label(
        &self,
        _list: CommandListHandle,
        _label: &str,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn command_insert_debug_label(
        &self,
        _list: CommandListHandle,
        _label: &str,
    ) -> Result<(), RhiError> {
        Ok(())
    }

    fn command_end_debug_label(&self, _list: CommandListHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn begin_command_list(&self, _handle: CommandListHandle) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend command list recording",
        })
    }

    fn end_command_list(&self, _handle: CommandListHandle) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend command list recording",
        })
    }

    fn create_fence(
        &self,
        _handle: FenceHandle,
        _timeline: bool,
        _initial_value: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend fence creation",
        })
    }

    fn destroy_fence(&self, _handle: FenceHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn reset_fence(&self, _handle: FenceHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn fence_signaled(&self, _handle: FenceHandle) -> Result<bool, RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend fence query",
        })
    }

    fn fence_value(&self, _handle: FenceHandle) -> Result<u64, RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend fence query",
        })
    }

    fn wait_fence(&self, _handle: FenceHandle, _value: u64) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend fence wait",
        })
    }

    fn submit(&self, _info: &SubmitInfo) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend queue submission",
        })
    }

    fn record_barrier(
        &self,
        _list: CommandListHandle,
        _barriers: &[Barrier],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend barrier recording",
        })
    }

    fn create_render_pass(
        &self,
        _handle: RenderPassHandle,
        _desc: &RenderPassDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend render pass creation",
        })
    }

    fn destroy_render_pass(&self, _handle: RenderPassHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_framebuffer(
        &self,
        _handle: FramebufferHandle,
        _desc: &FramebufferDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend framebuffer creation",
        })
    }

    fn destroy_framebuffer(&self, _handle: FramebufferHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn begin_render_pass(
        &self,
        _list: CommandListHandle,
        _info: &RenderPassBeginInfo,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend render pass encoding",
        })
    }

    fn end_render_pass(&self, _list: CommandListHandle) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend render pass encoding",
        })
    }

    fn next_subpass(&self, _list: CommandListHandle) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend render pass encoding",
        })
    }

    fn record_copy_buffer(
        &self,
        _list: CommandListHandle,
        _src: BufferHandle,
        _dst: BufferHandle,
        _offset: u64,
        _size: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer copy recording",
        })
    }

    fn record_fill_buffer(
        &self,
        _list: CommandListHandle,
        _dst: BufferHandle,
        _offset: u64,
        _size: u64,
        _data: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer fill recording",
        })
    }

    fn record_copy_buffer_to_texture(
        &self,
        _list: CommandListHandle,
        _copy: &BufferTextureCopy,
        _buffer_to_texture: bool,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend buffer/texture copy recording",
        })
    }

    fn record_copy_texture(
        &self,
        _list: CommandListHandle,
        _copy: &TextureCopy,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture copy recording",
        })
    }

    fn record_resolve_texture(
        &self,
        _list: CommandListHandle,
        _resolve: &TextureResolve,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture resolve recording",
        })
    }

    fn record_clear_texture(
        &self,
        _list: CommandListHandle,
        _clear: &TextureClear,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend texture clear recording",
        })
    }

    fn create_surface(&self, _handle: SurfaceHandle, _desc: &SurfaceDesc) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend surface creation",
        })
    }

    fn destroy_surface(&self, _handle: SurfaceHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn surface_caps(
        &self,
        _handle: SurfaceHandle,
        _desc: &SurfaceDesc,
    ) -> Result<Option<SurfaceCaps>, RhiError> {
        Ok(None)
    }

    fn create_swapchain(
        &self,
        _handle: SwapchainHandle,
        _desc: &SwapchainDesc,
        _info: &SwapchainInfo,
        _images: &[TextureHandle],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend swapchain creation",
        })
    }

    fn destroy_swapchain(&self, _handle: SwapchainHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn recreate_swapchain(
        &self,
        _handle: SwapchainHandle,
        _desc: &SwapchainDesc,
        _info: &SwapchainInfo,
        _images: &[TextureHandle],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend swapchain recreation",
        })
    }

    fn acquire_next_image(
        &self,
        _swapchain: SwapchainHandle,
    ) -> Result<Option<AcquireResult>, RhiError> {
        Ok(None)
    }

    fn present(
        &self,
        _queue: QueueHandle,
        _swapchain: SwapchainHandle,
        _image_index: u32,
    ) -> Result<Option<PresentResult>, RhiError> {
        Ok(None)
    }

    /// Present with optional present-id/fence synchronization metadata.
    ///
    /// Backends that do not implement the extended hook only accept the
    /// default present path with no extra metadata.
    fn present_with_info(
        &self,
        queue: QueueHandle,
        swapchain: SwapchainHandle,
        image_index: u32,
        present_id: Option<u64>,
        fence: Option<FenceHandle>,
    ) -> Result<Option<PresentResult>, RhiError> {
        if present_id.is_none() && fence.is_none() {
            self.present(queue, swapchain, image_index)
        } else {
            Err(RhiError::UnsupportedFeature {
                feature: "backend present synchronization",
            })
        }
    }

    /// Wait for a previously submitted present ID to complete.
    fn wait_for_present(
        &self,
        _swapchain: SwapchainHandle,
        _present_id: u64,
        _timeout_ns: u64,
    ) -> Result<Option<PresentWaitResult>, RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend present wait",
        })
    }

    fn abandon_swapchain_image(&self, _swapchain: SwapchainHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_shader_module(
        &self,
        _handle: ShaderModuleHandle,
        _desc: &ShaderModuleDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend shader module creation",
        })
    }

    fn destroy_shader_module(&self, _handle: ShaderModuleHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_binding_layout(
        &self,
        _handle: BindingLayoutHandle,
        _desc: &BindingLayoutDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend binding layout creation",
        })
    }

    fn destroy_binding_layout(&self, _handle: BindingLayoutHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_pipeline_layout(
        &self,
        _handle: PipelineLayoutHandle,
        _desc: &PipelineLayoutDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend pipeline layout creation",
        })
    }

    fn destroy_pipeline_layout(&self, _handle: PipelineLayoutHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_binding_set(
        &self,
        _handle: BindingSetHandle,
        _layout: BindingLayoutHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend binding set creation",
        })
    }

    fn destroy_binding_set(&self, _handle: BindingSetHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn update_binding_set(
        &self,
        _handle: BindingSetHandle,
        _writes: &[BindingSetWrite],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend binding set update",
        })
    }

    fn create_pipeline_cache(
        &self,
        _handle: PipelineCacheHandle,
        _desc: &PipelineCacheDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend pipeline cache creation",
        })
    }

    fn destroy_pipeline_cache(&self, _handle: PipelineCacheHandle) -> Result<(), RhiError> {
        Ok(())
    }

    /// Return native pipeline cache bytes, or `None` to fall back to the
    /// initial data stored by the core.
    fn pipeline_cache_data(
        &self,
        _handle: PipelineCacheHandle,
    ) -> Result<Option<Vec<u8>>, RhiError> {
        Ok(None)
    }

    /// Merge native pipeline caches into `target`.
    fn merge_pipeline_caches(
        &self,
        _target: PipelineCacheHandle,
        _sources: &[PipelineCacheHandle],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend pipeline cache merge",
        })
    }

    fn create_graphics_pipeline(
        &self,
        _handle: GraphicsPipelineHandle,
        _desc: &GraphicsPipelineDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend graphics pipeline creation",
        })
    }

    fn destroy_graphics_pipeline(&self, _handle: GraphicsPipelineHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn create_compute_pipeline(
        &self,
        _handle: ComputePipelineHandle,
        _desc: &ComputePipelineDesc,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend compute pipeline creation",
        })
    }

    fn destroy_compute_pipeline(&self, _handle: ComputePipelineHandle) -> Result<(), RhiError> {
        Ok(())
    }

    fn command_set_graphics_pipeline(
        &self,
        _list: CommandListHandle,
        _pipeline: GraphicsPipelineHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend graphics pipeline binding",
        })
    }

    fn command_set_compute_pipeline(
        &self,
        _list: CommandListHandle,
        _pipeline: ComputePipelineHandle,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend compute pipeline binding",
        })
    }

    fn command_bind_binding_set(
        &self,
        _list: CommandListHandle,
        _encoder: EncoderKind,
        _layout: PipelineLayoutHandle,
        _group: u32,
        _set: BindingSetHandle,
        _dynamic_offsets: &[u32],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend binding set binding",
        })
    }

    fn command_push_constants(
        &self,
        _list: CommandListHandle,
        _layout: PipelineLayoutHandle,
        _stages: ShaderStageFlags,
        _offset: u32,
        _data: &[u8],
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend push constants",
        })
    }

    fn command_set_vertex_buffer(
        &self,
        _list: CommandListHandle,
        _slot: u32,
        _buffer: BufferHandle,
        _offset: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend vertex buffer binding",
        })
    }

    fn command_set_index_buffer(
        &self,
        _list: CommandListHandle,
        _buffer: BufferHandle,
        _offset: u64,
        _format: IndexFormat,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend index buffer binding",
        })
    }

    fn command_set_viewport(
        &self,
        _list: CommandListHandle,
        _viewport: Viewport,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend viewport recording",
        })
    }

    fn command_set_scissor(
        &self,
        _list: CommandListHandle,
        _scissor: Rect2D,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend scissor recording",
        })
    }

    fn command_draw(
        &self,
        _list: CommandListHandle,
        _vertex_count: u32,
        _instance_count: u32,
        _first_vertex: u32,
        _first_instance: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend draw recording",
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn command_draw_indexed(
        &self,
        _list: CommandListHandle,
        _index_count: u32,
        _instance_count: u32,
        _first_index: u32,
        _base_vertex: i32,
        _first_instance: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend indexed draw recording",
        })
    }

    fn command_draw_indirect(
        &self,
        _list: CommandListHandle,
        _buffer: BufferHandle,
        _offset: u64,
        _indexed: bool,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend indirect draw recording",
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn command_draw_indirect_batch(
        &self,
        _list: CommandListHandle,
        _buffer: BufferHandle,
        _offset: u64,
        _count: u32,
        _stride: u32,
        _indexed: bool,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend batched indirect draw recording",
        })
    }

    fn command_dispatch(
        &self,
        _list: CommandListHandle,
        _x: u32,
        _y: u32,
        _z: u32,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend dispatch recording",
        })
    }

    fn command_dispatch_indirect(
        &self,
        _list: CommandListHandle,
        _buffer: BufferHandle,
        _offset: u64,
    ) -> Result<(), RhiError> {
        Err(RhiError::UnsupportedFeature {
            feature: "backend indirect dispatch recording",
        })
    }
}

/// Factory constructing a backend instance for an [`InstanceDesc`].
pub type BackendFactory = fn(&InstanceDesc) -> Result<Arc<dyn BackendInstance>, RhiError>;

type Registry = hashbrown::HashMap<
    BackendKind,
    BackendFactory,
    std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>,
>;

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

/// Register a backend factory for `kind`.
///
/// Registration is idempotent: the first factory registered for a backend kind
/// remains active for the process lifetime. The null backend is built in and
/// cannot be replaced.
pub fn register_backend(kind: BackendKind, factory: BackendFactory) -> Result<(), RhiError> {
    if kind == BackendKind::Null {
        return Err(RhiError::InvalidArgument(
            "the null backend is built in and cannot be registered".to_string(),
        ));
    }
    let mut registry = registry().lock();
    registry.entry(kind).or_insert(factory);
    Ok(())
}

pub(crate) fn create_backend_instance(
    desc: &InstanceDesc,
) -> Result<Option<Arc<dyn BackendInstance>>, RhiError> {
    let factory = {
        let registry = registry().lock();
        registry.get(&desc.backend).copied()
    };
    match factory {
        Some(factory) => factory(desc).map(Some),
        None => Ok(None),
    }
}
